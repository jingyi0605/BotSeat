//! Project Space Primary-Bot Cross-Instance Group Chat Bridge & Local Endpoints (`Hub Spec 014` / `Spec 024`).
//!
//! Responsibilities:
//! - Inbound `project.*` event handling (`project.message_posted`, `project.card_updated`,
//!   `project.seat_changed`, `project.state_changed`) called from `collab_routes::internal_ingest_collab_events`
//! - Local `enterprise_channel` project-chat binding whose ONLY local member is this instance's primary bot
//! - Deduplication by Hub `messageId`, per-channel sequence cursor advancement, and gap backfill via
//!   `GET /api/v1/projects/{id}/messages?afterSequence=`
//! - Mention-only triggering of primary-bot turns (`origin = "enterprise_project"`, never on self-messages
//!   or member-only mentions)
//! - Outbound primary-bot reply relay to Hub (`POST /api/v1/projects/{id}/messages` as `PRIMARY_BOT`)
//! - Local desktop endpoints (`GET /api/enterprise/projects`, seat authorization with auto-filled primary bot,
//!   seats lookup, message sync & human message posting, owner deliverable review)
//! - Primary-bot change reporting to Hub (`PUT /api/v1/internal/instances/{instanceId}/primary-bot`)

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{CollabDirection, JobQueueName, SpaceType};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, EnqueueJob, EnterpriseCollabEvent, NewEvent};
use botseat_db::{EventLogRepo, JobQueueRepo, Spec005BotRepo, Spec011CollabRepo};
use botseat_hub_protocol::collab::{InboundCollabEventType, InboundHubCollabEvent};
use botseat_hub_protocol::errors::ERR_PRIMARY_BOT_REQUIRED;
use botseat_hub_protocol::headers::HEADER_FILE_NAME;
use botseat_hub_protocol::paths::hub as hub_paths;
use botseat_hub_protocol::project::{
    MentionTarget, PostProjectMessageRequest, ProjectMessage, ProjectSeatStatus,
    ReportPrimaryBotRequest, ReviewProjectDeliverableRequest, SeatAuthorizationAction,
    SeatAuthorizationRequest,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::warn;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Optional header allowing Hub-proxied desktop requests to forward the user's Hub enterprise
/// session token (since Hub's reverse proxy strips `Authorization` before forwarding).
pub const HEADER_ENTERPRISE_SESSION: &str = "x-botseat-enterprise-session";

pub(crate) fn api_error_code_and_message(err: &ApiError) -> (String, String) {
    match err {
        ApiError::Core(c) => (c.code().to_owned(), c.message().to_owned()),
        ApiError::Custom { code, message, .. } => (code.clone(), message.clone()),
        ApiError::RangeNotSatisfiable { .. } => (
            "range_not_satisfiable".to_owned(),
            "Requested byte range is not satisfiable".to_owned(),
        ),
    }
}

pub(crate) fn require_enterprise_projects(state: &AppState) -> ApiResult<String> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_collab_disabled",
            "Enterprise project spaces are disabled in personal spaces",
        ));
    }
    Ok(state
        .config
        .space_env
        .enterprise_id
        .clone()
        .unwrap_or_else(|| "enterprise".to_owned()))
}

/// Extract the user's enterprise session Bearer token from `x-botseat-enterprise-session`
/// or `Authorization: Bearer <token>`.
pub fn extract_user_enterprise_bearer(headers: &HeaderMap) -> Option<String> {
    if let Some(raw) = headers
        .get(HEADER_ENTERPRISE_SESSION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = raw
            .trim()
            .strip_prefix("Bearer ")
            .or_else(|| raw.trim().strip_prefix("bearer "))
            .unwrap_or(raw.trim())
            .trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(raw) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = raw.trim();
        if let Some(tok) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(tok.to_owned());
        }
    }
    None
}

fn local_sender_for_project_message(
    sender_kind: &str,
    sender_instance_id: Option<&str>,
    sender_bot_id: Option<&str>,
    my_instance_id: Option<&str>,
    primary_bot_id: Option<Uuid>,
) -> (&'static str, Option<Uuid>) {
    match sender_kind.trim().to_ascii_uppercase().as_str() {
        "PRIMARY_BOT" => {
            let is_local_primary = primary_bot_id.is_some_and(|pbot| {
                sender_bot_id.is_some_and(|bid| bid == pbot.to_string())
                    || (sender_instance_id.is_some()
                        && my_instance_id.is_some()
                        && sender_instance_id == my_instance_id)
            });
            (
                "agent",
                if is_local_primary {
                    primary_bot_id
                } else {
                    None
                },
            )
        }
        "SYSTEM" => ("system", None),
        _ => ("user", None),
    }
}

fn build_local_message_metadata(
    project_id: &str,
    hub_channel_id: &str,
    hub_message_id: &str,
    sequence: i64,
    raw_project_message: Value,
) -> Value {
    json!({
        "channelKind": "project",
        "projectId": project_id,
        "hubChannelId": hub_channel_id,
        "hubMessageId": hub_message_id,
        "hubSequence": sequence,
        "projectMessage": raw_project_message,
    })
}

