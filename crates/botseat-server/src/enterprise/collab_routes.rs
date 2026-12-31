//! Cross-employee collaboration HTTP routes (`FP-079`):
//! - Employee endpoints: `/api/enterprise/collab/*` (personal space strictly returns `403 enterprise_collab_disabled`)
//! - Internal Hub callbacks: `/api/internal/enterprise/collab/{events,revocations}`
//! - Strict `OutboundCollabSanitizer`, `OriginChain` validation, optimistic locking (`acceptance_lock_version`),
//!   idempotent `(direction, enterprise_id, dedupe_key)` event ingestion, and minimal handover manifests.

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::enterprise::{
    DelegationScope, ForwardDelegationInput, OriginChain, OutboundCollabSanitizer,
    validate_delegation_transition, validate_forward_delegation_origin_chain,
};
use botseat_core::enums::{CollabDirection, EnterpriseAssetKind};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    EnterpriseAsset, EnterpriseCollabEvent, EnterpriseDelegation, EnterpriseDelegationRule,
    NewEvent,
};
use botseat_db::{EventLogRepo, HubDelegationSyncOutcome, Spec011AssetsRepo, Spec011CollabRepo};
pub use botseat_hub_protocol::collab::{
    InboundCollabEventType, InboundCollabEventsBatch, InboundHubCollabEvent,
    InboundRevocationRequest,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub(super) fn require_enterprise_collab(state: &AppState) -> ApiResult<String> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_collab_disabled",
            "Enterprise collaboration is disabled in personal spaces",
        ));
    }
    Ok(state
        .config
        .space_env
        .enterprise_id
        .clone()
        .unwrap_or_else(|| "enterprise".to_owned()))
}

