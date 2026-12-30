//! HTTP handlers for `FP-030` (Channels, Conversations, History, Reply Preview),
//! `FP-031` (Question Cards, User Forms, Process Secrets), `FP-032` (Presentation Place References),
//! `FP-033` (Multi-Bot Relay Groups), and `FP-034` (Coordinated Groups & Group Task Board).

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::chat::{
    UserFormReceiptStatus, UserFormSpec, normalize_process_secret_name, parse_user_form_receipt,
    validate_user_form_spec,
};
use botseat_core::enums::{
    ChannelKind, GroupMode, GroupTaskStatus, JobQueueName, LibraryEntryKind, LibraryOrigin,
};
use botseat_core::group::{
    GroupGoalStatus, GroupMemberDescriptor, GroupTaskAction, WakePolicy,
    resolve_coordinated_responder_ids, resolve_relay_responder_ids,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::derive_library_system_tags;
use botseat_core::models::{Channel, EnqueueJob, LibraryEntry};
use botseat_db::{JobQueueRepo, LibraryRepo, Spec005BotRepo, Spec005ChatRepo, Spec005GroupRepo};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::spec005::bots::load_owned_bot;
use crate::state::AppState;

// ----------------------------------------------------------------------------
// Channels & Groups CRUD (`FP-030`, `FP-033`, `FP-034`)
// ----------------------------------------------------------------------------

pub async fn list_channels(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let channels: Vec<_> = repo
        .list_channels_for_owner(&auth.user_id)
        .await?
        .into_iter()
        .filter(|c| !matches!(c.kind, ChannelKind::AgentDm | ChannelKind::BotSideChat))
        .collect();
    Ok(Json(json!({ "channels": channels })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateChannelRequest {
    pub name: String,
    pub description: Option<String>,
    pub group_mode: Option<String>,
    pub member_bot_ids: Vec<Uuid>,
    pub coordinator_bot_id: Option<Uuid>,
    pub wake_policy: Option<String>,
}

/// Enqueues the proactive kickoff sequence for a newly created group chat:
/// the group owner bot announces the group's purpose first, then each remaining member reads the
/// group context and speaks once in ordinal order.
///
/// Group owner resolution priority:
/// 1. Explicit `coordinatorBotId` (if it belongs to `members`),
/// 2. The user's primary bot (`is_primary = true`) if it belongs to `members`,
/// 3. The creating bot (when created via `CreateChannel`) if it belongs to `members`,
/// 4. The first group member (`members[0]`).
pub(crate) async fn enqueue_group_kickoff(
    state: &AppState,
    channel: &Channel,
    members: &[GroupMemberDescriptor],
    creator_bot: Option<(Uuid, String)>,
) -> ApiResult<()> {
    if members.is_empty() {
        return Ok(());
    }

    let coordinator_id = channel
        .metadata
        .get("coordinatorBotId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|cid| members.iter().any(|m| m.bot_id == *cid));

    let owner_member = if let Some(cid) = coordinator_id {
        members.iter().find(|m| m.bot_id == cid)
    } else {
        let member_ids: Vec<Uuid> = members.iter().map(|m| m.bot_id).collect();
        let primary_member_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM bots WHERE id = ANY($1) AND is_primary = TRUE LIMIT 1",
        )
        .bind(&member_ids)
        .fetch_optional(&state.pool)
        .await?;
        if let Some(pid) = primary_member_id {
            members.iter().find(|m| m.bot_id == pid)
        } else if let Some((creator_id, _)) = creator_bot.as_ref() {
            members
                .iter()
                .find(|m| m.bot_id == *creator_id)
                .or_else(|| members.first())
        } else {
            members.first()
        }
    };

    let Some(owner) = owner_member else {
        return Ok(());
    };
    let remaining_bot_ids: Vec<String> = members
        .iter()
        .filter(|m| m.bot_id != owner.bot_id)
        .map(|m| m.bot_id.to_string())
        .collect();

    let mut job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "group_kickoff",
            "channelId": channel.id,
            "stage": "owner_announce",
            "stepIndex": 0,
            "botId": owner.bot_id,
            "ownerBotId": owner.bot_id,
            "ownerName": owner.name,
            "remainingBotIds": remaining_bot_ids,
            "groupName": channel.name,
            "groupDescription": channel.description,
            "creatorName": creator_bot.map(|(_, name)| name),
        }),
    );
    job.dedupe_key = Some(format!("group-kickoff:{}:0:{}", channel.id, owner.bot_id));
    let _ = JobQueueRepo::new(state.pool.clone())
        .enqueue_deduped(&job)
        .await?;
    Ok(())
}

pub async fn create_channel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateChannelRequest>,
) -> ApiResult<Response> {
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Group name must not be empty",
        ));
    }
    let mode: GroupMode = req
        .group_mode
        .as_deref()
        .unwrap_or("relay")
        .parse()
        .map_err(ApiError::from)?;
    let wake_policy = match req.wake_policy.as_deref() {
        Some(wp) => WakePolicy::parse(wp)?,
        None => WakePolicy::ChiefFirst,
    };

    let repo = Spec005GroupRepo::new(state.pool.clone());
    let (channel, members) = repo
        .create_group_channel(
            &auth.user_id,
            &req.name,
            req.description.as_deref(),
            mode,
            &req.member_bot_ids,
            req.coordinator_bot_id,
            wake_policy,
        )
        .await?;
    enqueue_group_kickoff(&state, &channel, &members, None).await?;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "channel": channel,
            "members": members.into_iter().map(|m| json!({
                "botId": m.bot_id,
                "name": m.name,
                "ordinal": m.ordinal,
            })).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListGroupsQuery {
    #[serde(default)]
    pub include_hidden: Option<String>,
}