/// Resolve and cache this instance's seat metadata (`mySeatId`, `mySeatStatus`, `myMentionHandle`,
/// `mySeatBotId`) on the local project channel by querying Hub `GET /api/v1/projects/{id}/seats`
/// if not cached yet.
async fn resolve_my_seat_for_project(
    state: &AppState,
    repo: &Spec011CollabRepo,
    channel_id: Uuid,
    project_id: &str,
    member_id: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let meta = repo
        .get_channel_metadata(channel_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| json!({}));
    let cached_seat_id = meta
        .get("mySeatId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cached_status = meta
        .get("mySeatStatus")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cached_handle = meta
        .get("myMentionHandle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cached_bot_id = meta
        .get("mySeatBotId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if cached_seat_id.is_some()
        && (cached_bot_id.is_some() || cached_status.as_deref() != Some("AUTHORIZED"))
    {
        return (cached_seat_id, cached_status, cached_handle, cached_bot_id);
    }

    let Some(my_inst) = state
        .config
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (cached_seat_id, cached_status, cached_handle, cached_bot_id);
    };

    let path = hub_paths::project_seats(project_id);
    let Ok(resp) = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, member_id, None, &path)
        .await
    else {
        return (cached_seat_id, cached_status, cached_handle, cached_bot_id);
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
            let sid = seat
                .get("seatId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let handle = seat
                .get("mentionHandle")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let bot_id = seat
                .get("primaryBotId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let status_opt = if status.is_empty() {
                None
            } else {
                Some(status.to_owned())
            };
            let mut patch = serde_json::Map::new();
            if let Some(ref s) = sid {
                patch.insert("mySeatId".to_owned(), Value::String(s.clone()));
            }
            if let Some(ref st) = status_opt {
                patch.insert("mySeatStatus".to_owned(), Value::String(st.clone()));
            }
            if let Some(ref h) = handle {
                patch.insert("myMentionHandle".to_owned(), Value::String(h.clone()));
            }
            if let Some(ref bid) = bot_id {
                patch.insert("mySeatBotId".to_owned(), Value::String(bid.clone()));
            }
            if !patch.is_empty() {
                let _ = repo
                    .merge_channel_metadata(channel_id, &Value::Object(patch))
                    .await;
            }
            return (sid, status_opt, handle, bot_id);
        }
    }

    (cached_seat_id, cached_status, cached_handle, cached_bot_id)
}

/// Verify that `bot` is an active enterprise bot authorized to act as this instance's seat bot in
/// `project_id` (any active enterprise bot bound to the seat, or primary bot fallback when no
/// custom binding is cached yet; Hub remains the final 4-element authority).
pub(crate) async fn ensure_bot_authorized_for_project_seat(
    state: &AppState,
    bot: &Bot,
    project_id: &str,
) -> ApiResult<()> {
    let ent_id = require_enterprise_projects(state)?;
    if bot.space_type != SpaceType::Enterprise || !bot.is_active() {
        return Err(ApiError::forbidden(
            ERR_PRIMARY_BOT_REQUIRED,
            "Project space actions require an active enterprise bot",
        ));
    }

    let repo = Spec011CollabRepo::new(state.pool.clone());
    if let Some(binding) = repo
        .get_channel_binding_by_project_id(&ent_id, project_id)
        .await?
    {
        let (_, _, _, seat_bot_id) = resolve_my_seat_for_project(
            state,
            &repo,
            binding.channel_id,
            project_id,
            &bot.owner_user_id,
        )
        .await;
        if let Some(bound_id) = seat_bot_id {
            if bound_id == bot.id.to_string() {
                return Ok(());
            }
            return Err(ApiError::forbidden(
                ERR_PRIMARY_BOT_REQUIRED,
                "Only the bot currently assigned to this project's seat may perform project actions",
            ));
        }
    }

    if let Ok(seat) = crate::enterprise::project_schedules::resolve_instance_seat_from_hub(
        state,
        &bot.owner_user_id,
        None,
        None,
        project_id,
    )
    .await
        && let Some(bound_id) = seat.bot_id
    {
        if bound_id == bot.id.to_string() {
            return Ok(());
        }
        return Err(ApiError::forbidden(
            ERR_PRIMARY_BOT_REQUIRED,
            "Only the bot currently assigned to this project's seat may perform project actions",
        ));
    }

    if !bot.is_primary {
        return Err(ApiError::forbidden(
            ERR_PRIMARY_BOT_REQUIRED,
            "This bot is not assigned to the project seat",
        ));
    }
    Ok(())
}

const MAX_BACKFILL_PAGES: usize = 10;
const META_SYNCED_TAIL_START_SEQ: &str = "syncedTailStartSequence";

struct BackfillPage {
    hub_channel_id: Option<String>,
    after_sequence: Option<i64>,
    latest_sequence: i64,
    min_sequence: Option<i64>,
    max_sequence: i64,
    messages: Vec<Value>,
    inserted_watched_message: bool,
}

async fn read_synced_tail_start(repo: &Spec011CollabRepo, channel_id: Uuid) -> Option<i64> {
    repo.get_channel_metadata(channel_id)
        .await
        .ok()
        .flatten()
        .and_then(|meta| meta.get(META_SYNCED_TAIL_START_SEQ).and_then(Value::as_i64))
        .filter(|&seq| seq > 0)
}

async fn write_synced_tail_start(repo: &Spec011CollabRepo, channel_id: Uuid, seq: i64) {
    if seq > 0 {
        let _ = repo
            .merge_channel_metadata(channel_id, &json!({ META_SYNCED_TAIL_START_SEQ: seq }))
            .await;
    }
}

async fn fetch_hub_project_messages_raw(
    state: &AppState,
    member_id: &str,
    user_bearer: Option<&str>,
    project_id: &str,
    after_sequence: Option<i64>,
    limit: Option<i64>,
) -> ApiResult<Value> {
    let mut path = hub_paths::project_messages(project_id);
    let mut query_parts: Vec<String> = Vec::new();
    if let Some(after) = after_sequence {
        query_parts.push(format!("afterSequence={}", after.max(0)));
    }
    if let Some(lim) = limit {
        query_parts.push(format!("limit={}", lim.clamp(1, 500)));
    }
    if !query_parts.is_empty() {
        path.push('?');
        path.push_str(&query_parts.join("&"));
    }

    state
        .enterprise
        .hub_client
        .get_project_json(&state.config, member_id, user_bearer, &path)
        .await
}

#[allow(clippy::too_many_arguments)]
async fn persist_hub_project_messages_page(
    state: &AppState,
    repo: &Spec011CollabRepo,
    project_id: &str,
    hub_channel_id: &str,
    local_channel_id: Uuid,
    primary_bot_id: Option<Uuid>,
    resp: Value,
    watch_hub_msg_id: Option<&str>,
) -> ApiResult<BackfillPage> {
    let resp_channel_id = resp
        .get("channelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let effective_hub_channel_id = resp_channel_id.as_deref().unwrap_or(hub_channel_id);
    let after_sequence = resp.get("afterSequence").and_then(Value::as_i64);
    let messages = resp
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let my_inst = state.config.instance_id.as_deref();
    let mut min_seq: Option<i64> = None;
    let mut max_seq: i64 = 0;
    let mut inserted_watched_message = false;

    for msg in &messages {
        let Some(hub_msg_id) = msg
            .get("messageId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let seq = msg.get("sequence").and_then(Value::as_i64).unwrap_or(0);
        let sender_kind = msg
            .get("senderKind")
            .and_then(Value::as_str)
            .unwrap_or("HUMAN");
        let sender_inst = msg.get("senderInstanceId").and_then(Value::as_str);
        let sender_bot = msg.get("senderBotId").and_then(Value::as_str);
        let client_req_id = msg.get("clientRequestId").and_then(Value::as_str);
        let content = msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (local_sk, local_bot) = local_sender_for_project_message(
            sender_kind,
            sender_inst,
            sender_bot,
            my_inst,
            primary_bot_id,
        );
        let meta = build_local_message_metadata(
            project_id,
            effective_hub_channel_id,
            hub_msg_id,
            seq,
            msg.clone(),
        );
        let (_, was_inserted) = repo
            .upsert_project_channel_message(
                local_channel_id,
                hub_msg_id,
                client_req_id,
                local_sk,
                local_bot,
                content,
                &meta,
            )
            .await?;
        if was_inserted && watch_hub_msg_id == Some(hub_msg_id) {
            inserted_watched_message = true;
        }
        if seq > 0 {
            min_seq = Some(min_seq.map_or(seq, |cur| cur.min(seq)));
            if seq > max_seq {
                max_seq = seq;
            }
        }
    }

    let latest_sequence = resp
        .get("latestSequence")
        .and_then(Value::as_i64)
        .unwrap_or(max_seq);

    Ok(BackfillPage {
        hub_channel_id: resp_channel_id,
        after_sequence,
        latest_sequence,
        min_sequence: min_seq,
        max_sequence: max_seq,
        messages,
        inserted_watched_message,
    })
}

/// Pull messages from Hub `GET /api/v1/projects/{id}/messages` (omitting `afterSequence` when
/// `None` so Hub returns the latest contiguous tail) and persist them deduplicated locally.
#[allow(clippy::too_many_arguments)]
async fn backfill_project_messages(
    state: &AppState,
    repo: &Spec011CollabRepo,
    member_id: &str,
    user_bearer: Option<&str>,
    project_id: &str,
    hub_channel_id: &str,
    local_channel_id: Uuid,
    after_sequence: Option<i64>,
    limit: Option<i64>,
    primary_bot_id: Option<Uuid>,
    watch_hub_msg_id: Option<&str>,
) -> ApiResult<BackfillPage> {
    let resp = fetch_hub_project_messages_raw(
        state,
        member_id,
        user_bearer,
        project_id,
        after_sequence,
        limit,
    )
    .await?;
    persist_hub_project_messages_page(
        state,
        repo,
        project_id,
        hub_channel_id,
        local_channel_id,
        primary_bot_id,
        resp,
        watch_hub_msg_id,
    )
    .await
}

fn mentions_contain_seat(mentions: &[Value], my_seat_id: &str) -> bool {
    mentions.iter().any(|m| {
        m.get("kind").and_then(Value::as_str) == Some("seat")
            && m.get("seatId")
                .and_then(Value::as_str)
                .is_some_and(|sid| sid == my_seat_id)
    })
}

fn mentions_contain_member(mentions: &[Value], member_id: &str) -> bool {
    mentions.iter().any(|m| {
        m.get("kind").and_then(Value::as_str) == Some("member")
            && m.get("memberId")
                .and_then(Value::as_str)
                .is_some_and(|mid| mid == member_id)
    })
}

/// Handle an inbound `project.*` event pushed by Hub to `POST /api/internal/enterprise/collab/events`.
pub async fn handle_inbound_project_event(
    state: &AppState,
    enterprise_id: &str,
    kind: InboundCollabEventType,
    item: &InboundHubCollabEvent,
) -> ApiResult<()> {
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let ev_repo = EventLogRepo::new(state.pool.clone());
    let owner_hint = state.config.enterprise_owner_user_id.as_deref();
    let primary_bot = repo.find_active_enterprise_primary_bot(owner_hint).await?;
    let primary_bot_id = primary_bot.as_ref().map(|(id, _, _, _)| *id);
    let primary_owner_id = primary_bot
        .as_ref()
        .map(|(_, owner, _, _)| owner.as_str())
        .or(owner_hint)
        .unwrap_or("owner");

    let project_id = item
        .payload
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned();
    if project_id.is_empty() {
        warn!(
            hub_event_id = %item.hub_event_id,
            event_type = %item.event_type,
            "ignoring project.* collab event without projectId"
        );
        return Ok(());
    }

    let hub_channel_id = item
        .hub_channel_id
        .as_deref()
        .or_else(|| item.payload.get("channelId").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("project:{project_id}"));

    match kind {
        InboundCollabEventType::ProjectMessagePosted => {
            let Some(hub_message_id) = item
                .payload
                .get("messageId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                warn!(
                    hub_event_id = %item.hub_event_id,
                    "ignoring project.message_posted without messageId"
                );
                return Ok(());
            };
            let sequence = item
                .payload
                .get("sequence")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let sender_kind = item
                .payload
                .get("senderKind")
                .and_then(Value::as_str)
                .unwrap_or("HUMAN");
            let sender_seat_id = item
                .payload
                .get("senderSeatId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let sender_instance_id = item
                .payload
                .get("senderInstanceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let sender_bot_id = item
                .payload
                .get("senderBotId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let client_request_id = item
                .payload
                .get("clientRequestId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let content = item
                .payload
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mentions = item
                .payload
                .get("mentions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let pair_round = item.payload.get("pairRound").cloned();
            let project_name = item
                .payload
                .get("projectName")
                .and_then(Value::as_str)
                .unwrap_or("");

            let binding = repo
                .ensure_project_channel_binding(
                    enterprise_id,
                    &hub_channel_id,
                    &project_id,
                    project_name,
                    "member",
                    &json!({ "channelKind": "project" }),
                    primary_bot_id,
                    None,
                )
                .await?;

            // Gap detection & backfill:
            // - When cursor == 0 and sequence > 1 (push-before-first-open), omit `afterSequence`
            //   so Hub returns the latest contiguous tail instead of #1..#200.
            // - When cursor > 0 and the gap spans multiple pages, page forward until caught up
            //   (falling back to a tail pull if the gap exceeds `MAX_BACKFILL_PAGES`).
            // Never advance `last_synced_sequence` across an unfilled hole.
            let synced_cursor = binding.last_synced_sequence.max(binding.after_sequence);
            let has_gap = (synced_cursor > 0 && sequence > synced_cursor + 1)
                || (synced_cursor == 0 && sequence > 1);
            let mut gap_resolved = !has_gap;
            let mut highest_contiguous = synced_cursor;
            let mut inserted_by_backfill = false;
            let mut new_tail_start: Option<i64> = None;

            if has_gap {
                if synced_cursor == 0 {
                    match backfill_project_messages(
                        state,
                        &repo,
                        primary_owner_id,
                        None,
                        &project_id,
                        &hub_channel_id,
                        binding.channel_id,
                        None,
                        None,
                        primary_bot_id,
                        Some(hub_message_id),
                    )
                    .await
                    {
                        Ok(page) => {
                            inserted_by_backfill |= page.inserted_watched_message;
                            if let Some(min_s) = page.min_sequence {
                                new_tail_start = Some(min_s);
                            }
                            if page.max_sequence > highest_contiguous {
                                highest_contiguous = page.max_sequence;
                            }
                            // If Hub's tail ended slightly before `sequence - 1`, page forward.
                            let mut pages_used = 1usize;
                            while highest_contiguous > 0
                                && highest_contiguous < sequence - 1
                                && pages_used < MAX_BACKFILL_PAGES
                            {
                                pages_used += 1;
                                match backfill_project_messages(
                                    state,
                                    &repo,
                                    primary_owner_id,
                                    None,
                                    &project_id,
                                    &hub_channel_id,
                                    binding.channel_id,
                                    Some(highest_contiguous),
                                    None,
                                    primary_bot_id,
                                    Some(hub_message_id),
                                )
                                .await
                                {
                                    Ok(next_page) => {
                                        inserted_by_backfill |= next_page.inserted_watched_message;
                                        if next_page.messages.is_empty()
                                            || next_page.max_sequence <= highest_contiguous
                                        {
                                            break;
                                        }
                                        highest_contiguous = next_page.max_sequence;
                                    }
                                    Err(err) => {
                                        warn!(
                                            project_id = %project_id,
                                            after_sequence = highest_contiguous,
                                            incoming_sequence = sequence,
                                            error = ?err,
                                            "Project message forward catch-up after initial tail backfill failed"
                                        );
                                        break;
                                    }
                                }
                            }
                            if highest_contiguous >= sequence - 1 {
                                gap_resolved = true;
                            }
                        }
                        Err(err) => {
                            warn!(
                                project_id = %project_id,
                                incoming_sequence = sequence,
                                error = ?err,
                                "Initial tail backfill failed for pushed project message; preserving cursor at 0"
                            );
                        }
                    }
                } else {
                    let mut forward_failed = false;
                    let mut pages_used = 0usize;
                    while highest_contiguous < sequence - 1 && pages_used < MAX_BACKFILL_PAGES {
                        pages_used += 1;
                        match backfill_project_messages(
                            state,
                            &repo,
                            primary_owner_id,
                            None,
                            &project_id,
                            &hub_channel_id,
                            binding.channel_id,
                            Some(highest_contiguous),
                            None,
                            primary_bot_id,
                            Some(hub_message_id),
                        )
                        .await
                        {
                            Ok(page) => {
                                inserted_by_backfill |= page.inserted_watched_message;
                                if page.messages.is_empty()
                                    || page.max_sequence <= highest_contiguous
                                {
                                    break;
                                }
                                highest_contiguous = page.max_sequence;
                                if highest_contiguous >= sequence - 1 {
                                    gap_resolved = true;
                                    break;
                                }
                                if page.latest_sequence > 0
                                    && highest_contiguous >= page.latest_sequence
                                {
                                    break;
                                }
                            }
                            Err(err) => {
                                forward_failed = true;
                                warn!(
                                    project_id = %project_id,
                                    after_sequence = highest_contiguous,
                                    incoming_sequence = sequence,
                                    error = ?err,
                                    "Project message gap backfill failed; preserving cursor for retry"
                                );
                                break;
                            }
                        }
                    }

                    if !gap_resolved && !forward_failed && pages_used >= MAX_BACKFILL_PAGES {
                        match backfill_project_messages(
                            state,
                            &repo,
                            primary_owner_id,
                            None,
                            &project_id,
                            &hub_channel_id,
                            binding.channel_id,
                            None,
                            None,
                            primary_bot_id,
                            Some(hub_message_id),
                        )
                        .await
                        {
                            Ok(tail) => {
                                inserted_by_backfill |= tail.inserted_watched_message;
                                if let Some(min_s) = tail.min_sequence
                                    && min_s > highest_contiguous + 1
                                {
                                    new_tail_start = Some(min_s);
                                }
                                if tail.max_sequence > highest_contiguous {
                                    highest_contiguous = tail.max_sequence;
                                }
                                if highest_contiguous >= sequence - 1 {
                                    gap_resolved = true;
                                }
                            }
                            Err(err) => {
                                warn!(
                                    project_id = %project_id,
                                    after_sequence = highest_contiguous,
                                    incoming_sequence = sequence,
                                    error = ?err,
                                    "Tail fallback backfill failed after large gap; preserving cursor"
                                );
                            }
                        }
                    }
                }
            }

            // Resolve this instance's seat & bound participating bot before persisting/waking.
            let (my_seat_id, my_seat_status, _, my_seat_bot_id_str) = resolve_my_seat_for_project(
                state,
                &repo,
                binding.channel_id,
                &project_id,
                primary_owner_id,
            )
            .await;

            let effective_seat_bot_id: Option<Uuid> = match my_seat_bot_id_str
                .as_deref()
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
            {
                Some(bid) => {
                    let bot_opt = Spec005BotRepo::new(state.pool.clone()).get_bot(bid).await?;
                    bot_opt
                        .filter(|b| b.space_type == SpaceType::Enterprise && b.is_active())
                        .map(|b| b.id)
                }
                None => primary_bot_id,
            };

            let my_inst = state.config.instance_id.as_deref();
            let (local_sk, local_bot) = local_sender_for_project_message(
                sender_kind,
                sender_instance_id,
                sender_bot_id,
                my_inst,
                effective_seat_bot_id,
            );
            let msg_meta = build_local_message_metadata(
                &project_id,
                &hub_channel_id,
                hub_message_id,
                sequence,
                item.payload.clone(),
            );
            let (local_msg_id, was_inserted_direct) = repo
                .upsert_project_channel_message(
                    binding.channel_id,
                    hub_message_id,
                    client_request_id,
                    local_sk,
                    local_bot,
                    content,
                    &msg_meta,
                )
                .await?;
            let was_inserted = was_inserted_direct || inserted_by_backfill;

            if synced_cursor == 0 && sequence == 1 && new_tail_start.is_none() {
                new_tail_start = Some(1);
            }
            if let Some(tail_start) = new_tail_start {
                write_synced_tail_start(&repo, binding.channel_id, tail_start).await;
            }
            if gap_resolved && sequence > highest_contiguous {
                highest_contiguous = sequence;
            }
            if highest_contiguous > synced_cursor {
                let _ = repo
                    .advance_channel_sync_cursor(binding.id, highest_contiguous)
                    .await?;
            }

            let channel_meta = repo
                .get_channel_metadata(binding.channel_id)
                .await?
                .unwrap_or_else(|| json!({}));
            let project_archived = channel_meta
                .get("projectStatus")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("ARCHIVED"));
            let seat_blocked = my_seat_status.as_deref().is_some_and(|s| {
                matches!(
                    s.trim().to_ascii_uppercase().as_str(),
                    "REVOKED" | "REMOVED" | "PENDING_AUTHORIZATION"
                )
            });

            let mentions_my_seat = my_seat_id
                .as_deref()
                .is_some_and(|sid| mentions_contain_seat(&mentions, sid));
            let mentions_owner = mentions_contain_member(&mentions, primary_owner_id);
            let is_self_seat = my_seat_id
                .as_deref()
                .is_some_and(|sid| sender_seat_id == Some(sid));
            let is_self_bot = sender_kind.eq_ignore_ascii_case("PRIMARY_BOT")
                && ((sender_instance_id.is_some()
                    && my_inst.is_some()
                    && sender_instance_id == my_inst)
                    || effective_seat_bot_id
                        .is_some_and(|sbot| sender_bot_id == Some(sbot.to_string().as_str())));

            let mut triggered_primary_bot = false;
            if was_inserted
                && mentions_my_seat
                && !is_self_seat
                && !is_self_bot
                && !project_archived
                && !seat_blocked
                && let Some(seat_bot_id) = effective_seat_bot_id
            {
                let mut wake_payload = json!({
                    "kind": "enterprise_project_turn",
                    "botId": seat_bot_id,
                    "channelId": binding.channel_id,
                    "messageId": local_msg_id,
                    "projectId": project_id,
                    "hubChannelId": hub_channel_id,
                    "hubMessageId": hub_message_id,
                    "seatId": my_seat_id,
                    "senderKind": sender_kind,
                    "senderDisplay": item.payload.get("senderDisplay").cloned().unwrap_or(Value::Null),
                });
                if let Some(pr) = pair_round
                    && !pr.is_null()
                    && let Some(obj) = wake_payload.as_object_mut()
                {
                    obj.insert("pairRound".to_owned(), pr);
                }
                let mut job = EnqueueJob::new(JobQueueName::BotWake, wake_payload);
                job.dedupe_key = Some(format!("enterprise-project-turn:{hub_message_id}"));
                let _ = JobQueueRepo::new(state.pool.clone())
                    .enqueue_deduped(&job)
                    .await?;
                triggered_primary_bot = true;
            }

            if was_inserted {
                let _ = ev_repo
                    .append(&NewEvent {
                        topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                        entity_id: Some(local_msg_id.to_string()),
                        payload: json!({
                            "channelId": binding.channel_id,
                            "messageId": local_msg_id,
                            "projectId": project_id,
                            "hubMessageId": hub_message_id,
                            "sequence": sequence,
                        }),
                    })
                    .await;
            }

            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_MESSAGE_POSTED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "hubChannelId": hub_channel_id,
                        "localChannelId": binding.channel_id,
                        "localMessageId": local_msg_id,
                        "hubMessageId": hub_message_id,
                        "sequence": sequence,
                        "senderKind": sender_kind,
                        "messageType": item.payload.get("messageType").cloned().unwrap_or_else(|| json!("text")),
                        "mentionedOwner": mentions_owner,
                        "triggeredPrimaryBot": triggered_primary_bot,
                        "wasInserted": was_inserted,
                    }),
                })
                .await;
        }

        InboundCollabEventType::ProjectCardUpdated => {
            let Some(delegation_id) = item
                .payload
                .get("delegationId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Ok(());
            };
            let delivery_id = item
                .payload
                .get("deliveryId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let status = item
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("updated");
            let comment = item.payload.get("comment").and_then(Value::as_str);

            let binding_opt = match repo
                .get_channel_binding_by_project_id(enterprise_id, &project_id)
                .await?
            {
                Some(b) => Some(b),
                None => {
                    repo.get_channel_binding_by_hub_id(enterprise_id, &hub_channel_id)
                        .await?
                }
            };
            let mut updated_msg_ids = Vec::new();
            if let Some(binding) = binding_opt {
                updated_msg_ids = repo
                    .update_project_card_status(
                        binding.channel_id,
                        delegation_id,
                        delivery_id,
                        status,
                        comment,
                    )
                    .await?;
                for mid in &updated_msg_ids {
                    let _ = ev_repo
                        .append(&NewEvent {
                            topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                            entity_id: Some(mid.to_string()),
                            payload: json!({
                                "channelId": binding.channel_id,
                                "messageId": mid,
                                "projectId": project_id,
                                "delegationId": delegation_id,
                                "deliveryId": delivery_id,
                                "cardStatus": status,
                            }),
                        })
                        .await;
                }
            }

            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_CARD_UPDATED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "delegationId": delegation_id,
                        "deliveryId": delivery_id,
                        "status": status,
                        "comment": comment,
                        "updatedMessageIds": updated_msg_ids,
                    }),
                })
                .await;
        }

        InboundCollabEventType::ProjectSeatChanged => {
            let seat_id = item
                .payload
                .get("seatId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let event_instance_id = item
                .payload
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::trim);
            let status = item
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("PENDING_AUTHORIZATION");
            let mention_handle = item
                .payload
                .get("mentionHandle")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let event_bot_id = item
                .payload
                .get("primaryBotId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let bot_replaced = item
                .payload
                .get("botReplaced")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let is_my_instance = state
                .config
                .instance_id
                .as_deref()
                .is_some_and(|my| event_instance_id == Some(my));

            let mut meta_patch = serde_json::Map::new();
            if is_my_instance {
                if let Some(ref sid) = seat_id {
                    meta_patch.insert("mySeatId".to_owned(), Value::String(sid.clone()));
                }
                meta_patch.insert("mySeatStatus".to_owned(), Value::String(status.to_owned()));
                if let Some(ref h) = mention_handle {
                    meta_patch.insert("myMentionHandle".to_owned(), Value::String(h.clone()));
                }
                if let Some(ref bid) = event_bot_id {
                    meta_patch.insert("mySeatBotId".to_owned(), Value::String(bid.clone()));
                }
            }

            let target_bot_uuid = if is_my_instance {
                event_bot_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .or(primary_bot_id)
            } else {
                primary_bot_id
            };

            let meta_patch_val = (!meta_patch.is_empty()).then_some(Value::Object(meta_patch));
            let binding = repo
                .ensure_project_channel_binding(
                    enterprise_id,
                    &hub_channel_id,
                    &project_id,
                    "",
                    "member",
                    &json!({ "channelKind": "project" }),
                    target_bot_uuid,
                    meta_patch_val.as_ref(),
                )
                .await?;

            if is_my_instance {
                if let Some(bid) = event_bot_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    let _ = repo
                        .set_project_channel_seat_bot(binding.channel_id, bid)
                        .await;
                    if bot_replaced {
                        let _ = repo
                            .cancel_active_project_runs(binding.channel_id, "seat_bot_replaced")
                            .await?;
                        let _ = crate::enterprise::project_schedules::pause_and_rebind_project_schedules_for_bot(
                            state,
                            primary_owner_id,
                            &project_id,
                            bid,
                        )
                        .await;
                    }
                }
                if matches!(
                    status.trim().to_ascii_uppercase().as_str(),
                    "REVOKED" | "REMOVED"
                ) {
                    let _ = repo
                        .cancel_active_project_runs(binding.channel_id, "seat_revoked")
                        .await?;
                }
            }

            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_SEAT_CHANGED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "localChannelId": binding.channel_id,
                        "seatId": seat_id,
                        "instanceId": event_instance_id,
                        "status": status,
                        "mentionHandle": mention_handle,
                        "primaryBotId": event_bot_id,
                        "botReplaced": bot_replaced,
                        "isMyInstance": is_my_instance,
                        "reason": item.payload.get("reason").cloned().unwrap_or(Value::Null),
                    }),
                })
                .await;
        }

        InboundCollabEventType::ProjectStateChanged => {
            let status = item
                .payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("ACTIVE");
            let binding_opt = match repo
                .get_channel_binding_by_project_id(enterprise_id, &project_id)
                .await?
            {
                Some(b) => Some(b),
                None => {
                    repo.get_channel_binding_by_hub_id(enterprise_id, &hub_channel_id)
                        .await?
                }
            };
            let local_channel_id = if let Some(binding) = binding_opt {
                repo.merge_channel_metadata(
                    binding.channel_id,
                    &json!({ "projectStatus": status }),
                )
                .await?;
                if status.eq_ignore_ascii_case("ARCHIVED") {
                    let _ = repo
                        .cancel_active_project_runs(binding.channel_id, "project_archived")
                        .await?;
                }
                Some(binding.channel_id)
            } else {
                None
            };

            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_STATE_CHANGED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "localChannelId": local_channel_id,
                        "status": status,
                        "pausedDelegationIds": item.payload.get("pausedDelegationIds").cloned().unwrap_or_else(|| json!([])),
                    }),
                })
                .await;
        }

        InboundCollabEventType::ProjectKnowledgeChanged => {
            let item_id = item
                .payload
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let action = item
                .payload
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("updated");
            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "itemId": item_id,
                        "action": action,
                    }),
                })
                .await;
        }

        InboundCollabEventType::ProjectScheduleChanged => {
            let seat_id = item
                .payload
                .get("seatId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let routine_ref = item
                .payload
                .get("routineRef")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let action = item
                .payload
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("upserted");
            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_SCHEDULE_CHANGED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "seatId": seat_id,
                        "routineRef": routine_ref,
                        "action": action,
                    }),
                })
                .await;
        }

        _ => {}
    }

    Ok(())
}