/// Sanitize a single directory member entry from Hub (`FP-079` Req 4.2):
/// - Force `controllableBot = false`
/// - Strip any remote bot IDs or direct bot links
/// - Force `delegatable = false` for `guest` members
pub(super) fn sanitize_directory_entry(raw: &Value) -> Value {
    let mut obj = raw.as_object().cloned().unwrap_or_default();
    for forbidden in [
        "botId",
        "bot_id",
        "remoteBotId",
        "botUrl",
        "botLink",
        "directBotUrl",
        "instanceUrl",
        "bots",
    ] {
        obj.remove(forbidden);
    }
    obj.insert("controllableBot".to_owned(), Value::Bool(false));

    let member_type = obj
        .get("memberType")
        .or_else(|| obj.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("member")
        .to_ascii_lowercase();
    if member_type == "guest" {
        obj.insert("delegatable".to_owned(), Value::Bool(false));
    } else if !obj.contains_key("delegatable") {
        obj.insert("delegatable".to_owned(), Value::Bool(true));
    }
    Value::Object(obj)
}

#[derive(Debug, Deserialize)]
pub struct DirectoryQuery {
    pub q: Option<String>,
    #[serde(default, rename = "forDelegation")]
    pub for_delegation: bool,
}

/// `GET /api/enterprise/collab/directory`
pub async fn get_directory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<DirectoryQuery>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_collab(&state)?;
    if q.for_delegation {
        let members = super::delegation_chat::directory(
            &state,
            &auth.user_id,
            super::delegation_chat::DirectoryLookup::Picker,
        )
        .await?;
        return Ok(Json(json!({"members":members})));
    }
    let path = match q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(term) => format!(
            "/api/v1/collab/directory?q={}",
            percent_encoding::utf8_percent_encode(term, percent_encoding::NON_ALPHANUMERIC)
        ),
        None => "/api/v1/collab/directory".to_owned(),
    };
    let raw = state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, &auth.user_id, &path)
        .await?;

    let items_raw = raw
        .get("members")
        .or_else(|| raw.get("items"))
        .or_else(|| raw.get("entries"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cleaned: Vec<Value> = items_raw.iter().map(sanitize_directory_entry).collect();
    Ok(Json(json!({ "members": cleaned })))
}

/// `GET /api/enterprise/collab/channels`
pub async fn list_enterprise_channels(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let raw = state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, &auth.user_id, "/api/v1/collab/channels")
        .await?;

    let repo = Spec011CollabRepo::new(state.pool.clone());
    let channels_arr = raw
        .get("channels")
        .or_else(|| raw.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut bindings: Vec<Value> = Vec::with_capacity(channels_arr.len());
    for ch in channels_arr {
        let hub_channel_id = ch
            .get("id")
            .or_else(|| ch.get("hubChannelId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if hub_channel_id.is_empty() {
            continue;
        }
        let name = ch
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Enterprise Channel");
        let project_id = ch.get("projectId").and_then(Value::as_str);
        let member_role = ch
            .get("memberRole")
            .and_then(Value::as_str)
            .unwrap_or("member");
        let perms = ch.get("permissions").cloned().unwrap_or_else(|| json!({}));
        let visible_from = ch
            .get("historyVisibleFromSeq")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let binding = repo
            .upsert_channel_binding(
                &ent_id,
                hub_channel_id,
                name,
                project_id,
                member_role,
                &perms,
                visible_from,
            )
            .await?;
        // The local binding row carries no display name; add Hub's `name` for the desktop UI (Spec 011.1).
        let mut item = serde_json::to_value(&binding).unwrap_or_else(|_| json!({}));
        if let Some(obj) = item.as_object_mut() {
            obj.insert("name".to_owned(), Value::String(name.to_owned()));
        }
        bindings.push(item);
    }

    Ok(Json(json!({ "channels": bindings })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChannelQuery {
    pub after_sequence: Option<i64>,
}

/// `POST /api/enterprise/collab/channels/{id}/sync` (and `GET .../messages`)
pub async fn sync_enterprise_channel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(hub_channel_id): Path<String>,
    Query(q): Query<SyncChannelQuery>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let binding = match repo
        .get_channel_binding_by_hub_id(&ent_id, &hub_channel_id)
        .await?
    {
        Some(b) => b,
        None => {
            repo.upsert_channel_binding(
                &ent_id,
                &hub_channel_id,
                &hub_channel_id,
                None,
                "member",
                &json!({}),
                0,
            )
            .await?
        }
    };

    let after_seq = q.after_sequence.unwrap_or(binding.after_sequence);
    let path =
        format!("/api/v1/collab/channels/{hub_channel_id}/messages?afterSequence={after_seq}");
    let raw = state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, &auth.user_id, &path)
        .await?;

    let messages = raw
        .get("messages")
        .or_else(|| raw.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut max_seq = after_seq;
    for msg in &messages {
        if let Some(seq) = msg.get("sequence").and_then(Value::as_i64)
            && seq > max_seq
        {
            max_seq = seq;
        }
    }

    let updated = repo
        .advance_channel_sync_cursor(binding.id, max_seq)
        .await?;
    let event_repo = EventLogRepo::new(state.pool.clone());
    let _ = event_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_CHANNEL_SYNCED.to_owned(),
            entity_id: Some(hub_channel_id.clone()),
            payload: json!({
                "enterpriseId": ent_id,
                "hubChannelId": hub_channel_id,
                "afterSequence": updated.after_sequence,
                "messageCount": messages.len(),
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({
        "binding": updated,
        "messages": messages,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendEnterpriseChannelMessageRequest {
    pub content: String,
    #[serde(default)]
    pub client_request_id: Option<String>,
}

/// `POST /api/enterprise/collab/channels/{id}/messages`
/// Sends message via Hub `/api/v1/collab/channels/:id/messages`.
/// Strictly NEVER creates a local `channel_rounds` row or wakes colleagues' bots!
pub async fn send_enterprise_channel_message(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(hub_channel_id): Path<String>,
    Json(req): Json<SendEnterpriseChannelMessageRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    if req.content.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Message content must not be empty",
        ));
    }
    // Enforce outbound privacy guard on enterprise channel messages as well
    OutboundCollabSanitizer::scan_text("content", &req.content)?;

    let body = json!({
        "enterpriseId": ent_id,
        "senderUserId": auth.user_id,
        "content": req.content,
    });
    let resp = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/collab/channels/{hub_channel_id}/messages"),
            &body,
            req.client_request_id.as_deref(),
        )
        .await?;

    if let Some(seq) = resp.get("sequence").and_then(Value::as_i64) {
        let repo = Spec011CollabRepo::new(state.pool.clone());
        if let Some(binding) = repo
            .get_channel_binding_by_hub_id(&ent_id, &hub_channel_id)
            .await?
        {
            let _ = repo.advance_channel_sync_cursor(binding.id, seq).await;
        }
    }

    Ok(Json(resp))
}

// ============================================================================
// Cross-Employee Outcome Delegations (`FP-079`)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct ListDelegationsQuery {
    pub direction: Option<String>,
}

/// `GET /api/enterprise/collab/delegations`
pub async fn list_delegations(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ListDelegationsQuery>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let dir = match q.direction.as_deref() {
        Some("inbound") => Some(CollabDirection::Inbound),
        Some("outbound") => Some(CollabDirection::Outbound),
        _ => None,
    };
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let mut items = repo.list_delegations(&ent_id, dir).await?;
    items.retain(|d| {
        d.payload["raw"]["projectGrant"].is_null()
            && (d.sender_user_id == auth.user_id
                || d.recipient_user_id == auth.user_id
                || d.origin_initiator_user_id == auth.user_id)
    });
    Ok(Json(json!({ "delegations": items })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateDelegationRequest {
    pub recipient_user_id: String,
    #[serde(default)]
    pub recipient_member_type: Option<String>,
    pub title: String,
    pub instructions: String,
    #[serde(default)]
    pub outcome_id: Option<Uuid>,
    #[serde(default)]
    pub work_item_id: Option<Uuid>,
    #[serde(default)]
    pub contract_revision_id: Option<Uuid>,
    #[serde(default)]
    pub origin_outcome_ref: Option<String>,
    #[serde(default)]
    pub scope_ceiling: DelegationScope,
    #[serde(default)]
    pub risk_level: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// `POST /api/enterprise/collab/delegations`
pub async fn create_delegation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateDelegationRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_collab(&state)?;
    if req.recipient_user_id.trim().is_empty() || req.recipient_user_id == auth.user_id {
        return Err(ApiError::bad_request(
            "invalid_request",
            "recipientUserId must be a valid colleague different from sender",
        ));
    }
    if req
        .recipient_member_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("guest"))
    {
        return Err(ApiError::forbidden(
            "guest_action_forbidden",
            "Cannot delegate Outcome work items to guest members",
        ));
    }
    OutboundCollabSanitizer::scan_text("title", &req.title)?;
    OutboundCollabSanitizer::scan_text("instructions", &req.instructions)?;

    let idem_key = req
        .idempotency_key
        .unwrap_or_else(|| format!("del-{}", new_uuid_v7()));
    let origin_outcome_ref = req
        .origin_outcome_ref
        .clone()
        .or_else(|| req.outcome_id.map(|id| format!("outcome:{id}")))
        .unwrap_or_else(|| format!("outcome:{}", new_uuid_v7()));

    let origin_chain = OriginChain {
        origin_initiator_user_id: auth.user_id.clone(),
        origin_outcome_ref: origin_outcome_ref.clone(),
        // Only new human delegations start without a hop limit. Forwarding
        // continues to use the original ceiling stored with the parent.
        origin_scope_ceiling: DelegationScope {
            max_forward_depth: DelegationScope::UNLIMITED_FORWARD_DEPTH,
            ..req.scope_ceiling
        },
        hop_count: 0,
        visited_user_ids: vec![auth.user_id.clone(), req.recipient_user_id.clone()],
    };

    let hub_payload = json!({
        "enterpriseId": ent_id,
        "idempotencyKey": idem_key,
        "senderUserId": auth.user_id,
        "recipientUserId": req.recipient_user_id,
        "title": req.title,
        "instructions": req.instructions,
        "riskLevel": req.risk_level.clone().unwrap_or_else(|| "medium".to_owned()),
        "originChain": origin_chain,
    });

    let hub_resp = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/collab/delegations",
            &hub_payload,
            Some(&idem_key),
        )
        .await?;

    let hub_delegation_id = hub_resp
        .get("delegationId")
        .or_else(|| hub_resp.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "hub_invalid_response",
                "Enterprise Hub create delegation response missing delegationId",
                true,
            )
        })?;
    let status = hub_resp
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("pending_acceptance")
        .to_owned();

    let now = Utc::now();
    let rec = EnterpriseDelegation {
        id: new_uuid_v7(),
        hub_delegation_id: hub_delegation_id.clone(),
        direction: CollabDirection::Outbound,
        idempotency_key: idem_key,
        enterprise_id: ent_id.clone(),
        outcome_id: req.outcome_id,
        work_item_id: req.work_item_id,
        contract_revision_id: req.contract_revision_id,
        origin_initiator_user_id: auth.user_id.clone(),
        origin_outcome_ref: Some(origin_outcome_ref),
        origin_scope_ceiling: serde_json::to_value(&origin_chain).unwrap_or_else(|_| json!({})),
        parent_delegation_id: None,
        sender_user_id: auth.user_id,
        recipient_user_id: req.recipient_user_id,
        status,
        acceptance_lock_version: 1,
        payload: json!({
            "title": req.title,
            "instructions": req.instructions,
            "riskLevel": req.risk_level.unwrap_or_else(|| "medium".to_owned()),
        }),
        created_at: now,
        updated_at: now,
    };

    let repo = Spec011CollabRepo::new(state.pool.clone());
    let saved = repo.upsert_delegation(&rec).await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_DELEGATION_CREATED.to_owned(),
            entity_id: Some(saved.hub_delegation_id.clone()),
            payload: json!({ "delegationId": saved.id, "hubDelegationId": saved.hub_delegation_id }),
        })
        .await;
    state.wakeup.notify();

    Ok((StatusCode::CREATED, Json(json!({ "delegation": saved }))).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationDecisionRequest {
    pub decision: String, // "accept" | "narrow_accept" | "reject" | "cancel"
    #[serde(default)]
    pub narrowed_scope: Option<DelegationScope>,
    #[serde(default)]
    pub executor_bot_id: Option<Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/enterprise/collab/delegations/{id}/decision`
pub async fn decide_delegation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id_or_hub): Path<String>,
    Json(req): Json<DelegationDecisionRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let existing = repo
        .get_delegation_by_id_or_hub(&ent_id, &id_or_hub)
        .await?
        .ok_or_else(|| ApiError::not_found("delegation_not_found", "Delegation not found"))?;

    let next_status = match req.decision.as_str() {
        "accept" | "narrow_accept" => {
            if existing.recipient_user_id != auth.user_id {
                return Err(ApiError::forbidden(
                    "delegation_acceptance_forbidden",
                    "Only the recipient may accept this delegation",
                ));
            }
            "accepted"
        }
        "reject" => {
            if existing.recipient_user_id != auth.user_id {
                return Err(ApiError::forbidden(
                    "delegation_acceptance_forbidden",
                    "Only the recipient may reject this delegation",
                ));
            }
            "rejected"
        }
        "cancel" => {
            if existing.sender_user_id != auth.user_id {
                return Err(ApiError::forbidden(
                    "delegation_acceptance_forbidden",
                    "Only the sender may cancel this delegation",
                ));
            }
            "cancelled"
        }
        _ => {
            return Err(ApiError::bad_request(
                "invalid_request",
                "decision must be 'accept', 'narrow_accept', 'reject', or 'cancel'",
            ));
        }
    };

    if next_status == "accepted"
        && let Some(id) = req.executor_bot_id
    {
        let bot = crate::spec005::bots::load_owned_bot(&state, &auth, id).await?;
        if !bot.is_active()
            || bot.space_type != botseat_core::enums::SpaceType::Enterprise
            || bot.owner_user_id != auth.user_id
        {
            return Err(ApiError::forbidden(
                "invalid_delegation_executor",
                "Choose an active enterprise bot you own",
            ));
        }
    }
    // Validate local state transition BEFORE calling Hub so invalid/late actions fail fast
    validate_delegation_transition(&existing.status, next_status)?;

    let hub_body = json!({
        "decision": req.decision,
        "narrowedScope": req.narrowed_scope,
        "executorBotId": req.executor_bot_id,
        "reason": req.reason,
        "actorUserId": auth.user_id,
    });
    let _ = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/collab/delegations/{}/decision",
                existing.hub_delegation_id
            ),
            &hub_body,
            None,
        )
        .await?;

    let mut updated = repo
        .transition_delegation(
            existing.id,
            next_status,
            None,
            Some(&json!({
                "decision": req.decision,
                "executorBotId": req.executor_bot_id,
                "narrowedScope": req.narrowed_scope,
                "decisionReason": req.reason,
            })),
        )
        .await?;

    // Hub acceptance has already committed. Keep it visible and offer a local
    // idempotent retry if the selected employee bot cannot start yet.
    if next_status == "accepted"
        && req.executor_bot_id.is_some()
        && super::assignment::start(&state, &mut updated)
            .await
            .is_err()
    {
        tracing::warn!(delegation_id=%updated.id,"Accepted delegation is awaiting local assignment");
    }
    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: if next_status == "accepted" {
                event_topics::ENTERPRISE_DELEGATION_ACCEPTED.to_owned()
            } else {
                event_topics::ENTERPRISE_DELEGATION_DECIDED.to_owned()
            },
            entity_id: Some(updated.hub_delegation_id.clone()),
            payload: json!({ "delegationId": updated.id, "status": updated.status }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({ "delegation": updated })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardDelegationRequest {
    pub next_recipient_user_id: String,
    #[serde(default)]
    pub claimed_origin_initiator_user_id: Option<String>,
    #[serde(default)]
    pub claimed_origin_outcome_ref: Option<String>,
    #[serde(default)]
    pub requested_scope: DelegationScope,
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /api/enterprise/collab/delegations/{id}/forward`
/// Enforces immutable `OriginChain`, cycle detection, depth limit, and monotonic scope narrowing.
pub async fn forward_delegation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id_or_hub): Path<String>,
    Json(req): Json<ForwardDelegationRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let parent = repo
        .get_delegation_by_id_or_hub(&ent_id, &id_or_hub)
        .await?
        .ok_or_else(|| ApiError::not_found("delegation_not_found", "Delegation not found"))?;

    if parent.recipient_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "delegation_acceptance_forbidden",
            "Only the current recipient may forward this delegation",
        ));
    }
    if let Some(ref note) = req.note {
        OutboundCollabSanitizer::scan_text("note", note)?;
    }

    let origin_chain: OriginChain = serde_json::from_value(parent.origin_scope_ceiling.clone())
        .unwrap_or_else(|_| OriginChain {
            origin_initiator_user_id: parent.origin_initiator_user_id.clone(),
            origin_outcome_ref: parent
                .origin_outcome_ref
                .clone()
                .unwrap_or_else(|| format!("delegation:{}", parent.hub_delegation_id)),
            origin_scope_ceiling: DelegationScope::default(),
            hop_count: 0,
            visited_user_ids: vec![
                parent.origin_initiator_user_id.clone(),
                auth.user_id.clone(),
            ],
        });

    let next_chain = validate_forward_delegation_origin_chain(
        &origin_chain,
        &ForwardDelegationInput {
            current_recipient_user_id: auth.user_id.clone(),
            next_recipient_user_id: req.next_recipient_user_id.clone(),
            claimed_origin_initiator_user_id: req.claimed_origin_initiator_user_id,
            claimed_origin_outcome_ref: req.claimed_origin_outcome_ref,
            requested_scope: req.requested_scope,
        },
    )?;

    let hub_body = json!({
        "nextRecipientUserId": req.next_recipient_user_id,
        "originChain": next_chain,
        "note": req.note,
    });
    let hub_resp = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/collab/delegations/{}/forward",
                parent.hub_delegation_id
            ),
            &hub_body,
            None,
        )
        .await?;

    let child_hub_id = hub_resp
        .get("delegationId")
        .or_else(|| hub_resp.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "hub_invalid_response",
                "Enterprise Hub forward delegation response missing delegationId",
                true,
            )
        })?;
    let now = Utc::now();
    let child = EnterpriseDelegation {
        id: new_uuid_v7(),
        hub_delegation_id: child_hub_id.clone(),
        direction: CollabDirection::Outbound,
        idempotency_key: format!("fwd-{}", new_uuid_v7()),
        enterprise_id: ent_id,
        outcome_id: parent.outcome_id,
        work_item_id: parent.work_item_id,
        contract_revision_id: parent.contract_revision_id,
        origin_initiator_user_id: next_chain.origin_initiator_user_id.clone(),
        origin_outcome_ref: Some(next_chain.origin_outcome_ref.clone()),
        origin_scope_ceiling: serde_json::to_value(&next_chain).unwrap_or_else(|_| json!({})),
        parent_delegation_id: Some(parent.id),
        sender_user_id: auth.user_id,
        recipient_user_id: req.next_recipient_user_id,
        status: "pending_acceptance".to_owned(),
        acceptance_lock_version: 1,
        payload: json!({ "note": req.note, "parentHubDelegationId": parent.hub_delegation_id }),
        created_at: now,
        updated_at: now,
    };
    let saved = repo.upsert_delegation(&child).await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_DELEGATION_FORWARDED.to_owned(),
            entity_id: Some(saved.hub_delegation_id.clone()),
            payload: json!({
                "parentDelegationId": parent.id,
                "forwardedDelegationId": saved.id,
                "hopCount": next_chain.hop_count,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({ "delegation": saved, "originChain": next_chain })),
    )
        .into_response())
}

