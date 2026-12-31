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
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{CollabDirection, JobQueueName, SpaceType};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, EnqueueJob, EnterpriseCollabEvent, NewEvent};
use botseat_db::{EventLogRepo, JobQueueRepo, Spec005BotRepo, Spec011CollabRepo};
use botseat_hub_protocol::collab::{InboundCollabEventType, InboundHubCollabEvent};
use botseat_hub_protocol::errors::ERR_PRIMARY_BOT_REQUIRED;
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

fn api_error_code_and_message(err: &ApiError) -> (String, String) {
    match err {
        ApiError::Core(c) => (c.code().to_owned(), c.message().to_owned()),
        ApiError::Custom { code, message, .. } => (code.clone(), message.clone()),
        ApiError::RangeNotSatisfiable { .. } => (
            "range_not_satisfiable".to_owned(),
            "Requested byte range is not satisfiable".to_owned(),
        ),
    }
}

fn require_enterprise_projects(state: &AppState) -> ApiResult<String> {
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

/// Resolve and cache this instance's seat metadata (`mySeatId`, `mySeatStatus`, `myMentionHandle`)
/// on the local project channel by querying Hub `GET /api/v1/projects/{id}/seats` if not cached yet.
async fn resolve_my_seat_for_project(
    state: &AppState,
    repo: &Spec011CollabRepo,
    channel_id: Uuid,
    project_id: &str,
    member_id: &str,
) -> (Option<String>, Option<String>, Option<String>) {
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
    if cached_seat_id.is_some() {
        return (cached_seat_id, cached_status, cached_handle);
    }

    let Some(my_inst) = state
        .config
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (None, None, None);
    };

    let path = hub_paths::project_seats(project_id);
    let Ok(resp) = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, member_id, None, &path)
        .await
    else {
        return (None, None, None);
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
            if !patch.is_empty() {
                let _ = repo
                    .merge_channel_metadata(channel_id, &Value::Object(patch))
                    .await;
            }
            return (sid, status_opt, handle);
        }
    }

    (None, None, None)
}