// ============================================================================
// Desktop-facing Local Project Space Endpoints (`Hub Spec 014` §3.3.5)
// ============================================================================

/// `GET /api/enterprise/projects`
/// Proxies Hub `GET /api/v1/me/workspaces`, ensures local `enterprise_channel` bindings for
/// participating projects (primary bot as only local member), and merges local unread counts.
pub async fn list_enterprise_projects(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let raw = state
        .enterprise
        .hub_client
        .get_project_json(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            hub_paths::ME_WORKSPACES,
        )
        .await?;

    let repo = Spec011CollabRepo::new(state.pool.clone());
    let primary_bot = repo
        .find_active_enterprise_primary_bot(Some(&auth.user_id))
        .await?;
    let primary_bot_id = primary_bot.as_ref().map(|(id, _, _, _)| *id);
    let my_inst = state.config.instance_id.as_deref();

    let items = raw
        .get("projects")
        .or_else(|| raw.get("workspaces"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut enriched = Vec::with_capacity(items.len());
    for mut proj in items {
        let participation = proj
            .get("participation")
            .and_then(Value::as_str)
            .unwrap_or("member");
        let project_id = proj
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let hub_channel_id = proj
            .get("chatChannelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if participation.eq_ignore_ascii_case("member")
            && !project_id.is_empty()
            && let Some(hc_id) = hub_channel_id
        {
            let name = proj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&project_id);
            let my_role = proj
                .get("myRole")
                .and_then(Value::as_str)
                .unwrap_or("MEMBER");
            let status = proj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("ACTIVE");

            let mut meta_patch = json!({
                "projectStatus": status,
                "projectName": name,
            });
            if let Some(seats) = proj.get("mySeats").and_then(Value::as_array)
                && let Some(my_seat) = seats.iter().find(|s| {
                    let s_inst = s.get("instanceId").and_then(Value::as_str);
                    let s_status = s.get("status").and_then(Value::as_str).unwrap_or("");
                    !s_status.eq_ignore_ascii_case("REMOVED")
                        && my_inst.is_none_or(|inst| s_inst == Some(inst))
                })
                && let Some(obj) = meta_patch.as_object_mut()
            {
                if let Some(sid) = my_seat.get("seatId").and_then(Value::as_str) {
                    obj.insert("mySeatId".to_owned(), Value::String(sid.to_owned()));
                }
                if let Some(st) = my_seat.get("status").and_then(Value::as_str) {
                    obj.insert("mySeatStatus".to_owned(), Value::String(st.to_owned()));
                }
                if let Some(h) = my_seat.get("mentionHandle").and_then(Value::as_str) {
                    obj.insert("myMentionHandle".to_owned(), Value::String(h.to_owned()));
                }
            }

            let binding = repo
                .ensure_project_channel_binding(
                    &ent_id,
                    &hc_id,
                    &project_id,
                    name,
                    my_role,
                    &json!({ "channelKind": "project" }),
                    primary_bot_id,
                    Some(&meta_patch),
                )
                .await?;
            let unread = repo
                .count_unread_channel_messages(binding.channel_id)
                .await?;
            if let Some(obj) = proj.as_object_mut() {
                obj.insert("localChannelId".to_owned(), json!(binding.channel_id));
                obj.insert("unreadCount".to_owned(), json!(unread));
                obj.insert(
                    "lastSyncedSequence".to_owned(),
                    json!(binding.last_synced_sequence),
                );
            }
        } else if let Some(obj) = proj.as_object_mut() {
            obj.insert("unreadCount".to_owned(), json!(0));
        }
        enriched.push(proj);
    }

    Ok(Json(json!({
        "enterpriseId": raw.get("enterpriseId").cloned().unwrap_or_else(|| json!(ent_id)),
        "enterpriseName": raw.get("enterpriseName").cloned().unwrap_or_else(|| json!("Enterprise")),
        "projects": enriched,
        "workspaces": enriched,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSeatAuthorizationRequest {
    pub action: SeatAuthorizationAction,
    #[serde(default, alias = "botId")]
    pub primary_bot_id: Option<String>,
    #[serde(default)]
    pub ownership_epoch: Option<i32>,
    #[serde(default)]
    pub bot_display_name: Option<String>,
}

/// Build `botAvatarRef` JSON (`{"icon":...,"color":...}`) from a primary bot's non-URL icon/color.
fn build_primary_bot_avatar_ref(bot: &Bot) -> Option<String> {
    let icon = bot.icon.as_deref().map(str::trim).filter(|s| {
        if s.is_empty() || s.starts_with('/') {
            return false;
        }
        let lower = s.to_ascii_lowercase();
        !(lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("data:")
            || lower.starts_with("blob:"))
    });
    let color = bot
        .color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if icon.is_none() && color.is_none() {
        return None;
    }
    Some(json!({ "icon": icon, "color": color }).to_string())
}

/// `POST /api/enterprise/projects/{id}/seats/{seat_id}/authorization`
/// Authorizes or revokes the employee's seat in a project space.
/// On `authorize`, accepts any active enterprise bot owned by the caller (`primaryBotId` / `botId`),
/// defaulting to the instance's primary bot when omitted. When switching to a different bot, cancels
/// active runs, swaps local channel membership, and pauses/rebinds local project schedules.
pub async fn authorize_project_seat(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, seat_id)): Path<(String, String)>,
    Json(req): Json<LocalSeatAuthorizationRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_projects(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let bot_repo = Spec005BotRepo::new(state.pool.clone());

    let (selected_bot, primary_bot_id, ownership_epoch, bot_display_name, bot_avatar_ref) =
        match req.action {
            SeatAuthorizationAction::Authorize => {
                let explicit_bot_id = req
                    .primary_bot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let resolved_bot: Option<Bot> = if let Some(raw_bid) = explicit_bot_id {
                    let bot_uuid = Uuid::parse_str(raw_bid).map_err(|_| {
                        ApiError::bad_request(
                            "invalid_bot_id",
                            format!("Invalid botId '{raw_bid}'"),
                        )
                    })?;
                    let bot = bot_repo.get_bot(bot_uuid).await?.ok_or_else(|| {
                        ApiError::not_found(
                            "bot_not_found",
                            "Selected bot was not found on this instance",
                        )
                    })?;
                    if bot.owner_user_id != auth.user_id {
                        return Err(ApiError::forbidden(
                            "bot_owner_mismatch",
                            "Only a bot owned by you can be assigned to your project seat",
                        ));
                    }
                    if bot.space_type != SpaceType::Enterprise || !bot.is_active() {
                        return Err(ApiError::conflict(
                            "bot_not_active",
                            "Only an active enterprise bot can participate in a project space",
                        ));
                    }
                    Some(bot)
                } else if let Some((pbot_id, _, _, _)) = repo
                    .find_active_enterprise_primary_bot(Some(&auth.user_id))
                    .await?
                {
                    bot_repo.get_bot(pbot_id).await?
                } else {
                    None
                };

                let target_bot = resolved_bot.ok_or_else(|| {
                    ApiError::conflict(
                        ERR_PRIMARY_BOT_REQUIRED,
                        "No active enterprise bot is available on this instance to authorize this seat",
                    )
                })?;

                let epoch = req.ownership_epoch.unwrap_or(target_bot.ownership_epoch);
                let display_name = req
                    .bot_display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| target_bot.name.clone());
                let avatar_ref =
                    Some(build_primary_bot_avatar_ref(&target_bot).unwrap_or_default());
                let bot_id_str = target_bot.id.to_string();
                (
                    Some(target_bot),
                    Some(bot_id_str),
                    Some(epoch),
                    Some(display_name),
                    avatar_ref,
                )
            }
            SeatAuthorizationAction::Revoke => (None, None, None, None, None),
        };

    let hub_req = SeatAuthorizationRequest {
        action: req.action,
        primary_bot_id: primary_bot_id.clone(),
        ownership_epoch,
        bot_display_name,
        bot_avatar_ref,
    };
    let body = serde_json::to_value(&hub_req).unwrap_or_else(|_| json!({}));
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let path = hub_paths::project_seat_authorization(&project_id, &seat_id);
    let resp = state
        .enterprise
        .hub_client
        .post_project_json_with_session(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            false,
            &path,
            &body,
            None,
        )
        .await?;

    let mut bot_replaced = false;
    if let Some(binding) = repo
        .get_channel_binding_by_project_id(&ent_id, &project_id)
        .await?
    {
        let prev_meta = repo
            .get_channel_metadata(binding.channel_id)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let prev_bot_id = prev_meta
            .get("mySeatBotId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let new_status = resp
            .get("seat")
            .and_then(|s| s.get("status"))
            .and_then(Value::as_str)
            .unwrap_or(match req.action {
                SeatAuthorizationAction::Authorize => ProjectSeatStatus::Authorized.as_str(),
                SeatAuthorizationAction::Revoke => ProjectSeatStatus::Revoked.as_str(),
            });
        let mention_handle = resp
            .get("seat")
            .and_then(|s| s.get("mentionHandle"))
            .and_then(Value::as_str);
        let resp_bot_id = resp
            .get("seat")
            .and_then(|s| s.get("primaryBotId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(primary_bot_id.as_deref());
        let mut patch = json!({
            "mySeatId": seat_id,
            "mySeatStatus": new_status,
        });
        if let Some(h) = mention_handle
            && let Some(obj) = patch.as_object_mut()
        {
            obj.insert("myMentionHandle".to_owned(), Value::String(h.to_owned()));
        }
        if let Some(bid) = resp_bot_id
            && let Some(obj) = patch.as_object_mut()
        {
            obj.insert("mySeatBotId".to_owned(), Value::String(bid.to_owned()));
        }
        let _ = repo
            .merge_channel_metadata(binding.channel_id, &patch)
            .await;

        if req.action == SeatAuthorizationAction::Authorize
            && let Some(ref bot) = selected_bot
        {
            bot_replaced = prev_bot_id
                .as_deref()
                .is_some_and(|prev| prev != bot.id.to_string().as_str());
            let _ = repo
                .set_project_channel_seat_bot(binding.channel_id, bot.id)
                .await;
            if bot_replaced {
                let _ = repo
                    .cancel_active_project_runs(binding.channel_id, "seat_bot_replaced")
                    .await;
                let _ = crate::enterprise::project_schedules::pause_and_rebind_project_schedules_for_bot(
                    &state,
                    &auth.user_id,
                    &project_id,
                    bot.id,
                )
                .await;
            }
        } else if req.action == SeatAuthorizationAction::Revoke {
            let _ = repo
                .cancel_active_project_runs(binding.channel_id, "seat_revoked")
                .await;
        }
    }

    // A re-authorized seat (same bot) re-registers local schedules that Hub paused or dropped meanwhile.
    // When switching to a different bot, schedules are intentionally paused until owner confirmation.
    if req.action == SeatAuthorizationAction::Authorize
        && !bot_replaced
        && let Err(err) = crate::enterprise::project_schedules::sync_project_schedules(
            &state,
            &auth.user_id,
            user_bearer.as_deref(),
            &project_id,
        )
        .await
    {
        warn!(project_id = %project_id, error = ?err, "Project schedule sync after authorization failed");
    }

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_PROJECT_SEAT_CHANGED.to_owned(),
            entity_id: Some(project_id.clone()),
            payload: json!({
                "projectId": project_id,
                "seatId": seat_id,
                "action": match req.action {
                    SeatAuthorizationAction::Authorize => "authorize",
                    SeatAuthorizationAction::Revoke => "revoke",
                },
                "seat": resp.get("seat").cloned().unwrap_or(Value::Null),
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(resp))
}

/// `GET /api/enterprise/projects/{id}/seats`
pub async fn list_project_seats(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let path = hub_paths::project_seats(&project_id);
    let resp = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, &auth.user_id, user_bearer.as_deref(), &path)
        .await?;
    Ok(Json(resp))
}

// ============================================================================
// Project Space Knowledge Base Proxy Endpoints (`Spec 024.1` Task 2.1)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeListQuery {
    pub query: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

/// `GET /api/enterprise/projects/{id}/knowledge`
/// Proxies Hub `GET /api/v1/projects/{id}/knowledge` with optional `query`, `limit`, `cursor`.
pub async fn list_project_knowledge(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(q): Query<ProjectKnowledgeListQuery>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let mut path = hub_paths::project_knowledge(&project_id);
    let mut params: Vec<String> = Vec::new();
    if let Some(term) = q.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!(
            "query={}",
            percent_encoding::utf8_percent_encode(term, percent_encoding::NON_ALPHANUMERIC)
        ));
    }
    if let Some(limit) = q.limit {
        params.push(format!("limit={}", limit.clamp(1, 100)));
    }
    if let Some(cursor) = q.cursor.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!(
            "cursor={}",
            percent_encoding::utf8_percent_encode(cursor, percent_encoding::NON_ALPHANUMERIC)
        ));
    }
    if !params.is_empty() {
        path.push('?');
        path.push_str(&params.join("&"));
    }
    let resp = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, &auth.user_id, user_bearer.as_deref(), &path)
        .await?;
    Ok(Json(resp))
}

/// `POST /api/enterprise/projects/{id}/knowledge`
/// Streams raw request body + `x-botseat-file-name` header directly to Hub without writing to disk.
pub async fn upload_project_knowledge(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    body: Body,
) -> ApiResult<Response> {
    let _ent_id = require_enterprise_projects(&state)?;
    let file_name_hdr = headers
        .get(HEADER_FILE_NAME)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request(
                "missing_file_name",
                format!("Missing required '{HEADER_FILE_NAME}' header for knowledge upload"),
            )
        })?
        .to_owned();
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let path = hub_paths::project_knowledge(&project_id);

    let (status, resp) = state
        .enterprise
        .hub_client
        .upload_project_knowledge_stream(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            &path,
            &file_name_hdr,
            content_type.as_deref(),
            content_length.as_deref(),
            body,
        )
        .await?;

    let item_id = resp
        .get("item")
        .and_then(|i| i.get("itemId"))
        .or_else(|| resp.get("itemId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED.to_owned(),
            entity_id: Some(project_id.clone()),
            payload: json!({
                "projectId": project_id,
                "itemId": item_id,
                "action": "added",
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((status, Json(resp)).into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeContentQuery {
    pub mode: Option<String>,
}

/// `GET /api/enterprise/projects/{id}/knowledge/{item_id}?mode=binary|text`
/// Streams content from Hub `GET /api/v1/projects/{id}/knowledge/{itemId}/content` preserving
/// `Content-Type`, `Content-Disposition`, `Content-Length`, and range headers.
pub async fn get_project_knowledge_content(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, item_id)): Path<(String, String)>,
    Query(q): Query<ProjectKnowledgeContentQuery>,
) -> ApiResult<Response> {
    let _ent_id = require_enterprise_projects(&state)?;
    let mode_opt = match q.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) if m.eq_ignore_ascii_case("binary") => Some("binary"),
        Some(m) if m.eq_ignore_ascii_case("text") => Some("text"),
        Some(other) => {
            return Err(ApiError::bad_request(
                "invalid_mode",
                format!("Query parameter 'mode' must be 'binary' or 'text', got '{other}'"),
            ));
        }
        None => None,
    };
    let mut path = hub_paths::project_knowledge_content(&project_id, &item_id);
    if let Some(m) = mode_opt {
        path.push_str("?mode=");
        path.push_str(m);
    }
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());

    let hub_resp = state
        .enterprise
        .hub_client
        .stream_project_knowledge_content(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            &path,
            range_hdr,
        )
        .await?;

    let status = StatusCode::from_u16(hub_resp.status().as_u16()).unwrap_or(StatusCode::OK);
    let mut out_headers = HeaderMap::new();
    for hdr_name in [
        header::CONTENT_TYPE,
        header::CONTENT_DISPOSITION,
        header::CONTENT_LENGTH,
        header::ACCEPT_RANGES,
        header::CONTENT_RANGE,
        header::ETAG,
        header::CACHE_CONTROL,
    ] {
        if let Some(val) = hub_resp.headers().get(hdr_name.as_str())
            && let Ok(parsed) = HeaderValue::from_bytes(val.as_bytes())
        {
            out_headers.insert(hdr_name, parsed);
        }
    }
    if let Some(val) = hub_resp.headers().get(HEADER_FILE_NAME)
        && let Ok(parsed) = HeaderValue::from_bytes(val.as_bytes())
    {
        out_headers.insert(
            axum::http::header::HeaderName::from_static(HEADER_FILE_NAME),
            parsed,
        );
    }

    let body = Body::from_stream(hub_resp.bytes_stream());
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = out_headers;
    Ok(resp)
}

/// `DELETE /api/enterprise/projects/{id}/knowledge/{item_id}`
/// Proxies deletion to Hub `DELETE /api/v1/projects/{id}/knowledge/{itemId}`.
pub async fn delete_project_knowledge_item(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, item_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let path = hub_paths::project_knowledge_item(&project_id, &item_id);
    let resp = state
        .enterprise
        .hub_client
        .delete_project_json(&state.config, &auth.user_id, user_bearer.as_deref(), &path)
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED.to_owned(),
            entity_id: Some(project_id.clone()),
            payload: json!({
                "projectId": project_id,
                "itemId": item_id,
                "action": "deleted",
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(resp))
}

/// `POST /api/enterprise/projects/{id}/deliveries/{delivery_id}/knowledge`
/// Saves an accepted delivery into the project knowledge base via Hub.
pub async fn save_delivery_to_project_knowledge(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, delivery_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> ApiResult<Response> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let path = hub_paths::project_delivery_knowledge(&project_id, &delivery_id);
    let resp = state
        .enterprise
        .hub_client
        .post_project_json_with_session(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            false,
            &path,
            &payload,
            None,
        )
        .await?;

    let item_id = resp
        .get("item")
        .and_then(|i| i.get("itemId"))
        .or_else(|| resp.get("itemId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED.to_owned(),
            entity_id: Some(project_id.clone()),
            payload: json!({
                "projectId": project_id,
                "itemId": item_id,
                "action": "added",
            }),
        })
        .await;
    state.wakeup.notify();

    // Hub answers 200 with `created: false` when the delivery was already saved.
    let status = if resp.get("created").and_then(Value::as_bool) == Some(false) {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(resp)).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalProjectKnowledgeDownloadQuery {
    pub bot_id: Uuid,
}

/// `GET /api/internal/enterprise/projects/{id}/knowledge/{item_id}/download?botId=<uuid>`
/// Internal control-token endpoint used by `botseat-worker` to materialize a project knowledge
/// binary into an active sandbox workspace after `ProjectSpaceReadKnowledge`.
pub async fn internal_download_project_knowledge(
    State(state): State<AppState>,
    Path((project_id, item_id)): Path<(String, String)>,
    Query(q): Query<InternalProjectKnowledgeDownloadQuery>,
) -> ApiResult<Response> {
    let _ent_id = require_enterprise_projects(&state)?;
    let bot = Spec005BotRepo::new(state.pool.clone())
        .get_bot(q.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    if bot.space_type != SpaceType::Enterprise || !bot.is_primary {
        return Err(ApiError::forbidden(
            ERR_PRIMARY_BOT_REQUIRED,
            "Only the instance's enterprise primary bot may download project knowledge",
        ));
    }
    let seat = crate::enterprise::project_schedules::resolve_instance_seat_from_hub(
        &state,
        &bot.owner_user_id,
        None,
        Some(&bot.id.to_string()),
        &project_id,
    )
    .await
    .map_err(|err| match err {
        ApiError::Custom {
            status: StatusCode::NOT_FOUND | StatusCode::FORBIDDEN,
            ..
        } => ApiError::forbidden(
            botseat_hub_protocol::errors::ERR_SEAT_NOT_AUTHORIZED,
            "This instance does not have an authorized seat in the target project space",
        ),
        other => other,
    })?;
    if !seat.status.eq_ignore_ascii_case("AUTHORIZED") {
        return Err(ApiError::forbidden(
            botseat_hub_protocol::errors::ERR_SEAT_NOT_AUTHORIZED,
            format!(
                "This instance's seat in the project space is not authorized (status: {})",
                seat.status
            ),
        ));
    }
    let binary_path = format!(
        "{}?mode=binary",
        hub_paths::project_knowledge_content(&project_id, &item_id)
    );
    let (bytes, content_type, content_disp, file_name_hdr) = state
        .enterprise
        .hub_client
        .download_project_knowledge_as_primary_bot(
            &state.config,
            &bot.owner_user_id,
            &bot.id.to_string(),
            &binary_path,
        )
        .await?;
    let sha = botseat_core::ids::sha256_hex(&bytes);
    let mut resp = (StatusCode::OK, bytes).into_response();
    if let Some(ct) = content_type.and_then(|s| HeaderValue::from_str(&s).ok()) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Some(cd) = content_disp.and_then(|s| HeaderValue::from_str(&s).ok()) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Some(fn_hdr) = file_name_hdr.and_then(|s| HeaderValue::from_str(&s).ok()) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static(HEADER_FILE_NAME),
            fn_hdr,
        );
    }
    if let Ok(sha_val) = HeaderValue::from_str(&sha) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("x-botseat-sha256"),
            sha_val,
        );
    }
    Ok(resp)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMessagesQuery {
    #[serde(alias = "after_sequence")]
    pub after_sequence: Option<i64>,
    pub limit: Option<i64>,
}

/// `GET /api/enterprise/projects/{id}/messages`
/// Pulls messages from Hub (Fail-Closed when Hub is unreachable), writes them deduped into the
/// local project channel, and advances the per-channel sequence cursor.
pub async fn get_project_messages(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(q): Query<ProjectMessagesQuery>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let primary_bot = repo
        .find_active_enterprise_primary_bot(Some(&auth.user_id))
        .await?;
    let primary_bot_id = primary_bot.as_ref().map(|(id, _, _, _)| *id);

    let existing_binding = repo
        .get_channel_binding_by_project_id(&ent_id, &project_id)
        .await?;
    let synced_cursor = existing_binding
        .as_ref()
        .map_or(0, |b| b.last_synced_sequence.max(b.after_sequence));

    // Case 1: Explicit `afterSequence` (incremental refresh, look-back refresh, or "load earlier").
    // Forward directly to Hub; only advance the sync cursor when the requested window overlaps
    // or continues from the current contiguous cursor.
    if let Some(raw_after) = q.after_sequence {
        let req_after = raw_after.max(0);
        let resp = fetch_hub_project_messages_raw(
            &state,
            &auth.user_id,
            user_bearer.as_deref(),
            &project_id,
            Some(req_after),
            q.limit,
        )
        .await?;
        let hub_channel_id = resp
            .get("channelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| existing_binding.as_ref().map(|b| b.hub_channel_id.clone()))
            .unwrap_or_else(|| format!("project:{project_id}"));
        let binding = repo
            .ensure_project_channel_binding(
                &ent_id,
                &hub_channel_id,
                &project_id,
                "",
                "member",
                &json!({ "channelKind": "project" }),
                primary_bot_id,
                None,
            )
            .await?;
        let page = persist_hub_project_messages_page(
            &state,
            &repo,
            &project_id,
            &hub_channel_id,
            binding.channel_id,
            primary_bot_id,
            resp,
            None,
        )
        .await?;

        let binding_cursor = binding.last_synced_sequence.max(binding.after_sequence);
        if req_after <= binding_cursor && page.max_sequence > binding_cursor {
            let _ = repo
                .advance_channel_sync_cursor(binding.id, page.max_sequence)
                .await?;
        }
        if let Some(min_s) = page.min_sequence {
            if let Some(existing_tail_start) =
                read_synced_tail_start(&repo, binding.channel_id).await
            {
                if min_s < existing_tail_start && page.max_sequence >= existing_tail_start - 1 {
                    write_synced_tail_start(&repo, binding.channel_id, min_s).await;
                }
            } else if req_after == 0 && binding_cursor == 0 {
                write_synced_tail_start(&repo, binding.channel_id, min_s).await;
            }
        }

        return Ok(Json(json!({
            "projectId": project_id,
            "channelId": hub_channel_id,
            "localChannelId": binding.channel_id,
            "afterSequence": page.after_sequence.unwrap_or(req_after),
            "latestSequence": page.latest_sequence,
            "messages": page.messages,
        })));
    }

    // Case 2: Omitted `afterSequence` on an unsynced binding (cursor == 0).
    // Call Hub WITHOUT `afterSequence` so Hub returns its latest contiguous tail.
    if synced_cursor == 0 {
        let resp = fetch_hub_project_messages_raw(
            &state,
            &auth.user_id,
            user_bearer.as_deref(),
            &project_id,
            None,
            q.limit,
        )
        .await?;
        let hub_channel_id = resp
            .get("channelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| existing_binding.as_ref().map(|b| b.hub_channel_id.clone()))
            .unwrap_or_else(|| format!("project:{project_id}"));
        let binding = repo
            .ensure_project_channel_binding(
                &ent_id,
                &hub_channel_id,
                &project_id,
                "",
                "member",
                &json!({ "channelKind": "project" }),
                primary_bot_id,
                None,
            )
            .await?;
        let page = persist_hub_project_messages_page(
            &state,
            &repo,
            &project_id,
            &hub_channel_id,
            binding.channel_id,
            primary_bot_id,
            resp,
            None,
        )
        .await?;

        if let Some(min_s) = page.min_sequence {
            write_synced_tail_start(&repo, binding.channel_id, min_s).await;
        }
        let binding_cursor = binding.last_synced_sequence.max(binding.after_sequence);
        if page.max_sequence > binding_cursor {
            let _ = repo
                .advance_channel_sync_cursor(binding.id, page.max_sequence)
                .await?;
        }

        return Ok(Json(json!({
            "projectId": project_id,
            "channelId": hub_channel_id,
            "localChannelId": binding.channel_id,
            "afterSequence": page.after_sequence.unwrap_or(0),
            "latestSequence": page.latest_sequence,
            "messages": page.messages,
        })));
    }

    // Case 3: Omitted `afterSequence` on an already-synced binding (re-open or first open after
    // inbound push). Page forward from `synced_cursor` until caught up to Hub's `latestSequence`
    // (falling back to a tail pull on very large offline gaps), then return a contiguous local
    // tail bounded to `[syncedTailStartSequence, cursor]` so no hole can ever appear.
    let binding = existing_binding.expect("synced_cursor > 0 requires existing_binding");
    let mut hub_channel_id = binding.hub_channel_id.clone();
    let mut cursor = synced_cursor;
    let mut latest_sequence = synced_cursor;
    let mut last_after_seq = synced_cursor;
    let mut last_page_messages = Vec::new();
    let mut fell_back_to_tail = false;

    for _ in 0..MAX_BACKFILL_PAGES {
        let prev_cursor = cursor;
        let page = backfill_project_messages(
            &state,
            &repo,
            &auth.user_id,
            user_bearer.as_deref(),
            &project_id,
            &hub_channel_id,
            binding.channel_id,
            Some(cursor),
            q.limit,
            primary_bot_id,
            None,
        )
        .await?;
        if let Some(cid) = page.hub_channel_id {
            hub_channel_id = cid;
        }
        if let Some(after) = page.after_sequence {
            last_after_seq = after;
        }
        if page.latest_sequence > latest_sequence {
            latest_sequence = page.latest_sequence;
        }
        if page.max_sequence > cursor {
            cursor = page.max_sequence;
        }
        last_page_messages = page.messages;
        if last_page_messages.is_empty() || cursor <= prev_cursor {
            break;
        }
        if page.latest_sequence > 0 && cursor >= page.latest_sequence {
            break;
        }
    }

    if latest_sequence > cursor {
        let tail = backfill_project_messages(
            &state,
            &repo,
            &auth.user_id,
            user_bearer.as_deref(),
            &project_id,
            &hub_channel_id,
            binding.channel_id,
            None,
            q.limit,
            primary_bot_id,
            None,
        )
        .await?;
        if let Some(cid) = tail.hub_channel_id {
            hub_channel_id = cid;
        }
        if let Some(min_s) = tail.min_sequence
            && min_s > cursor + 1
        {
            write_synced_tail_start(&repo, binding.channel_id, min_s).await;
        }
        if tail.max_sequence > cursor {
            cursor = tail.max_sequence;
        }
        if tail.latest_sequence > latest_sequence {
            latest_sequence = tail.latest_sequence;
        }
        last_after_seq = tail.after_sequence.unwrap_or(0);
        last_page_messages = tail.messages;
        fell_back_to_tail = true;
    }

    if cursor > synced_cursor {
        let _ = repo.advance_channel_sync_cursor(binding.id, cursor).await?;
    }

    let response_messages = if fell_back_to_tail {
        last_page_messages
    } else {
        let tail_start = read_synced_tail_start(&repo, binding.channel_id).await;
        let local_recent = repo
            .list_recent_project_channel_messages_in_range(
                binding.channel_id,
                tail_start,
                Some(cursor),
                q.limit.unwrap_or(200),
            )
            .await?;
        if local_recent.is_empty() {
            last_page_messages
        } else {
            local_recent
        }
    };

    Ok(Json(json!({
        "projectId": project_id,
        "channelId": hub_channel_id,
        "localChannelId": binding.channel_id,
        "afterSequence": last_after_seq,
        "latestSequence": latest_sequence,
        "messages": response_messages,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPostProjectMessageRequest {
    pub content: String,
    #[serde(default)]
    pub mentions: Option<Vec<MentionTarget>>,
    #[serde(default)]
    pub client_request_id: Option<String>,
}

/// `POST /api/enterprise/projects/{id}/messages`
/// Human participant post from the desktop; forwarded to Hub with the user's enterprise session
/// Bearer token (strictly Fail-Closed if Hub is unreachable or session token is absent).
pub async fn post_project_message(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(req): Json<LocalPostProjectMessageRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_projects(&state)?;
    if req.content.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Project message content must not be empty",
        ));
    }

    let client_request_id = req
        .client_request_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("human-{}", new_uuid_v7()));

    let hub_req = PostProjectMessageRequest {
        client_request_id: client_request_id.clone(),
        content: req.content,
        mentions: req.mentions,
    };
    let body = serde_json::to_value(&hub_req).unwrap_or_else(|_| json!({}));
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let path = hub_paths::project_messages(&project_id);

    let resp = state
        .enterprise
        .hub_client
        .post_project_json_with_session(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            true,
            &path,
            &body,
            Some(&client_request_id),
        )
        .await?;

    // Persist posted message locally deduped by Hub messageId
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let primary_bot = repo
        .find_active_enterprise_primary_bot(Some(&auth.user_id))
        .await?;
    let primary_bot_id = primary_bot.as_ref().map(|(id, _, _, _)| *id);

    let mut local_channel_id = None;
    let mut local_message_id = None;
    if let Some(msg_val) = resp.get("message")
        && let Ok(parsed) = serde_json::from_value::<ProjectMessage>(msg_val.clone())
    {
        let hub_channel_id = parsed
            .channel_id
            .clone()
            .unwrap_or_else(|| format!("project:{project_id}"));
        let binding = repo
            .ensure_project_channel_binding(
                &ent_id,
                &hub_channel_id,
                &project_id,
                "",
                "member",
                &json!({ "channelKind": "project" }),
                primary_bot_id,
                None,
            )
            .await?;
        let meta = build_local_message_metadata(
            &project_id,
            &hub_channel_id,
            &parsed.message_id,
            parsed.sequence,
            msg_val.clone(),
        );
        let (lmid, was_inserted) = repo
            .upsert_project_channel_message(
                binding.channel_id,
                &parsed.message_id,
                Some(&client_request_id),
                "user",
                None,
                &parsed.content,
                &meta,
            )
            .await?;
        if parsed.sequence <= binding.last_synced_sequence + 1
            && parsed.sequence > binding.last_synced_sequence
        {
            let _ = repo
                .advance_channel_sync_cursor(binding.id, parsed.sequence)
                .await?;
        }
        local_channel_id = Some(binding.channel_id);
        local_message_id = Some(lmid);
        if was_inserted {
            let ev_repo = EventLogRepo::new(state.pool.clone());
            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                    entity_id: Some(lmid.to_string()),
                    payload: json!({
                        "channelId": binding.channel_id,
                        "messageId": lmid,
                        "projectId": project_id,
                        "hubMessageId": parsed.message_id,
                        "sequence": parsed.sequence,
                    }),
                })
                .await;
            let _ = ev_repo
                .append(&NewEvent {
                    topic: event_topics::ENTERPRISE_PROJECT_MESSAGE_POSTED.to_owned(),
                    entity_id: Some(project_id.clone()),
                    payload: json!({
                        "projectId": project_id,
                        "localChannelId": binding.channel_id,
                        "localMessageId": lmid,
                        "hubMessageId": parsed.message_id,
                        "sequence": parsed.sequence,
                        "senderKind": "HUMAN",
                    }),
                })
                .await;
            state.wakeup.notify();
        }
    }

    let created = resp.get("created").and_then(Value::as_bool).unwrap_or(true);
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(json!({
            "message": resp.get("message").cloned().unwrap_or(Value::Null),
            "created": created,
            "localChannelId": local_channel_id,
            "localMessageId": local_message_id,
        })),
    )
        .into_response())
}

/// `POST /api/enterprise/projects/{id}/deliveries/{delivery_id}/review`
/// Owner review from the desktop UI forwarded to Hub with the user's enterprise session Bearer.
pub async fn review_project_deliverable_as_owner(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, delivery_id)): Path<(String, String)>,
    Json(req): Json<ReviewProjectDeliverableRequest>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);
    let body = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let path = hub_paths::project_delivery_review(&project_id, &delivery_id);
    let resp = state
        .enterprise
        .hub_client
        .post_project_json_with_session(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            true,
            &path,
            &body,
            None,
        )
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_PROJECT_CARD_UPDATED.to_owned(),
            entity_id: Some(project_id.clone()),
            payload: json!({
                "projectId": project_id,
                "deliveryId": delivery_id,
                "decision": req.decision,
                "delegation": resp.get("delegation").cloned().unwrap_or(Value::Null),
            }),
        })
        .await;
    state.wakeup.notify();
    Ok(Json(resp))
}