/// `POST /api/enterprise/collab/delegations/{id}/progress`
pub async fn report_delegation_progress(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id_or_hub): Path<String>,
    Json(raw_payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let sanitized = OutboundCollabSanitizer::sanitize_delivery_value(&raw_payload)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let existing = repo
        .get_delegation_by_id_or_hub(&ent_id, &id_or_hub)
        .await?
        .ok_or_else(|| ApiError::not_found("delegation_not_found", "Delegation not found"))?;

    let payload_val = serde_json::to_value(&sanitized).unwrap_or_else(|_| json!({}));
    let _ = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/collab/delegations/{}/progress",
                existing.hub_delegation_id
            ),
            &payload_val,
            None,
        )
        .await?;

    let updated = repo
        .transition_delegation(
            existing.id,
            "in_progress",
            None,
            Some(&json!({ "latestProgress": payload_val })),
        )
        .await?;
    Ok(Json(json!({ "delegation": updated })))
}

/// `POST /api/enterprise/collab/delegations/{id}/deliver`
/// Runs strict whitelist `OutboundCollabSanitizer` before transmitting to Hub.
pub async fn deliver_delegation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id_or_hub): Path<String>,
    Json(raw_payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let sanitized = OutboundCollabSanitizer::sanitize_delivery_value(&raw_payload)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let existing = repo
        .get_delegation_by_id_or_hub(&ent_id, &id_or_hub)
        .await?
        .ok_or_else(|| ApiError::not_found("delegation_not_found", "Delegation not found"))?;

    let payload_val = serde_json::to_value(&sanitized).unwrap_or_else(|_| json!({}));
    let _ = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/collab/delegations/{}/deliver",
                existing.hub_delegation_id
            ),
            &payload_val,
            None,
        )
        .await?;

    let updated = repo
        .transition_delegation(
            existing.id,
            "delivered",
            None,
            Some(&json!({ "delivery": payload_val })),
        )
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_DELEGATION_DELIVERED.to_owned(),
            entity_id: Some(updated.hub_delegation_id.clone()),
            payload: json!({ "delegationId": updated.id, "acceptanceLockVersion": updated.acceptance_lock_version }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(
        json!({ "delegation": updated, "delivery": sanitized }),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptanceDelegationRequest {
    pub decision: String, // "accept" | "rework"
    pub expected_acceptance_lock_version: i32,
    #[serde(default)]
    pub feedback: Option<String>,
}

/// `POST /api/enterprise/collab/delegations/{id}/acceptance`
/// Enforces optimistic lock (`expectedAcceptanceLockVersion`) and initiator authority.
pub async fn accept_or_rework_delegation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id_or_hub): Path<String>,
    Json(req): Json<AcceptanceDelegationRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let existing = repo
        .get_delegation_by_id_or_hub(&ent_id, &id_or_hub)
        .await?
        .ok_or_else(|| ApiError::not_found("delegation_not_found", "Delegation not found"))?;

    if existing.sender_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "delegation_acceptance_forbidden",
            "Only the delegating sender may accept or request rework",
        ));
    }
    if let Some(ref fb) = req.feedback {
        OutboundCollabSanitizer::scan_text("feedback", fb)?;
    }

    let next_status = match req.decision.as_str() {
        "accept" | "verified_accepted" => "verified_accepted",
        "rework" | "rework_requested" => "rework_requested",
        _ => {
            return Err(ApiError::bad_request(
                "invalid_request",
                "decision must be 'accept' or 'rework'",
            ));
        }
    };

    // Validate local state transition & optimistic lock BEFORE calling Hub to fail fast
    validate_delegation_transition(&existing.status, next_status)?;
    if existing.acceptance_lock_version != req.expected_acceptance_lock_version {
        return Err(ApiError::conflict(
            "delegation_late_receipt_rejected",
            format!(
                "Stale expectedAcceptanceLockVersion {}: current is {}",
                req.expected_acceptance_lock_version, existing.acceptance_lock_version
            ),
        ));
    }

    // Validate local state transition BEFORE calling Hub so invalid/late actions fail fast
    validate_delegation_transition(&existing.status, next_status)?;

    let hub_body = json!({
        "decision": req.decision,
        "expectedAcceptanceLockVersion": req.expected_acceptance_lock_version,
        "feedback": req.feedback,
    });
    let _ = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/collab/delegations/{}/acceptance",
                existing.hub_delegation_id
            ),
            &hub_body,
            None,
        )
        .await?;

    let updated = repo
        .transition_delegation(
            existing.id,
            next_status,
            Some(req.expected_acceptance_lock_version),
            Some(&json!({ "acceptanceFeedback": req.feedback })),
        )
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: if next_status == "rework_requested" {
                event_topics::ENTERPRISE_DELEGATION_REWORK_REQUESTED.to_owned()
            } else {
                event_topics::ENTERPRISE_DELEGATION_DECIDED.to_owned()
            },
            entity_id: Some(updated.hub_delegation_id.clone()),
            payload: json!({
                "delegationId": updated.id,
                "status": updated.status,
                "acceptanceLockVersion": updated.acceptance_lock_version,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({ "delegation": updated })))
}