pub async fn list_groups(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ListGroupsQuery>,
) -> ApiResult<Json<Value>> {
    let include_hidden = matches!(
        q.include_hidden.as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    );
    let repo = Spec005GroupRepo::new(state.pool.clone());
    let groups = repo.list_groups(&auth.user_id, include_hidden).await?;
    let views: Vec<Value> = groups
        .into_iter()
        .map(|(ch, members)| {
            json!({
                "id": ch.id,
                "name": ch.name,
                "description": ch.description,
                "groupMode": ch.group_mode.as_str(),
                "coordinatorBotId": ch.metadata.get("coordinatorBotId"),
                "wakePolicy": ch.metadata.get("wakePolicy").and_then(Value::as_str).unwrap_or("chief_first"),
                "hiddenFromSidebar": ch.hidden_from_sidebar,
                "memberCount": members.len(),
                "members": members.into_iter().map(|m| json!({
                    "botId": m.bot_id,
                    "name": m.name,
                    "ordinal": m.ordinal,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({ "groups": views })))
}

pub async fn get_channel_detail(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let channel = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let group_repo = Spec005GroupRepo::new(state.pool.clone());
    let members = group_repo.list_channel_members(channel_id).await?;
    let messages = chat_repo.list_history(channel_id, None, 100).await?;
    let goal = group_repo.get_group_goal(channel_id).await?;
    Ok(Json(json!({
        "channel": channel,
        "members": members.into_iter().map(|m| json!({
            "botId": m.bot_id,
            "name": m.name,
            "ordinal": m.ordinal,
        })).collect::<Vec<_>>(),
        "messages": messages,
        "goal": goal,
    })))
}

pub async fn delete_channel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let channel = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    if channel.kind != ChannelKind::Group {
        return Err(ApiError::bad_request(
            "not_a_group",
            "Only group channels can be disbanded",
        ));
    }
    // Disbanding a group stops any in-flight round before its rows disappear.
    let _ = crate::stop::round_stop::stop_channel_round(
        &state,
        channel_id,
        crate::stop::round_stop::StopChannelRoundRequest::default(),
    )
    .await;
    let group_repo = Spec005GroupRepo::new(state.pool.clone());
    let _ = group_repo.delete_channel(channel_id).await?;
    state.wakeup.notify();
    Ok(Json(json!({ "ok": true, "channelId": channel_id })))
}

// ----------------------------------------------------------------------------
// Conversation Aggregate Endpoints (`/api/v0/conversations/:id`) (`FP-030`)
// ----------------------------------------------------------------------------

pub async fn get_conversation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(conversation_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let bot_repo = Spec005BotRepo::new(state.pool.clone());

    // Accept either a channel_id OR a bot_id (resolving its primary bot_dm)
    let (channel, bot) = if let Some(ch) = chat_repo.get_channel(conversation_id).await? {
        let _ = chat_repo
            .verify_channel_access(ch.id, &auth.user_id, auth.actor_ownership_epoch)
            .await?;
        let primary_bot_id = ch
            .metadata
            .get("botId")
            .and_then(Value::as_str)
            .or_else(|| {
                ch.metadata
                    .get("sideChat")
                    .and_then(|s| s.get("botId"))
                    .and_then(Value::as_str)
            })
            .and_then(|s| Uuid::parse_str(s).ok());
        let bot = match primary_bot_id {
            Some(bid) => bot_repo.get_bot(bid).await?,
            None => None,
        };
        (ch, bot)
    } else if bot_repo.get_bot(conversation_id).await?.is_some() {
        let b = load_owned_bot(&state, &auth, conversation_id).await?;
        let dm_id = bot_repo
            .find_primary_dm_channel(b.id)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("conversation_not_found", "Conversation not found")
            })?;
        let ch = chat_repo.get_channel(dm_id).await?.ok_or_else(|| {
            ApiError::not_found("conversation_not_found", "Conversation not found")
        })?;
        (ch, Some(b))
    } else {
        return Err(ApiError::not_found(
            "conversation_not_found",
            "Conversation not found",
        ));
    };

    let messages = chat_repo.list_history(channel.id, None, 100).await?;
    let run_rows = sqlx::query(
        "SELECT id, bot_id, origin, status, created_at, completed_at FROM runs WHERE channel_id = $1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(channel.id)
    .fetch_all(&state.pool)
    .await?;
    let runs: Vec<Value> = run_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").ok(),
                "botId": r.try_get::<Uuid, _>("bot_id").ok(),
                "origin": r.try_get::<String, _>("origin").ok(),
                "status": r.try_get::<String, _>("status").ok(),
            })
        })
        .collect();

    let sub_rows = sqlx::query(
        "SELECT id, subagent_type, description, status, created_at FROM subagents WHERE parent_channel_id = $1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(channel.id)
    .fetch_all(&state.pool)
    .await?;
    let subagents: Vec<Value> = sub_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<Uuid, _>("id").ok(),
                "subagentType": r.try_get::<String, _>("subagent_type").ok(),
                "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                "status": r.try_get::<String, _>("status").ok(),
            })
        })
        .collect();

    Ok(Json(json!({
        "channelId": channel.id,
        "bot": bot,
        "messages": messages,
        "runs": runs,
        "runItems": [],
        "subagents": subagents,
    })))
}

