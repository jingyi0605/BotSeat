//! The model can read and prepare. Only the authenticated owner can submit a chat proposal.
use super::collab_routes as api;
use crate::{
    auth::{AuthContext, hub_proxy::extract_hub_proxy_headers},
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    extract::{Extension, Path, State},
    http::HeaderMap,
};
use botseat_core::{
    enterprise::{DelegationScope, OutboundCollabSanitizer},
    enums::{CollabDirection, SessionSource, SpaceType},
    models::{Bot, EnterpriseDelegation},
};
use botseat_db::{Spec005BotRepo, Spec005ChatRepo, Spec011CollabRepo};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

fn denied() -> ApiError {
    ApiError::forbidden(
        "delegation_chat_required",
        "Use your active enterprise primary bot's private chat",
    )
}
fn stale() -> ApiError {
    ApiError::conflict(
        "delegation_chat_stale",
        "This proposal is no longer current. Check the delegation and prepare a new card.",
    )
}
fn invalid() -> ApiError {
    ApiError::bad_request(
        "delegation_chat_invalid",
        "Check the action, colleague, required text and delegation scope",
    )
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct Proposal {
    action: String,
    delegation_id: Option<Uuid>,
    recipient_user_id: Option<String>,
    title: Option<String>,
    text: Option<String>,
    project_id: Option<Uuid>,
    resources: Option<Vec<String>>,
    risk_level: Option<String>,
}

fn title(d: &EnterpriseDelegation) -> &str {
    d.payload["title"]
        .as_str()
        .or_else(|| d.payload["raw"]["title"].as_str())
        .unwrap_or("Delegation")
}
fn party(d: &EnterpriseDelegation) -> (&str, &str) {
    match d.direction {
        CollabDirection::Inbound => (&d.recipient_user_id, &d.sender_user_id),
        CollabDirection::Outbound => (&d.sender_user_id, &d.recipient_user_id),
    }
}
fn permits(d: &EnterpriseDelegation, action: &str) -> bool {
    match (d.direction.as_str(), d.status.as_str()) {
        ("inbound", "pending_acceptance") => {
            matches!(action, "accept" | "narrow_accept" | "reject")
        }
        ("inbound", "accepted" | "in_progress" | "rework_requested") => {
            matches!(action, "progress" | "deliver" | "forward")
        }
        ("outbound", "pending_acceptance") => action == "cancel",
        ("outbound", "delivered") => matches!(action, "approve" | "rework"),
        _ => false,
    }
}

fn validate(p: &Proposal) -> ApiResult<()> {
    let send = p.action == "send";
    let target = send || p.action == "forward";
    let scoped = target || p.action == "narrow_accept";
    let text = p.text.as_deref().unwrap_or("").trim();
    if send != p.delegation_id.is_none()
        || target != p.recipient_user_id.is_some()
        || send != p.title.is_some()
        || p.title.as_ref().is_some_and(|t| t.trim().is_empty())
        || (!send && p.risk_level.is_some())
        || !matches!(
            p.risk_level.as_deref(),
            None | Some("low" | "medium" | "high")
        )
        || (!scoped && (p.project_id.is_some() || p.resources.is_some()))
        || (matches!(
            p.action.as_str(),
            "send" | "progress" | "deliver" | "rework"
        ) && text.is_empty())
        || (p.text.is_some()
            && matches!(
                p.action.as_str(),
                "accept" | "approve" | "cancel" | "narrow_accept"
            ))
        || p.resources.iter().flatten().any(|r| r.trim().is_empty())
    {
        return Err(invalid());
    }
    if matches!(p.action.as_str(), "progress" | "deliver") {
        OutboundCollabSanitizer::sanitize_delivery_value(&json!({"summaryText":p.text}))?;
    }
    OutboundCollabSanitizer::scan_text("text", text)?;
    OutboundCollabSanitizer::scan_text("title", p.title.as_deref().unwrap_or(""))?;
    for value in p.resources.iter().flatten() {
        OutboundCollabSanitizer::scan_text("resource", value)?;
    }
    Ok(())
}

// The desktop indexes the visible names locally. No composer fragment or
// transliteration query is sent to Hub while the employee types.
pub(super) enum DirectoryLookup<'a> {
    Picker,
    Search(&'a str),
    Recipient(&'a str),
}

pub(super) async fn directory(
    state: &AppState,
    owner: &str,
    lookup: DirectoryLookup<'_>,
) -> ApiResult<Vec<Value>> {
    let query = match lookup {
        DirectoryLookup::Search(q) => q.trim(),
        _ => "",
    };
    OutboundCollabSanitizer::scan_text("query", query)?;
    let mut offset = 0;
    let mut eligible = Vec::new();
    let search = percent_encoding::utf8_percent_encode(query, percent_encoding::NON_ALPHANUMERIC);
    loop {
        let url = format!("/api/v1/collab/directory?limit=200&offset={offset}&q={search}");
        let response = state
            .enterprise
            .hub_client
            .get_collab_json(&state.config, owner, &url)
            .await?;
        let members = ["members", "items", "entries"]
            .iter()
            .find_map(|k| response[k].as_array())
            .ok_or_else(invalid)?;
        for member in members.iter().map(api::sanitize_directory_entry) {
            let Some(id) = member["userId"].as_str() else {
                continue;
            };
            if id.is_empty()
                || id == owner
                || member["delegatable"] != true
                || matches!(lookup, DirectoryLookup::Recipient(target) if id != target)
            {
                continue;
            }
            let mut entry = json!({
                "userId":id, "displayName":member["displayName"], "department":member["department"]
            });
            if let Some(job) = member["jobTitle"].as_str().filter(|s| !s.is_empty()) {
                entry["jobTitle"] = json!(job);
            }
            // Transient presence belongs only to the picker, never to the model or a stored card.
            if matches!(lookup, DirectoryLookup::Picker) {
                entry["instanceStatus"] = json!(match member["instanceStatus"].as_str() {
                    Some("working") => "working",
                    Some("online") => "online",
                    _ => "offline",
                });
            }
            eligible.push(entry);
        }
        offset += members.len() as u64;
        if matches!(lookup, DirectoryLookup::Search(_))
            || (matches!(lookup, DirectoryLookup::Recipient(_)) && !eligible.is_empty())
            || members.is_empty()
            || offset >= response["total"].as_u64().unwrap_or(0)
        {
            return Ok(eligible);
        }
    }
}

// Only use a selection attached to the user message that started this run.
// Concurrent turns and quoted messages must not change the intended recipient.
async fn selected_colleague(
    state: &AppState,
    run: Uuid,
    channel: Uuid,
) -> ApiResult<Option<String>> {
    let selected: Option<String> = sqlx::query_scalar(
        "SELECT m.metadata->>'delegationRecipientId' FROM runs r
         JOIN channel_messages m ON m.id=r.user_message_id AND m.channel_id=r.channel_id
         WHERE r.id=$1 AND m.channel_id=$2 AND m.sender_kind='user'",
    )
    .bind(run)
    .bind(channel)
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    Ok(selected)
}

fn instructions(d: &EnterpriseDelegation) -> &Value {
    d.payload
        .get("instructions")
        .unwrap_or(&d.payload["raw"]["instructions"])
}

fn effective_scope(d: &EnterpriseDelegation) -> &Value {
    d.payload
        .get("narrowedScope")
        .filter(|s| !s.is_null())
        .unwrap_or(&d.origin_scope_ceiling["originScopeCeiling"])
}

// This same scope is shown before confirmation and sent to the collaboration API.
fn resolve_scope(
    p: &Proposal,
    existing: Option<&EnterpriseDelegation>,
) -> ApiResult<DelegationScope> {
    let project_id = p.project_id.map(|v| v.to_string());
    let resources = p.resources.clone().unwrap_or_default();
    let Some(d) = existing else {
        return Ok(DelegationScope {
            project_id,
            allowed_resources: resources,
            max_forward_depth: DelegationScope::UNLIMITED_FORWARD_DEPTH,
        });
    };
    let mut scope = if effective_scope(d).is_null() {
        DelegationScope::default()
    } else {
        serde_json::from_value(effective_scope(d).clone()).map_err(|_| invalid())?
    };
    if !matches!(p.action.as_str(), "narrow_accept" | "forward") {
        return Ok(scope);
    }
    if project_id.is_some() && project_id != scope.project_id
        || p.action == "narrow_accept" && resources.is_empty()
        || resources
            .iter()
            .any(|r| !scope.allowed_resources.contains(r))
    {
        return Err(invalid());
    }
    if p.action == "forward" {
        let chain = &d.origin_scope_ceiling;
        let hops = u32::try_from(chain["hopCount"].as_u64().unwrap_or(0)).map_err(|_| invalid())?;
        if !scope.permits_next_hop(hops)
            || chain["visitedUserIds"].as_array().is_some_and(|ids| {
                ids.iter()
                    .any(|id| id.as_str() == p.recipient_user_id.as_deref())
            })
        {
            return Err(invalid());
        }
    }
    if !resources.is_empty() {
        scope.allowed_resources = resources;
    }
    Ok(scope)
}

async fn current(
    state: &AppState,
    ent: &str,
    owner: &str,
    p: &Proposal,
) -> ApiResult<Option<EnterpriseDelegation>> {
    let Some(id) = p.delegation_id else {
        return Ok(None);
    };
    let d = Spec011CollabRepo::new(state.pool.clone())
        .get_delegation_by_id_or_hub(ent, &id.to_string())
        .await?
        .filter(|d| d.id == id && party(d).0 == owner && permits(d, &p.action))
        .ok_or_else(stale)?;
    Ok(Some(d))
}

pub async fn invoke(
    state: &AppState,
    bot: &Bot,
    channel: Option<Uuid>,
    run: Option<Uuid>,
    name: &str,
    args: &Value,
) -> ApiResult<Value> {
    let ent = api::require_enterprise_collab(state)?;
    let owner = &bot.owner_user_id;
    let channel = channel.ok_or_else(denied)?;
    let run = run.ok_or_else(denied)?;
    if !bot.is_primary
        || !bot.is_active()
        || bot.space_type != SpaceType::Enterprise
        || state
            .config
            .enterprise_owner_user_id
            .as_ref()
            .is_some_and(|id| id != owner)
        || Spec005BotRepo::new(state.pool.clone())
            .find_primary_dm_channel(bot.id)
            .await?
            != Some(channel)
    {
        return Err(denied());
    }
    let query = args["query"].as_str().unwrap_or("");
    if name == "FindEnterpriseColleagues" {
        let selected = selected_colleague(state, run, channel).await?;
        let lookup = selected
            .as_deref()
            .map(DirectoryLookup::Recipient)
            .unwrap_or(DirectoryLookup::Search(query));
        return Ok(json!({"colleagues":directory(state,owner,lookup).await?}));
    }
    if name == "ListEnterpriseDelegations" {
        let mut rows = Spec011CollabRepo::new(state.pool.clone())
            .list_delegations(&ent, None)
            .await?;
        rows.sort_by_key(|d| std::cmp::Reverse(d.updated_at));
        let search = query.to_lowercase();
        let items: Vec<_> = rows
            .iter()
            .filter(|d| party(d).0 == owner && title(d).to_lowercase().contains(&search))
            .filter(|d| args["delegationId"].is_null() || args["delegationId"] == json!(d.id))
            .take(25)
            .map(|d| {
                json!({
                    "delegationId":d.id, "direction":d.direction.as_str(), "counterpart":party(d).1,
                    "title":title(d), "status":d.status, "instructions":instructions(d),
                    "scope":effective_scope(d), "progress":d.payload["latestProgress"],
                    "delivery":d.payload["delivery"], "feedback":d.payload["acceptanceFeedback"]
                })
            })
            .collect();
        return Ok(json!({"delegations":items}));
    }
    let mut p: Proposal = serde_json::from_value(args.clone()).map_err(|_| invalid())?;
    if matches!(p.action.as_str(), "send" | "forward")
        && let Some(id) = selected_colleague(state, run, channel).await?
    {
        if p.recipient_user_id
            .as_ref()
            .is_some_and(|claimed| claimed != &id)
        {
            return Err(invalid());
        }
        p.recipient_user_id = Some(id);
    }
    validate(&p)?;
    let existing = current(state, &ent, owner, &p).await?;
    let scope = resolve_scope(&p, existing.as_ref())?;
    let target = match p.recipient_user_id.as_deref() {
        Some(id) => Some(
            directory(state, owner, DirectoryLookup::Recipient(id))
                .await?
                .pop()
                .ok_or_else(invalid)?,
        ),
        None => None,
    };
    if p.action == "send" {
        p.risk_level.get_or_insert("medium".into());
    }
    let draft = json!({
        "owner":owner, "enterpriseId":ent, "epoch":bot.ownership_epoch, "state":"pending",
        "proposal":p, "recipient":target, "counterpart":existing.as_ref().map(|d|party(d).1),
        "instructions":existing.as_ref().map(instructions), "scope":scope,
        "task":existing.as_ref().map(title),"version":existing.as_ref().map(|d|d.acceptance_lock_version),
        "updatedAt":existing.as_ref().map(|d|d.updated_at),
        "delivery":existing.as_ref().map(|d|&d.payload["delivery"]),
        "feedback":existing.as_ref().map(|d|&d.payload["acceptanceFeedback"])
    });
    // Serialize drafts in this DM and replace any unclaimed predecessor.
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT id FROM channels WHERE id=$1 FOR UPDATE")
        .bind(channel)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("UPDATE channel_messages SET metadata=jsonb_set(metadata,'{delegationChat,state}',to_jsonb('replaced'::text)),updated_at=now()
        WHERE channel_id=$1 AND client_id_scope='agent' AND metadata#>>'{delegationChat,state}'='pending'")
        .bind(channel).execute(&mut *tx).await?;
    let (message, _) = Spec005ChatRepo::append_agent_message_in_tx(
        &mut tx,
        channel,
        Some(bot.id),
        Some(run),
        "Enterprise delegation • review the proposed action",
        Some(&format!("delegation-draft:{}", Uuid::now_v7())),
        json!({"delegationChat":draft}),
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(
        json!({"state":"awaiting_owner_confirmation","messageId":message.id,"action":p.action,
        "instruction":"A private card is visible. Wait for the employee to confirm on that card. Nothing has been submitted."}),
    )
}

// Only a new send can define its scope. The recipient, action and project
// always come from the server's stored proposal.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DelegationDraftEdits {
    title: Option<String>,
    text: Option<String>,
    risk_level: Option<String>,
    resources: Option<Vec<String>>,
}

impl DelegationDraftEdits {
    fn apply(self, draft: &mut Value) -> ApiResult<()> {
        let mut proposal: Proposal =
            serde_json::from_value(draft["proposal"].clone()).map_err(|_| invalid())?;
        if proposal.action == "send" {
            if draft["scope"] != json!(resolve_scope(&proposal, None)?) {
                return Err(stale());
            }
            proposal.title = self.title.or(proposal.title);
            proposal.risk_level = self.risk_level.or(proposal.risk_level);
            if let Some(resources) = self.resources {
                proposal.resources =
                    Some(resources.into_iter().map(|r| r.trim().to_owned()).collect());
            }
        } else if self.title.is_some() || self.risk_level.is_some() || self.resources.is_some() {
            return Err(invalid());
        }
        if let Some(text) = self.text {
            if !matches!(
                proposal.action.as_str(),
                "send" | "reject" | "progress" | "deliver" | "forward" | "rework"
            ) {
                return Err(invalid());
            }
            proposal.text = Some(text);
        }
        validate(&proposal)?;
        if proposal.action == "send" {
            draft["scope"] = json!(resolve_scope(&proposal, None)?);
        }
        draft["proposal"] = json!(proposal);
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    confirm: bool,
    edits: Option<DelegationDraftEdits>,
}

pub async fn decide(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Decision>,
) -> ApiResult<Json<Value>> {
    let ent = api::require_enterprise_collab(&state)?;
    // Middleware verifies the signature before installing this context. A local
    // session for the same user must not be able to confirm or discard a proposal.
    if auth.source != SessionSource::HubShadow
        || extract_hub_proxy_headers(&headers)?.is_none()
        || auth.space_type != SpaceType::Enterprise
        || auth.enterprise_id.as_ref() != Some(&ent)
        || state
            .config
            .enterprise_owner_user_id
            .as_ref()
            .is_some_and(|s| s != &auth.user_id)
    {
        return Err(denied());
    }
    // A concurrent double click, old tab, ownership transfer or superseded proposal cannot write.
    let next_state = if input.confirm {
        "submitting"
    } else {
        "discarded"
    };
    if !input.confirm && input.edits.is_some() {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    let mut draft: Value = sqlx::query_scalar(
        "SELECT m.metadata->'delegationChat'
        FROM channel_messages m, bots b, channels c, channel_members cm
        WHERE m.id=$1 AND m.sender_bot_id=b.id AND m.channel_id=c.id AND c.kind='bot_dm'
        AND cm.channel_id=c.id AND cm.bot_id=b.id AND m.client_id_scope='agent' AND m.client_id LIKE 'delegation-draft:%'
        AND m.source_run_id IS NOT NULL AND m.created_at>now()-interval '30 minutes'
        AND ($4::int IS NULL OR b.ownership_epoch=$4)
        AND b.owner_user_id=$2 AND b.is_primary AND b.status='active' AND b.archived_at IS NULL
        AND b.space_type='enterprise' AND b.enterprise_lifecycle='active'
        AND m.metadata#>>'{delegationChat,owner}'=$2 AND m.metadata#>>'{delegationChat,enterpriseId}'=$3
        AND m.metadata#>>'{delegationChat,epoch}'=b.ownership_epoch::text
        AND m.metadata#>>'{delegationChat,state}'='pending' FOR UPDATE OF m FOR SHARE OF b")
        .bind(id)
        .bind(&auth.user_id)
        .bind(&ent)
        .bind(auth.actor_ownership_epoch)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(stale)?;
    // Older pending drafts serialized this field even for non-send actions.
    // Upgrade only an unsent proposal, never an existing delegation's scope.
    if let Some(proposal) = draft["proposal"].as_object_mut()
        && proposal.remove("maxForwardDepth").is_some()
        && proposal["action"] == "send"
    {
        draft["scope"]["maxForwardDepth"] = json!(DelegationScope::UNLIMITED_FORWARD_DEPTH);
    }
    if let Some(edits) = input.edits {
        edits.apply(&mut draft)?;
    }
    // Persist exactly what was approved and claim it atomically. Invalid edits
    // leave the card pending. Release the locks before making any Hub request.
    draft["state"] = json!(next_state);
    sqlx::query("UPDATE channel_messages SET metadata=jsonb_set(metadata,'{delegationChat}',$2),updated_at=now() WHERE id=$1")
        .bind(id).bind(&draft).execute(&mut *tx).await?;
    tx.commit().await?;
    if !input.confirm {
        state.wakeup.notify();
        return Ok(Json(json!({"state":"discarded"})));
    }
    let result = submit(&state, auth, &ent, id, &draft).await;
    let status = if result.is_ok() {
        "confirmed"
    } else {
        "failed"
    };
    sqlx::query("UPDATE channel_messages SET metadata=jsonb_set(metadata,'{delegationChat,state}',to_jsonb($2::text)),updated_at=now() WHERE id=$1")
        .bind(id).bind(status).execute(&state.pool).await?;
    state.wakeup.notify();
    result?;
    Ok(Json(json!({"state":status})))
}

async fn submit(
    state: &AppState,
    auth: AuthContext,
    ent: &str,
    id: Uuid,
    draft: &Value,
) -> ApiResult<()> {
    let p: Proposal = serde_json::from_value(draft["proposal"].clone()).map_err(|_| invalid())?;
    validate(&p)?;
    let d = current(state, ent, &auth.user_id, &p).await?;
    if let Some(ref d) = d
        && (draft["version"] != d.acceptance_lock_version
            || draft["updatedAt"] != json!(d.updated_at))
    {
        return Err(stale());
    }
    let scope = resolve_scope(&p, d.as_ref())?;
    if draft["scope"] != json!(scope) {
        return Err(stale());
    }
    let app = State(state.clone());
    let actor = Extension(auth);
    if p.action == "send" {
        let _ = api::create_delegation(
            app,
            actor,
            Json(api::CreateDelegationRequest {
                recipient_user_id: p.recipient_user_id.ok_or_else(invalid)?,
                recipient_member_type: None,
                title: p.title.ok_or_else(invalid)?,
                instructions: p.text.ok_or_else(invalid)?,
                risk_level: p.risk_level,
                scope_ceiling: scope,
                idempotency_key: Some(format!("chat-{id}")),
                outcome_id: None,
                work_item_id: None,
                contract_revision_id: None,
                origin_outcome_ref: None,
            }),
        )
        .await?;
        return Ok(());
    }
    let d = d.ok_or_else(stale)?;
    let path = Path(d.id.to_string());
    match p.action.as_str() {
        "accept" | "reject" | "cancel" | "narrow_accept" => {
            let _ = api::decide_delegation(
                app,
                actor,
                path,
                Json(api::DelegationDecisionRequest {
                    narrowed_scope: (p.action == "narrow_accept").then_some(scope),
                    decision: p.action,
                    executor_bot_id: None,
                    reason: p.text,
                }),
            )
            .await?;
        }
        "progress" | "deliver" => {
            let body = Json(json!({"summaryText":p.text.ok_or_else(invalid)?}));
            if p.action == "deliver" {
                let _ = api::deliver_delegation(app, actor, path, body).await?;
            } else {
                let _ = api::report_delegation_progress(app, actor, path, body).await?;
            }
        }
        "approve" | "rework" => {
            let _ = api::accept_or_rework_delegation(
                app,
                actor,
                path,
                Json(api::AcceptanceDelegationRequest {
                    decision: if p.action == "approve" {
                        "accept"
                    } else {
                        "rework"
                    }
                    .to_owned(),
                    expected_acceptance_lock_version: d.acceptance_lock_version,
                    feedback: p.text,
                }),
            )
            .await?;
        }
        "forward" => {
            let _ = api::forward_delegation(
                app,
                actor,
                path,
                Json(api::ForwardDelegationRequest {
                    next_recipient_user_id: p.recipient_user_id.ok_or_else(invalid)?,
                    claimed_origin_initiator_user_id: None,
                    claimed_origin_outcome_ref: None,
                    requested_scope: scope,
                    note: p.text,
                }),
            )
            .await?;
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

// A notification must not start a model run or expose a colleague's instructions as a user message.
pub async fn notify(state: &AppState, d: &EnterpriseDelegation, event: &str) {
    if let Err(error) = append_notice(state, d, event).await {
        tracing::warn!(?error, "Unable to post delegation notice to primary chat");
    }
}
async fn append_notice(state: &AppState, d: &EnterpriseDelegation, event: &str) -> ApiResult<()> {
    let (owner, peer) = party(d);
    let bot: Option<Uuid> = sqlx::query_scalar("SELECT id FROM bots WHERE owner_user_id=$1 AND is_primary
        AND status='active' AND space_type='enterprise' AND enterprise_lifecycle='active' AND archived_at IS NULL LIMIT 1")
        .bind(owner).fetch_optional(&state.pool).await?;
    let Some(bot) = bot else { return Ok(()) };
    let Some(channel) = Spec005BotRepo::new(state.pool.clone())
        .find_primary_dm_channel(bot)
        .await?
    else {
        return Ok(());
    };
    let meta = json!({"delegationChat": {
        "state":"notice", "task":title(d), "delegationId":d.id, "status":d.status,
        "direction":d.direction.as_str(),"counterpart":peer,"feedback":d.payload["acceptanceFeedback"],
        "scope":effective_scope(d),"instructions":instructions(d),"delivery":d.payload["delivery"],"progress":d.payload["latestProgress"]}});
    Spec005ChatRepo::new(state.pool.clone())
        .append_agent_message(
            channel,
            Some(bot),
            None,
            &format!(
                "Enterprise delegation {} • {}. Use ListEnterpriseDelegations for current details.",
                d.id, d.status
            ),
            Some(&format!("delegation-notice:{event}")),
            meta,
        )
        .await?;
    Ok(())
}