// ============================================================================
// Low-Risk Auto-Accept Rules (`81 enterprise_delegation_rules`)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertAutoAcceptRuleRequest {
    pub name: String,
    #[serde(default)]
    pub allowed_sender_user_ids: Vec<String>,
    #[serde(default)]
    pub allowed_project_ids: Vec<String>,
    #[serde(default = "default_low_risk")]
    pub max_risk_level: String,
    #[serde(default)]
    pub executor_bot_id: Option<Uuid>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

fn default_low_risk() -> String {
    "low".to_owned()
}
fn default_true() -> bool {
    true
}

/// `GET /api/enterprise/collab/auto-accept-rules`
pub async fn list_auto_accept_rules(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let rules = repo.list_auto_accept_rules(&ent_id, &auth.user_id).await?;
    Ok(Json(json!({ "rules": rules })))
}

/// `POST /api/enterprise/collab/auto-accept-rules`
pub async fn create_auto_accept_rule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<UpsertAutoAcceptRuleRequest>,
) -> ApiResult<Response> {
    upsert_auto_accept_rule_inner(state, auth, None, req).await
}

/// `PUT /api/enterprise/collab/auto-accept-rules/{id}`
pub async fn update_auto_accept_rule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(rule_id): Path<Uuid>,
    Json(req): Json<UpsertAutoAcceptRuleRequest>,
) -> ApiResult<Response> {
    upsert_auto_accept_rule_inner(state, auth, Some(rule_id), req).await
}