/// Pull missing messages from Hub `GET /api/v1/projects/{id}/messages?afterSequence={after_seq}`
/// and persist them deduplicated into the local project channel.
///
/// Returns `Ok(highest_sequence_seen)` when Hub responded cleanly, or `Err(ApiError)` on Hub failure.
#[allow(clippy::too_many_arguments)]
async fn backfill_project_messages(
    state: &AppState,
    repo: &Spec011CollabRepo,
    member_id: &str,
    user_bearer: Option<&str>,
    project_id: &str,
    hub_channel_id: &str,
    local_channel_id: Uuid,
    after_sequence: i64,
    limit: Option<i64>,
    primary_bot_id: Option<Uuid>,
) -> ApiResult<(i64, Vec<Value>)> {
    let mut path = format!(
        "{}?afterSequence={}",
        hub_paths::project_messages(project_id),
        after_sequence.max(0)
    );
    if let Some(lim) = limit {
        path.push_str(&format!("&limit={}", lim.clamp(1, 500)));
    }

    let resp = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, member_id, user_bearer, &path)
        .await?;

    let messages = resp
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let my_inst = state.config.instance_id.as_deref();
    let mut max_seq = after_sequence;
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
        let meta =
            build_local_message_metadata(project_id, hub_channel_id, hub_msg_id, seq, msg.clone());
        let _ = repo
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
        if seq > max_seq {
            max_seq = seq;
        }
    }

    Ok((max_seq, messages))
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

            // Gap detection & backfill via `GET /api/v1/projects/{id}/messages?afterSequence=`
            let has_gap = (binding.last_synced_sequence > 0
                && sequence > binding.last_synced_sequence + 1)
                || (binding.last_synced_sequence == 0 && sequence > 1);
            let mut gap_resolved = !has_gap;
            let mut highest_contiguous = binding.last_synced_sequence;
            if has_gap {
                match backfill_project_messages(
                    state,
                    &repo,
                    primary_owner_id,
                    None,
                    &project_id,
                    &hub_channel_id,
                    binding.channel_id,
                    binding.last_synced_sequence,
                    None,
                    primary_bot_id,
                )
                .await
                {
                    Ok((pulled_max, _)) => {
                        if pulled_max > highest_contiguous {
                            highest_contiguous = pulled_max;
                        }
                        if highest_contiguous >= sequence - 1 {
                            gap_resolved = true;
                        }
                    }
                    Err(err) => {
                        warn!(
                            project_id = %project_id,
                            after_sequence = binding.last_synced_sequence,
                            incoming_sequence = sequence,
                            error = ?err,
                            "Project message gap backfill failed; preserving cursor for retry"
                        );
                    }
                }
            }

            let my_inst = state.config.instance_id.as_deref();
            let (local_sk, local_bot) = local_sender_for_project_message(
                sender_kind,
                sender_instance_id,
                sender_bot_id,
                my_inst,
                primary_bot_id,
            );
            let msg_meta = build_local_message_metadata(
                &project_id,
                &hub_channel_id,
                hub_message_id,
                sequence,
                item.payload.clone(),
            );
            let (local_msg_id, was_inserted) = repo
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

            if gap_resolved && sequence > highest_contiguous {
                highest_contiguous = sequence;
            }
            if highest_contiguous > binding.last_synced_sequence {
                let _ = repo
                    .advance_channel_sync_cursor(binding.id, highest_contiguous)
                    .await?;
            }

            // Resolve this instance's seat & check mention-only trigger rule
            let (my_seat_id, my_seat_status, _) = resolve_my_seat_for_project(
                state,
                &repo,
                binding.channel_id,
                &project_id,
                primary_owner_id,
            )
            .await;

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
                    || primary_bot_id
                        .is_some_and(|pbot| sender_bot_id == Some(pbot.to_string().as_str())));

            let mut triggered_primary_bot = false;
            if was_inserted
                && mentions_my_seat
                && !is_self_seat
                && !is_self_bot
                && !project_archived
                && !seat_blocked
                && let Some(pbot_id) = primary_bot_id
            {
                let mut wake_payload = json!({
                    "kind": "enterprise_project_turn",
                    "botId": pbot_id,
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
            }

            let meta_patch_val = (!meta_patch.is_empty()).then_some(Value::Object(meta_patch));
            let binding = repo
                .ensure_project_channel_binding(
                    enterprise_id,
                    &hub_channel_id,
                    &project_id,
                    "",
                    "member",
                    &json!({ "channelKind": "project" }),
                    primary_bot_id,
                    meta_patch_val.as_ref(),
                )
                .await?;

            if is_my_instance
                && matches!(
                    status.trim().to_ascii_uppercase().as_str(),
                    "REVOKED" | "REMOVED"
                )
            {
                let _ = repo
                    .cancel_active_project_runs(binding.channel_id, "seat_revoked")
                    .await?;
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
    #[serde(default)]
    pub primary_bot_id: Option<String>,
    #[serde(default)]
    pub ownership_epoch: Option<i32>,
    #[serde(default)]
    pub bot_display_name: Option<String>,
}

/// `POST /api/enterprise/projects/{id}/seats/{seat_id}/authorization`
/// Auto-fills this instance's primary bot id / ownership epoch / display name on `authorize`.
pub async fn authorize_project_seat(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, seat_id)): Path<(String, String)>,
    Json(req): Json<LocalSeatAuthorizationRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_projects(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());

    let (primary_bot_id, ownership_epoch, bot_display_name) = match req.action {
        SeatAuthorizationAction::Authorize => {
            let local_primary = repo
                .find_active_enterprise_primary_bot(Some(&auth.user_id))
                .await?;
            let pbot_id = req
                .primary_bot_id
                .filter(|s| !s.trim().is_empty())
                .or_else(|| local_primary.as_ref().map(|(id, _, _, _)| id.to_string()))
                .ok_or_else(|| {
                    ApiError::conflict(
                        ERR_PRIMARY_BOT_REQUIRED,
                        "No active enterprise primary bot is available on this instance to authorize this seat",
                    )
                })?;
            let epoch = req
                .ownership_epoch
                .or_else(|| local_primary.as_ref().map(|(_, _, _, ep)| *ep))
                .unwrap_or(1);
            let display_name = req
                .bot_display_name
                .filter(|s| !s.trim().is_empty())
                .or_else(|| local_primary.as_ref().map(|(_, _, name, _)| name.clone()));
            (Some(pbot_id), Some(epoch), display_name)
        }
        SeatAuthorizationAction::Revoke => (None, None, None),
    };

    let hub_req = SeatAuthorizationRequest {
        action: req.action,
        primary_bot_id,
        ownership_epoch,
        bot_display_name,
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

    if let Some(binding) = repo
        .get_channel_binding_by_project_id(&ent_id, &project_id)
        .await?
    {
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
        let mut patch = json!({
            "mySeatId": seat_id,
            "mySeatStatus": new_status,
        });
        if let Some(h) = mention_handle
            && let Some(obj) = patch.as_object_mut()
        {
            obj.insert("myMentionHandle".to_owned(), Value::String(h.to_owned()));
        }
        let _ = repo
            .merge_channel_metadata(binding.channel_id, &patch)
            .await;
        if req.action == SeatAuthorizationAction::Revoke {
            let _ = repo
                .cancel_active_project_runs(binding.channel_id, "seat_revoked")
                .await;
        }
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

    // When the caller omitted `afterSequence` and the local binding has never synced (cursor 0),
    // call Hub WITHOUT `afterSequence` so Hub returns the latest `history_backfill_limit` messages.
    let hub_after_seq = match q.after_sequence {
        Some(seq) => Some(seq.max(0)),
        None if synced_cursor > 0 => Some(synced_cursor),
        None => None,
    };

    let mut path = hub_paths::project_messages(&project_id);
    let mut query_parts: Vec<String> = Vec::new();
    if let Some(after) = hub_after_seq {
        query_parts.push(format!("afterSequence={after}"));
    }
    if let Some(lim) = q.limit {
        query_parts.push(format!("limit={}", lim.clamp(1, 500)));
    }
    if !query_parts.is_empty() {
        path.push('?');
        path.push_str(&query_parts.join("&"));
    }

    let resp = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, &auth.user_id, user_bearer.as_deref(), &path)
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

    let messages = resp
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let my_inst = state.config.instance_id.as_deref();
    let mut max_seq = binding.last_synced_sequence;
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
            &project_id,
            &hub_channel_id,
            hub_msg_id,
            seq,
            msg.clone(),
        );
        let _ = repo
            .upsert_project_channel_message(
                binding.channel_id,
                hub_msg_id,
                client_req_id,
                local_sk,
                local_bot,
                content,
                &meta,
            )
            .await?;
        if seq > max_seq {
            max_seq = seq;
        }
    }

    if max_seq > binding.last_synced_sequence {
        let _ = repo
            .advance_channel_sync_cursor(binding.id, max_seq)
            .await?;
    }

    // When the caller omitted `afterSequence` on an already-synced binding (e.g. re-opening
    // ProjectChatView after SSE pushed messages), return the recent synced history from local DB
    // after pulling any tail updates from Hub above.
    let response_messages = if q.after_sequence.is_none() && synced_cursor > 0 {
        let local_recent = repo
            .list_recent_project_channel_messages(binding.channel_id, q.limit.unwrap_or(200))
            .await?;
        if local_recent.is_empty() {
            messages
        } else {
            local_recent
        }
    } else {
        messages
    };

    Ok(Json(json!({
        "projectId": project_id,
        "channelId": hub_channel_id,
        "localChannelId": binding.channel_id,
        "afterSequence": resp.get("afterSequence").cloned().unwrap_or_else(|| json!(hub_after_seq.unwrap_or(0))),
        "latestSequence": resp.get("latestSequence").cloned().unwrap_or_else(|| json!(max_seq)),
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
    if bot.space_type != SpaceType::Enterprise || !bot.is_primary {
        return Err(ApiError::forbidden(
            ERR_PRIMARY_BOT_REQUIRED,
            "Only the instance's enterprise primary bot may post to project spaces",
        ));
    }

    let client_request_id = req
        .client_request_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| req.run_id.map(|r| format!("run:{r}")))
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