// ============================================================================
// Internal Primary-Bot Reply Relay (`POST /api/internal/enterprise/projects/{id}/relay-reply`)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalRelayProjectReplyRequest {
    pub bot_id: Uuid,
    pub channel_id: Uuid,
    #[serde(default)]
    pub local_message_id: Option<Uuid>,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    pub content: String,
    #[serde(default)]
    pub client_request_id: Option<String>,
}

/// `POST /api/internal/enterprise/projects/{id}/relay-reply` (protected by `BOTSEAT_CONTROL_TOKEN`)
/// Relays the instance primary bot's project-channel reply to Hub `POST /api/v1/projects/{id}/messages`
/// as `PRIMARY_BOT` with canonical headers (`x-hub-internal-token`, `x-botseat-enterprise-id`,
/// `x-botseat-member-id`, `x-botseat-instance-id`, `x-botseat-bot-id`).
pub async fn internal_relay_project_reply(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(req): Json<InternalRelayProjectReplyRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_projects(&state)?;
    let trimmed = req.content.trim();
    if trimmed.is_empty() || trimmed == "(pass)" {
        return Ok(Json(json!({ "relayed": false, "reason": "empty_or_pass" })));
    }

    let bot = Spec005BotRepo::new(state.pool.clone())
        .get_bot(req.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    ensure_bot_authorized_for_project_seat(&state, &bot, &project_id).await?;

    let client_request_id = req
        .client_request_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| match (req.run_id, req.local_message_id) {
            (Some(r), Some(mid)) => Some(format!("run:{r}:{mid}")),
            (Some(r), None) => Some(format!("run:{r}")),
            _ => None,
        })
        .unwrap_or_else(|| format!("bot-reply-{}", new_uuid_v7()));

    let repo = Spec011CollabRepo::new(state.pool.clone());
    // Stamp the local reply row with the pending relay `clientRequestId` BEFORE calling Hub so
    // any concurrent inbound `project.message_posted` push carrying `clientRequestId` reconciles
    // into this exact local row instead of inserting a duplicate (`Hub Spec 014` design §6.5).
    if let Some(lmid) = req.local_message_id {
        repo.stamp_project_reply_pending_relay(req.channel_id, lmid, &client_request_id)
            .await?;
    }

    let hub_req = PostProjectMessageRequest {
        client_request_id: client_request_id.clone(),
        content: trimmed.to_owned(),
        // Omit explicit mentions so Hub resolves `@handle` tokens from the primary bot's text
        mentions: None,
    };
    let body = serde_json::to_value(&hub_req).unwrap_or_else(|_| json!({}));
    let path = hub_paths::project_messages(&project_id);

    let hub_res = state
        .enterprise
        .hub_client
        .post_project_json_as_primary_bot(
            &state.config,
            &bot.owner_user_id,
            &bot.id.to_string(),
            &path,
            &body,
            Some(&client_request_id),
        )
        .await;

    let resp = match hub_res {
        Ok(val) => val,
        Err(err) => {
            if let Some(lmid) = req.local_message_id {
                let (err_code, err_msg) = api_error_code_and_message(&err);
                let err_meta = json!({
                    "relayStatus": "failed",
                    "relayError": {
                        "code": err_code,
                        "message": err_msg,
                    }
                });
                let _ = sqlx::query(
                    r#"
                    UPDATE channel_messages
                    SET metadata = COALESCE(metadata, '{}'::jsonb) || $2::jsonb,
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(lmid)
                .bind(&err_meta)
                .execute(&state.pool)
                .await;
                let _ = EventLogRepo::new(state.pool.clone())
                    .append(&NewEvent {
                        topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                        entity_id: Some(lmid.to_string()),
                        payload: json!({
                            "channelId": req.channel_id,
                            "messageId": lmid,
                            "projectId": project_id,
                            "relayError": err_meta["relayError"],
                        }),
                    })
                    .await;
                state.wakeup.notify();
            }
            return Err(err);
        }
    };

    if let Some(msg_val) = resp.get("message")
        && let Ok(parsed) = serde_json::from_value::<ProjectMessage>(msg_val.clone())
    {
        let hub_channel_id = parsed
            .channel_id
            .clone()
            .unwrap_or_else(|| format!("project:{project_id}"));
        let meta = build_local_message_metadata(
            &project_id,
            &hub_channel_id,
            &parsed.message_id,
            parsed.sequence,
            msg_val.clone(),
        );
        if let Some(lmid) = req.local_message_id {
            let canonical_msg_id = repo
                .finalize_relayed_project_reply(
                    req.channel_id,
                    lmid,
                    &parsed.message_id,
                    Some(bot.id),
                    &parsed.content,
                    &meta,
                )
                .await?;
            let _ = EventLogRepo::new(state.pool.clone())
                .append(&NewEvent {
                    topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                    entity_id: Some(canonical_msg_id.to_string()),
                    payload: json!({
                        "channelId": req.channel_id,
                        "messageId": canonical_msg_id,
                        "projectId": project_id,
                        "hubMessageId": parsed.message_id,
                        "sequence": parsed.sequence,
                        "relayStatus": "relayed",
                    }),
                })
                .await;
        } else {
            let _ = repo
                .upsert_project_channel_message(
                    req.channel_id,
                    &parsed.message_id,
                    Some(&client_request_id),
                    "agent",
                    Some(bot.id),
                    &parsed.content,
                    &meta,
                )
                .await?;
        }

        if let Some(binding) = repo
            .get_channel_binding_by_project_id(&ent_id, &project_id)
            .await?
            && parsed.sequence <= binding.last_synced_sequence + 1
            && parsed.sequence > binding.last_synced_sequence
        {
            let _ = repo
                .advance_channel_sync_cursor(binding.id, parsed.sequence)
                .await;
        }
        state.wakeup.notify();
    }

    Ok(Json(json!({
        "relayed": true,
        "message": resp.get("message").cloned().unwrap_or(Value::Null),
        "created": resp.get("created").and_then(Value::as_bool).unwrap_or(true),
    })))
}

// ============================================================================
// Primary-Bot Change Reporting (`PUT /api/v1/internal/instances/{instanceId}/primary-bot`)
// ============================================================================

/// Report a primary-bot designation or update to BotSeat Hub (`Hub Spec 014` §2.3.5 / Req 2.3).
/// On transient Hub failure, enqueues a durable outbound retry in `enterprise_collab_events`.
pub async fn report_primary_bot_to_hub(state: &AppState, bot: &Bot) {
    if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise || !bot.is_primary {
        return;
    }
    crate::enterprise::project_schedules::rebind_all_project_routines(state).await;
    let Some(instance_id) = state
        .config
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };

    let req = ReportPrimaryBotRequest {
        primary_bot_id: bot.id.to_string(),
        ownership_epoch: bot.ownership_epoch,
        bot_display_name: Some(bot.name.clone()),
    };

    if let Err(err) = state
        .enterprise
        .hub_client
        .put_report_primary_bot(&state.config, instance_id, &req)
        .await
    {
        warn!(
            bot_id = %bot.id,
            instance_id = %instance_id,
            error = ?err,
            "Failed reporting primary bot change to Hub; queueing durable outbox retry"
        );
        let ent_id = state
            .config
            .space_env
            .enterprise_id
            .clone()
            .unwrap_or_else(|| "enterprise".to_owned());
        let now = Utc::now();
        let (_, err_msg) = api_error_code_and_message(&err);
        let _ = Spec011CollabRepo::new(state.pool.clone())
            .record_collab_event_idempotent(&EnterpriseCollabEvent {
                id: new_uuid_v7(),
                direction: CollabDirection::Outbound,
                enterprise_id: ent_id,
                dedupe_key: format!(
                    "primary-bot:{}:{}:e{}:{}",
                    instance_id, bot.id, bot.ownership_epoch, bot.name
                ),
                event_type: "project.primary_bot_report".to_owned(),
                hub_delegation_id: None,
                hub_channel_id: None,
                payload: json!({
                    "instanceId": instance_id,
                    "primaryBotId": bot.id.to_string(),
                    "ownershipEpoch": bot.ownership_epoch,
                    "botDisplayName": bot.name,
                }),
                status: "pending".to_owned(),
                attempts: 0,
                available_at: now,
                processed_at: None,
                last_error: Some(err_msg),
                created_at: now,
            })
            .await;
    }
}