async fn upsert_auto_accept_rule_inner(
    state: AppState,
    auth: AuthContext,
    existing_id: Option<Uuid>,
    req: UpsertAutoAcceptRuleRequest,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_collab(&state)?;
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Auto-accept rule name must not be empty",
        ));
    }
    if req.max_risk_level != "low" {
        return Err(ApiError::forbidden(
            "delegation_scope_exceeded",
            "Enterprise auto-accept rules strictly enforce maxRiskLevel = 'low'",
        ));
    }

    // Fail-Closed check against Hub `/api/v1/collab/auto-accept-policy`
    let policy = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/collab/auto-accept-policy",
        )
        .await?;
    let allowed = policy
        .get("autoAcceptEnabled")
        .or_else(|| policy.get("allowed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !allowed {
        return Err(ApiError::forbidden(
            "enterprise_auto_accept_disabled",
            "Enterprise Hub policy disallows delegation auto-accept rules",
        ));
    }

    let rule_id = existing_id.unwrap_or_else(new_uuid_v7);
    let hub_sync = state
        .enterprise
        .hub_client
        .put_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/collab/auto-accept-rules",
            &json!({
                "ruleId": rule_id,
                "name": req.name,
                "allowedSenderUserIds": req.allowed_sender_user_ids,
                "allowedProjectIds": req.allowed_project_ids,
                "maxRiskLevel": "low",
                "executorBotId": req.executor_bot_id,
                "enabled": req.enabled,
                "expiresAt": req.expires_at,
            }),
        )
        .await?;

    let hub_rule_id = hub_sync
        .get("hubRuleId")
        .or_else(|| hub_sync.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let now = Utc::now();
    let rule = EnterpriseDelegationRule {
        id: rule_id,
        enterprise_id: ent_id,
        owner_user_id: auth.user_id,
        name: req.name.trim().to_owned(),
        hub_rule_id,
        allowed_sender_user_ids: req.allowed_sender_user_ids,
        allowed_project_ids: req.allowed_project_ids,
        max_risk_level: "low".to_owned(),
        executor_bot_id: req.executor_bot_id,
        enabled: req.enabled,
        expires_at: req.expires_at,
        match_count: 0,
        last_matched_at: None,
        created_at: now,
        updated_at: now,
    };

    let repo = Spec011CollabRepo::new(state.pool.clone());
    let saved = repo.upsert_auto_accept_rule(&rule).await?;
    let status = if existing_id.is_some() {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(json!({ "rule": saved }))).into_response())
}

/// `DELETE /api/enterprise/collab/auto-accept-rules/{id}`
pub async fn delete_auto_accept_rule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(rule_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    if let Some(rule) = repo
        .list_auto_accept_rules(&ent_id, &auth.user_id)
        .await?
        .into_iter()
        .find(|r| r.id == rule_id)
    {
        state.enterprise.hub_client.put_collab_json(&state.config,&auth.user_id,"/api/v1/collab/auto-accept-rules",
           &json!({"ruleId":rule.id,"name":rule.name,"allowedSenderUserIds":rule.allowed_sender_user_ids,
              "allowedProjectIds":rule.allowed_project_ids,"maxRiskLevel":"low","executorBotId":rule.executor_bot_id,
              "enabled":false,"expiresAt":rule.expires_at})).await?;
    }
    let deleted = repo
        .delete_auto_accept_rule(&ent_id, &auth.user_id, rule_id)
        .await?;
    Ok(Json(json!({ "deleted": deleted })))
}

// ============================================================================
// Minimal Handover Manifests (`83 enterprise_assets` kind = 'handover_manifest')
// ============================================================================

/// `PUT /api/enterprise/collab/outcomes/{outcome_ref}/handover-manifest`
pub async fn upsert_handover_manifest(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(outcome_ref): Path<String>,
    Json(raw_payload): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let mut obj = raw_payload.as_object().cloned().unwrap_or_else(Map::new);
    obj.entry("outcomeRef".to_owned())
        .or_insert_with(|| Value::String(outcome_ref.clone()));
    let manifest = OutboundCollabSanitizer::sanitize_handover_manifest(&Value::Object(obj))?;
    let manifest_val = serde_json::to_value(&manifest).unwrap_or_else(|_| json!({}));

    let _ = state
        .enterprise
        .hub_client
        .put_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/collab/handover-manifests/{outcome_ref}"),
            &manifest_val,
        )
        .await?;

    let now = Utc::now();
    let asset_repo = Spec011AssetsRepo::new(state.pool.clone());
    let saved = asset_repo
        .upsert_asset(&EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: EnterpriseAssetKind::HandoverManifest,
            enterprise_id: ent_id,
            owner_user_id: auth.user_id,
            bot_id: None,
            entity_type: Some("outcome".to_owned()),
            entity_id: Some(outcome_ref.clone()),
            asset_key: outcome_ref.clone(),
            asset_version: "1".to_owned(),
            policy_version: None,
            policy_status: "active".to_owned(),
            content_sha256: Some(botseat_core::sha256_hex(
                serde_json::to_vec(&manifest_val)
                    .unwrap_or_default()
                    .as_slice(),
            )),
            local_rel_path: None,
            metadata: manifest_val,
            created_at: now,
            updated_at: now,
        })
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_HANDOVER_MANIFEST_UPDATED.to_owned(),
            entity_id: Some(outcome_ref),
            payload: json!({ "assetId": saved.id }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({ "manifest": saved })))
}