pub async fn post_conversation_message(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(conversation_id): Path<Uuid>,
    Json(req): Json<PostMessageRequest>,
) -> ApiResult<Response> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let bot_repo = Spec005BotRepo::new(state.pool.clone());

    let channel_id = if chat_repo.get_channel(conversation_id).await?.is_some() {
        conversation_id
    } else if bot_repo.get_bot(conversation_id).await?.is_some() {
        let b = load_owned_bot(&state, &auth, conversation_id).await?;
        bot_repo
            .find_primary_dm_channel(b.id)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("conversation_not_found", "Conversation not found")
            })?
    } else {
        return Err(ApiError::not_found(
            "conversation_not_found",
            "Conversation not found",
        ));
    };

    post_channel_message(
        State(state),
        Extension(auth),
        headers,
        Path(channel_id),
        Json(req),
    )
    .await
}

// ----------------------------------------------------------------------------
// History, Context Window, Reply Preview, Messages & Delivery Status (`FP-030`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    pub before: Option<i64>,
    pub limit: Option<i64>,
}

pub async fn get_channel_history(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let limit = q.limit.unwrap_or(100);
    let messages = repo.list_history(channel_id, q.before, limit).await?;
    let next_before = messages.first().map(|m| m.sequence);

    // Interleave agent-to-agent exchanges (bot_dm only) inside this page's time window.
    let page_full = messages.len() as i64 >= limit.clamp(1, 200);
    let after = if page_full {
        messages.first().map(|m| m.created_at)
    } else {
        None
    };
    let before = match q.before {
        Some(seq) => {
            repo.message_created_at_from_sequence(channel_id, seq)
                .await?
        }
        None => None,
    };
    let stopped_at: Vec<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT DISTINCT completed_at FROM runs
         WHERE channel_id = $1 AND status = 'cancelled' AND error = 'cancelled_by_user'
           AND completed_at IS NOT NULL AND ($2::timestamptz IS NULL OR completed_at >= $2)
           AND ($3::timestamptz IS NULL OR completed_at < $3)
         ORDER BY completed_at DESC LIMIT 100",
    )
    .bind(channel_id)
    .bind(after)
    .bind(before)
    .fetch_all(&state.pool)
    .await?;
    let projected = repo.list_a2a_projection(channel_id, after, before).await?;
    let merged: Vec<Value> = if projected.is_empty() {
        messages
            .iter()
            .map(|m| serde_json::to_value(m).unwrap_or(Value::Null))
            .collect()
    } else {
        let mut entries: Vec<(chrono::DateTime<chrono::Utc>, Value)> = messages
            .iter()
            .map(|m| (m.created_at, serde_json::to_value(m).unwrap_or(Value::Null)))
            .collect();
        for v in projected {
            let at = v
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&chrono::Utc))
                .unwrap_or_else(chrono::Utc::now);
            entries.push((at, v));
        }
        entries.sort_by_key(|(at, _)| *at);
        entries.into_iter().map(|(_, v)| v).collect()
    };
    Ok(Json(json!({
        "channelId": channel_id,
        "messages": merged,
        "stoppedAt": stopped_at,
        "nextBefore": next_before,
    })))
}

/// `GET /api/channels/{id}/activity` — live bot run activity (thinking / tool captions).
pub async fn get_channel_activity(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let runs = repo.list_channel_activity(channel_id).await?;
    Ok(Json(json!({
        "channelId": channel_id,
        "runs": runs,
    })))
}

#[derive(Debug, Deserialize)]
pub struct MessageContextQuery {
    pub before: Option<i64>,
    pub after: Option<i64>,
}