/// `POST /api/enterprise/collab/handover-manifests/{outcome_ref}/resume`
pub async fn resume_handover_manifest(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(outcome_ref): Path<String>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let hub_manifest = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/collab/handover-manifests/{outcome_ref}"),
        )
        .await?;

    let sanitized = OutboundCollabSanitizer::sanitize_handover_manifest(&hub_manifest)?;
    let manifest_val = serde_json::to_value(&sanitized).unwrap_or_else(|_| json!({}));

    let now = Utc::now();
    let asset_repo = Spec011AssetsRepo::new(state.pool.clone());
    let saved = asset_repo
        .upsert_asset(&EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: EnterpriseAssetKind::HandoverManifest,
            enterprise_id: ent_id,
            owner_user_id: auth.user_id.clone(),
            bot_id: None,
            entity_type: Some("outcome".to_owned()),
            entity_id: Some(outcome_ref.clone()),
            asset_key: outcome_ref.clone(),
            asset_version: "1".to_owned(),
            policy_version: None,
            policy_status: "active".to_owned(),
            content_sha256: Some(botseat_core::sha256_hex(
                serde_json::to_vec(&manifest_val)
                    .unwrap_or_default()
                    .as_slice(),
            )),
            local_rel_path: None,
            metadata: json!({
                "manifest": manifest_val,
                "resumedBy": auth.user_id,
                "resumedAt": now,
            }),
            created_at: now,
            updated_at: now,
        })
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_HANDOVER_MANIFEST_RESUMED.to_owned(),
            entity_id: Some(outcome_ref),
            payload: json!({ "assetId": saved.id, "resumedBy": auth.user_id }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(
        json!({ "resumed": true, "manifest": sanitized, "asset": saved }),
    ))
}

/// `POST /api/enterprise/collab/outbox/flush`
pub async fn flush_collab_outbox(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let pending = repo.list_pending_outbound_events(&ent_id, 50).await?;
    let mut flushed = 0usize;
    let mut failed = 0usize;

    for ev in pending {
        let res = if ev.event_type == "project.primary_bot_report" {
            let inst = ev
                .payload
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| state.config.instance_id.clone())
                .unwrap_or_default();
            let req = botseat_hub_protocol::project::ReportPrimaryBotRequest {
                primary_bot_id: ev
                    .payload
                    .get("primaryBotId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                ownership_epoch: ev
                    .payload
                    .get("ownershipEpoch")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .unwrap_or(1),
                bot_display_name: ev
                    .payload
                    .get("botDisplayName")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            state
                .enterprise
                .hub_client
                .put_report_primary_bot(&state.config, &inst, &req)
                .await
        } else {
            let target_path = match ev.event_type.as_str() {
                "handover.bot_register" => "/api/v1/internal/handovers/bots/register",
                "revocation.abort_ack" => "/api/v1/collab/revocations/abort-ack",
                _ => "/api/v1/collab/events",
            };
            state
                .enterprise
                .hub_client
                .post_collab_json(
                    &state.config,
                    &auth.user_id,
                    target_path,
                    &ev.payload,
                    Some(&ev.dedupe_key),
                )
                .await
        };
        match res {
            Ok(_) => {
                repo.mark_collab_event_processed(ev.id).await?;
                flushed += 1;
            }
            Err(err) => {
                repo.mark_collab_event_retry(ev.id, &format!("{err:?}"), 30)
                    .await?;
                failed += 1;
            }
        }
    }

    Ok(Json(json!({ "flushed": flushed, "failed": failed })))
}

// ============================================================================
// Internal Hub Callbacks (`/api/internal/enterprise/collab/{events,revocations}`)
// ============================================================================

fn extract_hub_delegation_id(item: &InboundHubCollabEvent) -> Option<String> {
    item.hub_delegation_id
        .clone()
        .or_else(|| {
            item.payload
                .get("hubDelegationId")
                .or_else(|| item.payload.get("delegationId"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|s| !s.trim().is_empty())
}

fn build_hub_lifecycle_payload_patch(item: &InboundHubCollabEvent) -> Value {
    let mut patch = Map::new();
    patch.insert(
        "lastHubEvent".to_owned(),
        json!({
            "hubEventId": item.hub_event_id,
            "eventType": item.event_type,
        }),
    );
    if let Some(obj) = item.payload.as_object() {
        if let Some(feedback) = obj.get("feedback").or_else(|| obj.get("reworkReason")) {
            patch.insert("acceptanceFeedback".to_owned(), feedback.clone());
        }
        for key in [
            "delivery",
            "deliverySummary",
            "authorizedEvidenceRefs",
            "progressSummary",
            "percentComplete",
            "latestProgress",
            "narrowedScope",
            "executorBotId",
            "decision",
            "reason",
            "reworkReason",
            "feedback",
            "forwardedToUserId",
            "childHubDelegationId",
        ] {
            if let Some(val) = obj.get(key) {
                patch.insert(key.to_owned(), val.clone());
            }
        }
    }
    Value::Object(patch)
}

fn event_topic_for_inbound_collab(kind: InboundCollabEventType) -> Option<&'static str> {
    match kind {
        InboundCollabEventType::DelegationReceived => {
            Some(event_topics::ENTERPRISE_DELEGATION_RECEIVED)
        }
        InboundCollabEventType::DelegationAccepted => {
            Some(event_topics::ENTERPRISE_DELEGATION_ACCEPTED)
        }
        InboundCollabEventType::DelegationDelivered => {
            Some(event_topics::ENTERPRISE_DELEGATION_DELIVERED)
        }
        InboundCollabEventType::DelegationForwarded => {
            Some(event_topics::ENTERPRISE_DELEGATION_FORWARDED)
        }
        InboundCollabEventType::DelegationReworkRequested => {
            Some(event_topics::ENTERPRISE_DELEGATION_REWORK_RECEIVED)
        }
        InboundCollabEventType::DelegationRevokedAborted => {
            Some(event_topics::ENTERPRISE_DELEGATION_REVOKED_ABORTED)
        }
        InboundCollabEventType::DelegationRejected
        | InboundCollabEventType::DelegationProgress
        | InboundCollabEventType::DelegationPausedPolicy
        | InboundCollabEventType::DelegationVerifiedAccepted
        | InboundCollabEventType::DelegationCancelled => {
            Some(event_topics::ENTERPRISE_DELEGATION_DECIDED)
        }
        InboundCollabEventType::ProjectMessagePosted
        | InboundCollabEventType::ProjectCardUpdated
        | InboundCollabEventType::ProjectSeatChanged
        | InboundCollabEventType::ProjectStateChanged
        | InboundCollabEventType::ProjectKnowledgeChanged
        | InboundCollabEventType::ProjectScheduleChanged => None,
    }
}

/// `POST /api/internal/enterprise/collab/events`
/// Strictly deduplicated by `(direction='inbound', enterprise_id, dedupe_key=hubEventId)`.
pub async fn internal_ingest_collab_events(
    State(state): State<AppState>,
    Json(batch): Json<InboundCollabEventsBatch>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let mut list = batch.events;
    if let Some(one) = batch.single
        && list.is_empty()
    {
        list.push(one);
    }

    let repo = Spec011CollabRepo::new(state.pool.clone());
    let ev_repo = EventLogRepo::new(state.pool.clone());
    let mut processed = 0usize;
    let mut deduplicated = 0usize;
    let mut auto_accepted = Vec::new();
    let mut updated_delegations = Vec::new();
    let mut late_receipts = Vec::new();

    for item in list {
        let now = Utc::now();
        let record = EnterpriseCollabEvent {
            id: new_uuid_v7(),
            direction: CollabDirection::Inbound,
            enterprise_id: ent_id.clone(),
            dedupe_key: item.hub_event_id.clone(),
            event_type: item.event_type.clone(),
            hub_delegation_id: item.hub_delegation_id.clone(),
            hub_channel_id: item.hub_channel_id.clone(),
            payload: item.payload.clone(),
            status: "received".to_owned(),
            attempts: 0,
            available_at: now,
            processed_at: None,
            last_error: None,
            created_at: now,
        };
        if item.event_type == botseat_hub_protocol::collab::PROJECT_STOPPED {
            super::project::stop(&state, &record).await?;
            processed += 1;
            continue;
        }
        if item.event_type == botseat_hub_protocol::collab::PROJECT_MENTION {
            if super::project::enqueue(&state, &record).await? {
                processed += 1;
            } else {
                deduplicated += 1;
            }
            continue;
        }
        let inserted = repo.record_collab_event_idempotent(&record).await?;
        if !inserted {
            deduplicated += 1;
            continue;
        }

        match InboundCollabEventType::parse(&item.event_type) {
            Some(InboundCollabEventType::DelegationReceived) => {
                let hub_del_id = extract_hub_delegation_id(&item)
                    .unwrap_or_else(|| format!("hub-in-{}", new_uuid_v7()));
                let sender = item
                    .payload
                    .get("senderUserId")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned();
                let recipient = item
                    .payload
                    .get("recipientUserId")
                    .and_then(Value::as_str)
                    .or(state.config.enterprise_owner_user_id.as_deref())
                    .unwrap_or("unknown")
                    .to_owned();
                let origin_initiator = item
                    .payload
                    .get("originChain")
                    .and_then(|c| c.get("originInitiatorUserId"))
                    .and_then(Value::as_str)
                    .unwrap_or(&sender)
                    .to_owned();
                let origin_outcome_ref = item
                    .payload
                    .get("originChain")
                    .and_then(|c| c.get("originOutcomeRef"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let origin_scope = item
                    .payload
                    .get("originChain")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let risk_level = item
                    .payload
                    .get("riskLevel")
                    .and_then(Value::as_str)
                    .unwrap_or("medium");
                let project_id = item
                    .payload
                    .get("originChain")
                    .and_then(|c| c.get("originScopeCeiling"))
                    .and_then(|s| s.get("projectId"))
                    .and_then(Value::as_str);

                // Check Hub auto-accept policy (Fail-Closed: if Hub forbids or unreachable -> manual pending_acceptance)
                let mut initial_status = "pending_acceptance".to_owned();
                let mut matched_rule_id: Option<Uuid> = None;
                if item.payload["status"] == "accepted" {
                    initial_status = "accepted".to_owned();
                    matched_rule_id = item.payload["autoAcceptedRuleId"]
                        .as_str()
                        .and_then(|id| Uuid::parse_str(id).ok());
                } else if item.payload.get("status").is_none()
                    && risk_level == "low"
                    && let Ok(policy) = state
                        .enterprise
                        .hub_client
                        .get_collab_json(
                            &state.config,
                            &recipient,
                            "/api/v1/collab/auto-accept-policy",
                        )
                        .await
                    && policy
                        .get("autoAcceptEnabled")
                        .or_else(|| policy.get("allowed"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    && let Some(rule) = repo
                        .find_and_record_matching_auto_accept_rule(
                            &ent_id, &recipient, &sender, project_id, risk_level,
                        )
                        .await?
                {
                    // Notify Hub of automatic acceptance
                    if state
                        .enterprise
                        .hub_client
                        .post_collab_json(
                            &state.config,
                            &recipient,
                            &format!("/api/v1/collab/delegations/{hub_del_id}/decision"),
                            &json!({
                                "decision": "accept",
                                "autoAccepted": true,
                                "ruleId": rule.id,
                                "executorBotId": rule.executor_bot_id,
                            }),
                            None,
                        )
                        .await
                        .is_ok()
                    {
                        initial_status = "accepted".to_owned();
                        matched_rule_id = Some(rule.id);
                        auto_accepted.push(hub_del_id.clone());
                    }
                }

                let executor = if let Some(rule) = matched_rule_id {
                    repo.list_auto_accept_rules(&ent_id, &recipient)
                        .await?
                        .into_iter()
                        .find(|r| r.enabled && r.id == rule)
                        .and_then(|r| r.executor_bot_id)
                } else {
                    None
                };
                let del = EnterpriseDelegation {
                    id: new_uuid_v7(),
                    hub_delegation_id: hub_del_id.clone(),
                    direction: CollabDirection::Inbound,
                    idempotency_key: format!("in-{}", item.hub_event_id),
                    enterprise_id: ent_id.clone(),
                    outcome_id: None,
                    work_item_id: None,
                    contract_revision_id: None,
                    origin_initiator_user_id: origin_initiator,
                    origin_outcome_ref,
                    origin_scope_ceiling: origin_scope,
                    parent_delegation_id: None,
                    sender_user_id: sender,
                    recipient_user_id: recipient,
                    status: initial_status.clone(),
                    acceptance_lock_version: 1,
                    payload: json!({
                        "raw": item.payload,
                        "executorBotId": executor,
                        "autoAcceptedRuleId": matched_rule_id,
                    }),
                    created_at: now,
                    updated_at: now,
                };
                let mut saved = repo.upsert_delegation(&del).await?;
                if executor.is_some()
                    && saved.status == "accepted"
                    && super::assignment::start(&state, &mut saved).await.is_err()
                {
                    tracing::warn!(delegation_id=%saved.id,"Auto-accepted delegation is awaiting local assignment");
                }
                super::delegation_chat::notify(&state, &saved, &item.hub_event_id).await;

                let _ = ev_repo
                    .append(&NewEvent {
                        topic: if initial_status == "accepted" {
                            event_topics::ENTERPRISE_DELEGATION_ACCEPTED.to_owned()
                        } else {
                            event_topics::ENTERPRISE_DELEGATION_RECEIVED.to_owned()
                        },
                        entity_id: Some(hub_del_id),
                        payload: json!({ "status": initial_status, "autoAcceptedRuleId": matched_rule_id }),
                    })
                    .await;
            }
            Some(kind) if kind.is_project_event() => {
                crate::enterprise::project_routes::handle_inbound_project_event(
                    &state, &ent_id, kind, &item,
                )
                .await?;
            }
            Some(kind) => {
                if let Some(hub_del_id) = extract_hub_delegation_id(&item) {
                    let hub_lock_ver = item
                        .payload
                        .get("acceptanceLockVersion")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok());
                    let patch = build_hub_lifecycle_payload_patch(&item);
                    match repo
                        .sync_delegation_from_hub_event(
                            &ent_id,
                            &hub_del_id,
                            kind.target_delegation_status(),
                            hub_lock_ver,
                            Some(&patch),
                        )
                        .await?
                    {
                        HubDelegationSyncOutcome::Updated(updated) => {
                            super::delegation_chat::notify(&state, &updated, &item.hub_event_id)
                                .await;
                            updated_delegations.push(hub_del_id.clone());
                            if let Some(topic) = event_topic_for_inbound_collab(kind) {
                                let _ = ev_repo
                                    .append(&NewEvent {
                                        topic: topic.to_owned(),
                                        entity_id: Some(hub_del_id),
                                        payload: json!({
                                            "status": updated.status,
                                            "acceptanceLockVersion": updated.acceptance_lock_version,
                                            "eventType": item.event_type,
                                        }),
                                    })
                                    .await;
                            }
                        }
                        HubDelegationSyncOutcome::LateReceipt(current) => {
                            late_receipts.push(hub_del_id.clone());
                            let _ = ev_repo
                                .append(&NewEvent {
                                    topic: event_topics::ENTERPRISE_DELEGATION_LATE_RECEIPT
                                        .to_owned(),
                                    entity_id: Some(hub_del_id),
                                    payload: json!({
                                        "currentStatus": current.status,
                                        "ignoredEventType": item.event_type,
                                    }),
                                })
                                .await;
                        }
                        HubDelegationSyncOutcome::NotFound => {}
                    }
                }
            }
            None => {}
        }

        repo.mark_collab_event_processed(record.id).await?;
        processed += 1;
    }

    if processed > 0 {
        state.wakeup.notify();
    }

    Ok(Json(json!({
        "processed": processed,
        "deduplicated": deduplicated,
        "autoAccepted": auto_accepted,
        "updatedDelegations": updated_delegations,
        "lateReceipts": late_receipts,
    })))
}

/// `POST /api/internal/enterprise/collab/revocations`
/// Idempotently aborts affected delegations & active runs and sends `/api/v1/collab/revocations/abort-ack` to Hub.
pub async fn internal_handle_revocation(
    State(state): State<AppState>,
    Json(req): Json<InboundRevocationRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_collab(&state)?;
    let repo = Spec011CollabRepo::new(state.pool.clone());
    let now = Utc::now();

    let ev = EnterpriseCollabEvent {
        id: new_uuid_v7(),
        direction: CollabDirection::Inbound,
        enterprise_id: ent_id.clone(),
        dedupe_key: format!("revocation:{}", req.revocation_id),
        event_type: req.revocation_type.clone(),
        hub_delegation_id: req.hub_delegation_id.clone(),
        hub_channel_id: None,
        payload: json!({
            "revocationId": req.revocation_id,
            "targetUserId": req.target_user_id,
            "projectId": req.project_id,
            "hubDelegationId": req.hub_delegation_id,
            "reason": req.reason,
        }),
        status: "received".to_owned(),
        attempts: 0,
        available_at: now,
        processed_at: None,
        last_error: None,
        created_at: now,
    };
    let inserted = repo.record_collab_event_idempotent(&ev).await?;
    if !inserted {
        return Ok(Json(json!({
            "deduplicated": true,
            "revocationId": req.revocation_id,
        })));
    }

    let reason = req.reason.as_deref().unwrap_or(&req.revocation_type);
    let aborted_delegations = repo
        .abort_delegations_for_revocation(
            &ent_id,
            req.target_user_id.as_deref(),
            req.project_id.as_deref(),
            req.hub_delegation_id.as_deref(),
            reason,
        )
        .await?;

    // A project or task revocation must not cancel other work belonging to the same person.
    let targeted = if req.project_id.is_some() || req.hub_delegation_id.is_some() {
        sqlx::query("UPDATE runs r SET status='cancelled',pause_reason_code='project_revoked',completed_at=now(),updated_at=now()
          FROM channels c,bots b WHERE r.channel_id=c.id AND r.bot_id=b.id AND b.space_type='enterprise'
          AND r.status IN ('queued','running') AND c.metadata ? 'hubProjectId'
          AND ($1::text IS NULL OR c.metadata->>'hubProjectId'=$1)
          AND ($2::text IS NULL OR c.metadata->>'hubDelegationId'=$2)
          AND ($3::text IS NULL OR b.owner_user_id=$3)")
          .bind(&req.project_id).bind(&req.hub_delegation_id).bind(&req.target_user_id).execute(&state.pool).await?.rows_affected()
    } else {
        0
    };
    let cancelled_runs = targeted
        + if req.project_id.is_none()
            && req.hub_delegation_id.is_none()
            && let Some(ref uid) = req.target_user_id
        {
            sqlx::query(
                r#"
            UPDATE runs r
            SET status = 'cancelled',
                pause_reason_code = 'member_revoked',
                completed_at = now(),
                updated_at = now()
            FROM bots b
            WHERE r.bot_id = b.id
              AND b.owner_user_id = $1
              AND b.space_type = 'enterprise'
              AND r.status IN ('queued', 'running')
            "#,
            )
            .bind(uid)
            .execute(&state.pool)
            .await?
            .rows_affected()
        } else {
            0
        };

    let ack_body = json!({
        "revocationId": req.revocation_id,
        "enterpriseId": ent_id,
        "instanceId": state.config.instance_id,
        "abortedDelegationIds": aborted_delegations,
        "cancelledRuns": cancelled_runs,
        "acknowledgedAt": Utc::now().to_rfc3339(),
    });

    let ack_sent = match state
        .enterprise
        .hub_client
        .post_revocation_abort_ack(&state.config, &ack_body)
        .await
    {
        Ok(_) => true,
        Err(_) => {
            // Queue durable outbound retry so abort-ack is never silently lost
            let _ = repo
                .record_collab_event_idempotent(&EnterpriseCollabEvent {
                    id: new_uuid_v7(),
                    direction: CollabDirection::Outbound,
                    enterprise_id: ent_id.clone(),
                    dedupe_key: format!("abort-ack:{}", req.revocation_id),
                    event_type: "revocation.abort_ack".to_owned(),
                    hub_delegation_id: req.hub_delegation_id.clone(),
                    hub_channel_id: None,
                    payload: ack_body.clone(),
                    status: "pending".to_owned(),
                    attempts: 0,
                    available_at: Utc::now(),
                    processed_at: None,
                    last_error: None,
                    created_at: Utc::now(),
                })
                .await;
            false
        }
    };

    repo.mark_collab_event_processed(ev.id).await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_DELEGATION_REVOKED_ABORTED.to_owned(),
            entity_id: Some(req.revocation_id.clone()),
            payload: ack_body.clone(),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({
        "revocationId": req.revocation_id,
        "abortedDelegationIds": aborted_delegations,
        "cancelledRuns": cancelled_runs,
        "ackSent": ack_sent,
    })))
}