pub async fn get_message_context(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    Query(q): Query<MessageContextQuery>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let (target, window) = repo
        .get_message_context(message_id, q.before.unwrap_or(15), q.after.unwrap_or(15))
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(target.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    Ok(Json(json!({
        "targetMessage": target,
        "messages": window,
    })))
}

#[derive(Debug, Deserialize)]
pub struct ReplyPreviewQuery {
    pub after: Option<u64>,
    pub timeout_ms: Option<u64>,
}

pub async fn get_reply_preview(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Query(q): Query<ReplyPreviewQuery>,
) -> ApiResult<Response> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let timeout = Duration::from_millis(q.timeout_ms.unwrap_or(5_000).clamp(50, 25_000));
    let snap = state
        .spec005
        .reply_preview
        .wait_for_update(channel_id, q.after, timeout)
        .await;
    let mut resp = (StatusCode::OK, Json(snap)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

pub async fn get_channel_library(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let files = LibraryRepo::new(state.pool.clone())
        .list_group_files(&auth.user_id, channel_id)
        .await?;
    let items: Vec<_> = files
        .iter()
        .map(crate::library::routes::entry_to_json)
        .collect();
    Ok(Json(json!({ "channelId": channel_id, "items": items })))
}

pub async fn get_channel_client_state(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let ch = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    Ok(Json(json!({
        "channelId": ch.id,
        "hiddenFromSidebar": ch.hidden_from_sidebar,
        "notificationsMuted": ch.notifications_muted,
        "groupMode": ch.group_mode.as_str(),
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostMessageRequest {
    pub content: String,
    pub client_id: Option<String>,
    pub root_message_id: Option<Uuid>,
    pub metadata: Option<Value>,
    pub delivery_mode: Option<String>,
}

/// `POST /api/v0/channels/:id/messages` -> `202`
/// Runs under per-channel advisory lock:
/// - Re-checks `clientId` idempotency inside the lock (prevents duplicate retry from dismissing new cards)
/// - Dismisses open Question Card in same scope as `moved-on`
/// - Routes group messages (`relay` or `coordinated`) into `channel_rounds` + `channel_deliveries`
pub async fn post_channel_message(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<PostMessageRequest>,
) -> ApiResult<Response> {
    let has_text = !req.content.trim().is_empty();
    let attachment_shas: Vec<String> = req
        .metadata
        .as_ref()
        .and_then(|m| m.get("attachments"))
        .and_then(Value::as_array)
        .map(|atts| {
            atts.iter()
                .filter_map(|att| {
                    att.get("sha256")
                        .and_then(Value::as_str)
                        .or_else(|| {
                            att.get("assetRef")
                                .and_then(Value::as_str)
                                .and_then(|r| r.strip_prefix("asset:"))
                        })
                        .map(|s| s.trim().to_ascii_lowercase())
                })
                .collect()
        })
        .unwrap_or_default();

    if !has_text {
        let raw_atts_len = req
            .metadata
            .as_ref()
            .and_then(|m| m.get("attachments"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if raw_atts_len == 0 || attachment_shas.len() != raw_atts_len {
            return Err(ApiError::bad_request(
                "invalid_request",
                "Message content or valid attachments must be provided",
            ));
        }
        for sha in &attachment_shas {
            if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err(ApiError::bad_request(
                    "invalid_asset_hash",
                    "Attachment sha256 must be a valid 64-character hex digest",
                ));
            }
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM assets WHERE sha256 = $1)")
                    .bind(sha)
                    .fetch_one(&state.pool)
                    .await?;
            if !exists {
                return Err(ApiError::bad_request(
                    "asset_not_found",
                    format!("Referenced attachment asset '{sha}' does not exist"),
                ));
            }
        }
    }

    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let channel = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let mut effective_metadata = req.metadata.clone();
    let supports_panel = crate::spec023::client_supports_parallel_tasks(&headers, None)
        || req
            .delivery_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("panel"));
    if supports_panel {
        let mut obj = effective_metadata
            .take()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        obj.entry("deliveryMode".to_owned())
            .or_insert_with(|| json!("panel"));
        effective_metadata = Some(Value::Object(obj));
    }

    let attachments_meta = effective_metadata.clone();
    let send_res = chat_repo
        .send_user_message_atomic(
            channel_id,
            &req.content,
            req.client_id.as_deref(),
            req.root_message_id,
            effective_metadata,
        )
        .await?;

    // Index `bot_dm` and `bot_side_chat` message attachments into `library_entries` bound to this bot
    if !send_res.was_duplicate
        && matches!(channel.kind, ChannelKind::BotDm | ChannelKind::BotSideChat)
        && let Some(atts) = attachments_meta
            .as_ref()
            .and_then(|m| m.get("attachments"))
            .and_then(Value::as_array)
        && !atts.is_empty()
    {
        let dm_bot_id = channel
            .metadata
            .get("botId")
            .and_then(Value::as_str)
            .or_else(|| {
                channel
                    .metadata
                    .get("sideChat")
                    .and_then(|s| s.get("botId"))
                    .and_then(Value::as_str)
            })
            .and_then(|s| Uuid::parse_str(s).ok());
        if let Some(bot_id) = dm_bot_id {
            let mut tx = state.pool.begin().await?;
            let now = Utc::now();
            for att in atts {
                let sha = att.get("sha256").and_then(Value::as_str).or_else(|| {
                    att.get("assetRef")
                        .and_then(Value::as_str)
                        .and_then(|r| r.strip_prefix("asset:"))
                });
                let Some(sha256) = sha else {
                    continue;
                };
                if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let asset_row =
                    sqlx::query("SELECT original_name, mime_type FROM assets WHERE sha256 = $1")
                        .bind(sha256)
                        .fetch_optional(&mut *tx)
                        .await?;
                let Some(asset_row) = asset_row else {
                    continue;
                };
                let orig_name: Option<String> = asset_row.try_get("original_name")?;
                let db_mime: String = asset_row.try_get("mime_type")?;
                let file_name = att
                    .get("fileName")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(orig_name);
                let mime_type = att
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or(db_mime);
                let title = file_name
                    .clone()
                    .unwrap_or_else(|| format!("File {}", &sha256[..8]));
                let sys_tags = derive_library_system_tags(
                    Some(&mime_type),
                    file_name.as_deref(),
                    "chat_attachment",
                    false,
                );
                let _ = LibraryRepo::upsert_or_merge_in_tx(
                    &mut tx,
                    &LibraryEntry {
                        id: new_uuid_v7(),
                        owner_id: auth.user_id.clone(),
                        bot_id: Some(bot_id),
                        kind: LibraryEntryKind::File,
                        source_kind: "chat_attachment".to_owned(),
                        origin: LibraryOrigin::User,
                        dedupe_key: None,
                        title,
                        search_snippet: None,
                        asset_sha256: Some(sha256.to_owned()),
                        file_name,
                        mime_type: Some(mime_type),
                        pinned: false,
                        last_opened_at: None,
                        system_tags: sys_tags,
                        custom_tags: Vec::new(),
                        outcome_links: json!([]),
                        trashed_at: None,
                        trash_purge_at: None,
                        archived_at: None,
                        archive_purge_at: None,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .await?;
            }
            tx.commit().await?;
        }
    }

    let mut round_id = None;
    let mut responder_ids = Vec::new();
    if !send_res.was_duplicate && channel.kind == ChannelKind::Group {
        let group_repo = Spec005GroupRepo::new(state.pool.clone());
        let members = group_repo.list_channel_members(channel_id).await?;
        responder_ids = match channel.group_mode {
            GroupMode::Relay => resolve_relay_responder_ids(&req.content, &members),
            GroupMode::Coordinated => {
                let coord_id = channel
                    .metadata
                    .get("coordinatorBotId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .or_else(|| members.first().map(|m| m.bot_id))
                    .unwrap_or_else(Uuid::nil);
                let wake_policy = channel
                    .metadata
                    .get("wakePolicy")
                    .and_then(Value::as_str)
                    .and_then(|s| WakePolicy::parse(s).ok())
                    .unwrap_or(WakePolicy::ChiefFirst);
                resolve_coordinated_responder_ids(&req.content, &members, coord_id, wake_policy)
            }
        };

        if !responder_ids.is_empty() {
            let (round, _) = group_repo
                .create_round_with_deliveries(
                    channel_id,
                    send_res.message.id,
                    req.root_message_id,
                    None,
                    &responder_ids,
                )
                .await?;
            round_id = Some(round.id);
        }
    }

    state.wakeup.notify();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "message": send_res.message,
            "duplicate": send_res.was_duplicate,
            "dismissedQuestionIds": send_res.dismissed_question_ids,
            "roundId": round_id,
            "responderBotIds": responder_ids,
        })),
    )
        .into_response())
}

pub async fn get_message_delivery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((channel_id, client_id)): Path<(Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let msg = repo
        .get_message_by_client_id(channel_id, &client_id)
        .await?;
    match msg {
        Some(m) => Ok(Json(json!({
            "delivered": true,
            "clientId": client_id,
            "messageId": m.id,
            "sequence": m.sequence,
            "status": m.message_status.as_str(),
        }))),
        None => Ok(Json(json!({
            "delivered": false,
            "clientId": client_id,
        }))),
    }
}

// ----------------------------------------------------------------------------
// Channel Settings, Avatar, Members, Coordination & Group Tasks (`FP-033`, `FP-034`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct PatchChannelNameRequest {
    pub name: String,
}

pub async fn patch_channel_name(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<PatchChannelNameRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let ch = repo
        .update_channel_name_or_profile(channel_id, Some(req.name.trim()), None, None)
        .await?
        .ok_or_else(|| ApiError::not_found("channel_not_found", "Channel not found"))?;
    state.wakeup.notify();
    Ok(Json(json!({ "channel": ch })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchChannelProfileRequest {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub working_directory: Option<Option<String>>,
}

pub async fn patch_channel_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<PatchChannelProfileRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let desc_ref = req.description.as_ref().map(|o| o.as_deref());
    let wd_ref = req.working_directory.as_ref().map(|o| o.as_deref());
    let ch = repo
        .update_channel_name_or_profile(channel_id, req.name.as_deref(), desc_ref, wd_ref)
        .await?
        .ok_or_else(|| ApiError::not_found("channel_not_found", "Channel not found"))?;
    state.wakeup.notify();
    Ok(Json(json!({ "channel": ch })))
}

#[derive(Debug, Deserialize)]
pub struct PatchChannelHiddenRequest {
    pub hidden: bool,
}

pub async fn patch_channel_hidden(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<PatchChannelHiddenRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let ch = repo
        .set_channel_hidden(channel_id, req.hidden)
        .await?
        .ok_or_else(|| ApiError::not_found("channel_not_found", "Channel not found"))?;
    state.wakeup.notify();
    Ok(Json(json!({ "channel": ch })))
}

pub async fn get_channel_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Response> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let ch = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let sha = ch
        .avatar_path
        .as_deref()
        .ok_or_else(|| ApiError::not_found("avatar_not_found", "Channel avatar not found"))?;
    let path = state.assets.blob_path(sha);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("avatar_not_found", "Channel avatar missing"))?;
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(resp)
}

pub async fn put_channel_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    if body.is_empty() || body.len() > 5 * 1024 * 1024 {
        return Err(ApiError::bad_request(
            "invalid_avatar",
            "Avatar must be 1 byte..=5 MiB",
        ));
    }
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(body)]);
    let stored = state
        .assets
        .store_stream(&state.pool, stream, "image/png", Some("channel-avatar.png"))
        .await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE channels SET avatar_path = $2, updated_at = now() WHERE id = $1")
        .bind(channel_id)
        .bind(&stored.sha256)
        .execute(&mut *tx)
        .await?;
    botseat_db::EventLogRepo::append_in_tx(
        &mut tx,
        &botseat_core::models::NewEvent {
            topic: botseat_core::event_topics::CHANNEL_AVATAR_UPDATED.to_owned(),
            entity_id: Some(channel_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "hasAvatar": true,
                "sha256": stored.sha256,
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(Json(json!({ "ok": true, "sha256": stored.sha256 })))
}

pub async fn delete_channel_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE channels SET avatar_path = NULL, updated_at = now() WHERE id = $1")
        .bind(channel_id)
        .execute(&mut *tx)
        .await?;
    botseat_db::EventLogRepo::append_in_tx(
        &mut tx,
        &botseat_core::models::NewEvent {
            topic: botseat_core::event_topics::CHANNEL_AVATAR_UPDATED.to_owned(),
            entity_id: Some(channel_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "hasAvatar": false,
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(Json(json!({ "ok": true, "cleared": true })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutChannelMembersRequest {
    pub member_bot_ids: Vec<Uuid>,
    pub coordinator_bot_id: Option<Uuid>,
}

pub async fn put_channel_members(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<PutChannelMembersRequest>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let group_repo = Spec005GroupRepo::new(state.pool.clone());
    let (ch, members) = group_repo
        .update_group_members(
            channel_id,
            &auth.user_id,
            &req.member_bot_ids,
            req.coordinator_bot_id,
        )
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "channel": ch,
        "members": members.into_iter().map(|m| json!({
            "botId": m.bot_id,
            "name": m.name,
            "ordinal": m.ordinal,
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchCoordinationRequest {
    pub group_mode: Option<String>,
    pub coordinator_bot_id: Option<Uuid>,
    pub wake_policy: Option<String>,
    pub goal_title: Option<String>,
    pub goal_criteria: Option<String>,
    pub goal_stages: Option<Vec<String>>,
    pub goal_status: Option<String>,
}

pub async fn patch_channel_coordination(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<PatchCoordinationRequest>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let group_repo = Spec005GroupRepo::new(state.pool.clone());

    let mode = match req.group_mode.as_deref() {
        Some(m) => Some(m.parse::<GroupMode>()?),
        None => None,
    };
    let wake_policy = match req.wake_policy.as_deref() {
        Some(wp) => Some(WakePolicy::parse(wp)?),
        None => None,
    };

    let ch = group_repo
        .update_coordination_config(channel_id, mode, req.coordinator_bot_id, wake_policy)
        .await?;

    let goal = if req.goal_title.is_some() || req.goal_criteria.is_some() {
        let existing_goal = group_repo.get_group_goal(channel_id).await?;
        let title = req
            .goal_title
            .as_deref()
            .or_else(|| existing_goal.as_ref().map(|g| g.title.as_str()))
            .unwrap_or("")
            .to_owned();
        let criteria = req
            .goal_criteria
            .as_deref()
            .or_else(|| existing_goal.as_ref().and_then(|g| g.criteria.as_deref()));
        let gstatus = match req.goal_status.as_deref() {
            Some(s) => Some(GroupGoalStatus::parse(s)?),
            None => None,
        };
        let stages = req.goal_stages.unwrap_or_default();
        Some(
            group_repo
                .set_group_goal(channel_id, &title, criteria, &stages, gstatus)
                .await?,
        )
    } else {
        group_repo.get_group_goal(channel_id).await?
    };

    state.wakeup.notify();
    Ok(Json(json!({
        "channel": ch,
        "goal": goal,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListGroupTasksQuery {
    #[serde(default)]
    pub include_closed: bool,
}

pub async fn list_channel_tasks(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Query(q): Query<ListGroupTasksQuery>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let group_repo = Spec005GroupRepo::new(state.pool.clone());
    let tasks = group_repo
        .list_group_tasks(channel_id, q.include_closed)
        .await?;
    let goal = group_repo.get_group_goal(channel_id).await?;

    let mut open = 0usize;
    let mut in_progress = 0usize;
    let mut blocked = 0usize;
    let mut done = 0usize;
    let mut cancelled = 0usize;
    for t in &tasks {
        match t.status {
            GroupTaskStatus::Open => open += 1,
            GroupTaskStatus::InProgress => in_progress += 1,
            GroupTaskStatus::Blocked => blocked += 1,
            GroupTaskStatus::Done => done += 1,
            GroupTaskStatus::Cancelled => cancelled += 1,
        }
    }

    Ok(Json(json!({
        "channelId": channel_id,
        "tasks": tasks,
        "counts": {
            "open": open,
            "inProgress": in_progress,
            "blocked": blocked,
            "done": done,
            "cancelled": cancelled,
        },
        "goal": goal,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchGroupTaskRequest {
    pub action: String,
    pub expected_revision: i32,
    pub note: Option<String>,
}

pub async fn patch_channel_task(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((channel_id, task_number)): Path<(Uuid, i32)>,
    Json(req): Json<PatchGroupTaskRequest>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let action = match req.action.as_str() {
        "release" => GroupTaskAction::Release {
            actor_bot_id: None,
            is_owner: true,
            note: req.note,
        },
        "cancel" => GroupTaskAction::Cancel {
            actor_bot_id: None,
            is_owner: true,
            note: req.note,
        },
        other => {
            return Err(ApiError::bad_request(
                "invalid_request",
                format!("Unsupported owner task action '{other}'; expected 'release' or 'cancel'"),
            ));
        }
    };

    let group_repo = Spec005GroupRepo::new(state.pool.clone());
    let updated = group_repo
        .mutate_group_task(channel_id, task_number, Some(req.expected_revision), action)
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({ "task": updated })))
}

// ----------------------------------------------------------------------------
// Reactions & Interactive Cards (Question, User Form, Process Secret) (`FP-031`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ReactionRequest {
    pub emoji: String,
}

pub async fn post_message_reaction(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    Json(req): Json<ReactionRequest>,
) -> ApiResult<Response> {
    if req.emoji.trim().is_empty() || req.emoji.chars().count() > 32 {
        return Err(ApiError::bad_request("invalid_request", "Invalid emoji"));
    }
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let updated = repo
        .toggle_reaction(message_id, &auth.user_id, req.emoji.trim(), true)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    state.wakeup.notify();
    Ok((StatusCode::ACCEPTED, Json(json!({ "message": updated }))).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetResponseRequest {
    pub value: Value,
}

pub async fn post_widget_response(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    Json(req): Json<WidgetResponseRequest>,
) -> ApiResult<Response> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let res = repo
        .respond_question_card_atomic(message_id, req.value)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    if res.transitioned {
        state.wakeup.notify();
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "message": res.message,
            "transitioned": res.transitioned,
            "botWoken": res.should_wake_bot,
        })),
    )
        .into_response())
}

pub async fn post_widget_dismiss(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let res = repo
        .dismiss_question_card_atomic(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    if res.transitioned {
        state.wakeup.notify();
    }
    Ok(Json(json!({
        "message": res.message,
        "transitioned": res.transitioned,
        "botWoken": false,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitUserFormRequest {
    /// Ephemeral user-supplied field values (NEVER persisted in channel_messages, events, or logs!).
    #[serde(default)]
    pub values: serde_json::Map<String, Value>,
    /// Optional raw receipt returned by a host/browser driver for allowlist filtering.
    pub driver_receipt: Option<Value>,
}

pub async fn post_user_form(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    Json(req): Json<SubmitUserFormRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    if msg.metadata.get("userFormSubmittedAt").is_some()
        || msg.metadata.get("userFormReceipt").is_some()
    {
        return Err(ApiError::conflict(
            "user_form_already_submitted",
            "This user form card has already been submitted",
        ));
    }

    let form_spec_val = msg.metadata.get("userForm").ok_or_else(|| {
        ApiError::bad_request("not_a_user_form", "Message is not a user-form card")
    })?;
    let spec: UserFormSpec = serde_json::from_value(form_spec_val.clone()).map_err(|e| {
        ApiError::bad_request(
            "user_form_invalid",
            format!("Stored user form invalid: {e}"),
        )
    })?;
    validate_user_form_spec(&spec)?;

    let declared_ids: Vec<String> = spec.fields.iter().map(|f| f.id.clone()).collect();

    // When the caller did not supply a pre-computed `driver_receipt`, attempt direct
    // zero-plaintext host browser fill against the bot's target computer whenever the
    // form targets a browser page/domain and a live computer is configured.
    let effective_driver_receipt = match req.driver_receipt {
        Some(r) => Some(r),
        None => {
            let has_browser_target = spec.domain.is_some()
                || spec
                    .fields
                    .iter()
                    .any(|f| f.target.as_deref().is_some_and(|t| !t.trim().is_empty()));
            if has_browser_target {
                let target_bot_id = match msg.sender_bot_id {
                    Some(bid) => Some(bid),
                    None => sqlx::query_scalar::<_, Uuid>(
                        "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
                    )
                    .bind(msg.channel_id)
                    .fetch_optional(&state.pool)
                    .await
                    .ok()
                    .flatten(),
                };
                if let Some(bot_id) = target_bot_id
                    && let Some(target) =
                        crate::stop::resolve_computer_target(&state, None, bot_id).await
                {
                    state
                        .computer
                        .fill_user_form_with_auth(
                            &target.base_url,
                            target.control_token.as_deref(),
                            target.control_epoch,
                            bot_id,
                            &spec,
                            &req.values,
                        )
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                }
            } else {
                None
            }
        }
    };

    let pending_host_fill = effective_driver_receipt.is_none();

    // P1-10: When no host/browser driver receipt is supplied or produced, DO NOT fabricate `filled`/`held`.
    // Record honest `pending` (`pending_host_fill`) / `unfilled` status with `submitted: false`
    // while strictly discarding all user-supplied plaintext values!
    let raw_receipt = match effective_driver_receipt {
        Some(r) => r,
        None => {
            let fields_status: Vec<Value> = spec
                .fields
                .iter()
                .map(|f| {
                    let provided = req.values.get(&f.id).is_some_and(|v| !v.is_null());
                    let (st, diag) = if provided {
                        (UserFormReceiptStatus::Pending, "pending_host_fill")
                    } else {
                        (UserFormReceiptStatus::Unfilled, "user_skipped")
                    };
                    json!({
                        "fieldId": f.id,
                        "status": st,
                        "diagnostic": diag,
                    })
                })
                .collect();
            json!({
                "submitted": false,
                "fields": fields_status,
            })
        }
    };

    // Strict allowlist filter guarantees ZERO plaintext values survive into DB/events/LLM
    let receipt = parse_user_form_receipt(&raw_receipt, &declared_ids)?;
    let updated = repo
        .save_user_form_receipt(message_id, &receipt)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    state.wakeup.notify();

    Ok(Json(json!({
        "ok": true,
        "status": if pending_host_fill { "pending_host_fill" } else { "completed" },
        "pendingHostFill": pending_host_fill,
        "receipt": receipt,
        "messageId": updated.id,
        "botWoken": true,
    })))
}

pub async fn post_user_form_prefill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let form_spec_val = msg.metadata.get("userForm").ok_or_else(|| {
        ApiError::bad_request("not_a_user_form", "Message is not a user-form card")
    })?;
    let spec: UserFormSpec = serde_json::from_value(form_spec_val.clone()).map_err(|e| {
        ApiError::bad_request(
            "user_form_invalid",
            format!("Stored user form invalid: {e}"),
        )
    })?;
    validate_user_form_spec(&spec)?;

    let probes: Vec<Value> = spec
        .fields
        .iter()
        .map(|f| {
            json!({
                "fieldId": f.id,
                "hasTarget": f.target.as_deref().is_some_and(|t| !t.trim().is_empty()),
                "secret": f.secret,
            })
        })
        .collect();
    Ok(Json(json!({
        "domain": spec.domain,
        "fields": probes,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitProcessSecretRequest {
    pub name: String,
    pub value: String,
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub protected: bool,
}

/// `POST /api/v0/channel-messages/:mid/secret` -> `202`
/// Encrypts secret into `71 process_secrets` under `(owner_key, name)`; NEVER stores plaintext
/// in `channel_messages`, `events`, or logs (`Spec 005` §6.5).
pub async fn post_message_secret(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    Json(req): Json<SubmitProcessSecretRequest>,
) -> ApiResult<Response> {
    let valid_name = normalize_process_secret_name(&req.name)?;
    if req.value.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Secret value must not be empty",
        ));
    }

    let repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    // P2: Verify target message is actually a process-secret request card
    let is_secret_card = msg.metadata.get("type").and_then(Value::as_str) == Some("secret")
        || msg
            .metadata
            .get("widget")
            .and_then(|w| w.get("kind"))
            .and_then(Value::as_str)
            == Some("secret")
        || msg.metadata.get("secretRequest").is_some();
    if !is_secret_card {
        return Err(ApiError::bad_request(
            "not_a_secret_card",
            "Target message is not a process-secret input card",
        ));
    }

    // P2: Validate explicit `bot_id` ownership & lifecycle
    let target_bot_id = match req.bot_id {
        Some(bid) => {
            let _ = load_owned_bot(&state, &auth, bid).await?;
            Some(bid)
        }
        None => msg.sender_bot_id,
    };

    let owner_key = format!("user:{}", auth.user_id);
    repo.upsert_process_secret(
        &state.config.auth_secret,
        &owner_key,
        &valid_name,
        target_bot_id,
        req.protected,
        &req.value,
        Some(message_id),
    )
    .await?;
    state.wakeup.notify();

    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "name": valid_name,
            "stored": true,
            "protected": req.protected,
        })),
    )
        .into_response())
}
