//! Unified internal Agent tool dispatcher (`POST /api/internal/tools/call`) covering Spec 005 tools
//! with strict server-side permission boundaries, curation guardrails, place reference resolution
//! (with 3-second short retry), coordinated group tool stratification, and subagent isolation.

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::SpacePolicyGuard;
use botseat_core::bot::{
    AvatarCropInput, IdentityWriteDecision, IdentityWriteInput, MAX_AVATAR_BYTES,
    bot_avatar_url_from_preferences, evaluate_identity_write, parse_and_validate_recipe,
    resolve_bot_look,
};
use botseat_core::chat::{
    SilentReplyResult, UserFormSpec, presentation_fallback_text, resolve_and_validate_presentation,
    sanitize_silent_reply_text, validate_user_form_remap, validate_user_form_spec,
};
use botseat_core::enums::{
    BotStatus, BotTodoStatus, ChannelKind, EnterpriseLifecycle, GroupMode, GroupTaskStatus,
    MemoryScope, MemoryTier, MemoryVisibility, SpaceType,
};
use botseat_core::group::{
    DelegationAssignmentInput, GroupGoalReviewDecision, GroupGoalStatus, GroupTaskAction,
    WakePolicy, is_coordinator_only_tool, requires_group_task_claim,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::memory::{
    CurationActionDecision, MemoryCurationGuardState, check_memory_scope_access,
    validate_retire_reason,
};
use botseat_core::model_governance::{UsagePeriod, validate_tz_offset_minutes};
use botseat_core::models::Bot;
use botseat_core::subagent::{
    build_parent_tool_reminder, normalize_subagent_type, parent_only_tools_for,
};
use botseat_db::{
    AddMemoryInput, BotRepo, ModelUsageRepo, RuntimeRepo, Spec005BotRepo, Spec005CalendarRepo,
    Spec005ChatRepo, Spec005GroupRepo, Spec005MemoryRepo, Spec005RoutineRepo, Spec005SkillRepo,
    UpdateBotParams, UpdateRoutineInput,
};
use botseat_messaging::{inspect_image_for_vision, process_avatar_image};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::outcome::chat_tools::{OutcomeToolCall, execute_outcome_tool};
use crate::state::AppState;

/// Fallback private briefing when `CreateAgent` is called without `briefing`: restates the
/// profile and self-identity the creator configured for the new bot.
fn default_create_agent_briefing(created: &Bot) -> String {
    let mut lines = vec![format!(
        "你好，{}！我刚按主人的要求创建了你，下面是你的角色设定，请按它和主人协作。",
        created.name
    )];
    if let Some(title) = created.title.as_deref().filter(|s| !s.trim().is_empty()) {
        lines.push(format!("角色：{title}"));
    }
    if let Some(desc) = created
        .description
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        lines.push(format!("简介：{desc}"));
    }
    if !created.instructions.trim().is_empty() {
        lines.push(format!(
            "自我认知与工作方式：{}",
            created.instructions.trim()
        ));
    }
    lines.join("\n")
}

fn is_background_automation_origin(origin: Option<&str>) -> bool {
    matches!(
        origin,
        Some("routine" | "curation" | "automation" | "voice_digest_silent")
    )
}

/// Atomically load (or initialize from live active count), evaluate, and persist
/// `MemoryCurationGuardState` inside `runs.result_summary->'curationGuard'` under row lock (`P1-2`).
async fn evaluate_curation_guardrail<F>(
    pool: &PgPool,
    bot_id: Uuid,
    run_id: Uuid,
    op: F,
) -> ApiResult<CurationActionDecision>
where
    F: FnOnce(&mut MemoryCurationGuardState) -> CurationActionDecision,
{
    let mut tx = pool.begin().await?;
    let summary_opt: Option<Option<Value>> = sqlx::query_scalar(
        "SELECT result_summary FROM runs WHERE id = $1 AND bot_id = $2 FOR UPDATE",
    )
    .bind(run_id)
    .bind(bot_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(summary_val) = summary_opt else {
        return Err(ApiError::forbidden(
            "invalid_run_context",
            "Curation runId does not exist or does not belong to this bot",
        ));
    };

    let mut summary_obj = summary_val
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let mut guard: MemoryCurationGuardState = match summary_obj
        .get("curationGuard")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
    {
        Some(existing) => existing,
        None => {
            let active_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::bigint FROM memory_facts WHERE bot_id = $1 AND scope = 'agent' AND deleted_at IS NULL",
            )
            .bind(bot_id)
            .fetch_one(&mut *tx)
            .await?;
            MemoryCurationGuardState::new(active_count.max(0) as u32)
        }
    };

    let decision = op(&mut guard);

    summary_obj.insert(
        "curationGuard".to_owned(),
        serde_json::to_value(&guard).unwrap_or_else(|_| json!({})),
    );
    sqlx::query("UPDATE runs SET result_summary = $2, updated_at = now() WHERE id = $1")
        .bind(run_id)
        .bind(Value::Object(summary_obj))
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(decision)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalToolCallRequest {
    pub tool_name: String,
    pub bot_id: Uuid,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub run_origin: Option<String>,
    #[serde(default)]
    pub is_subagent: bool,
    pub subagent_type: Option<String>,
    #[serde(default)]
    pub is_coordinated_assigned_turn: bool,
    #[serde(default)]
    pub arguments: Value,
}

/// `POST /api/internal/tools/call` (protected by `BOTSEAT_CONTROL_TOKEN`).
pub async fn post_internal_tool_call(
    State(state): State<AppState>,
    Json(req): Json<InternalToolCallRequest>,
) -> ApiResult<Json<Value>> {
    // Bots may only be deleted manually by the owner, never through bot tool calls.
    if botseat_core::library::is_forbidden_bot_delete_tool_name(&req.tool_name) {
        return Err(ApiError::forbidden(
            "bot_delete_tool_forbidden",
            "Bots can only be deleted manually by the owner and cannot be deleted via bot tool calls",
        ));
    }

    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let bot = bot_repo
        .get_bot(req.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    // P1-1: When `runId` is supplied, resolve authoritative run & subagent context from PG17
    // and reject any request that tampers with botId, origin, channelId, isSubagent, or subagentType.
    let (
        effective_origin,
        effective_channel_id,
        effective_is_subagent,
        effective_subagent_type,
        effective_run_status,
    ) = if let Some(rid) = req.run_id {
        let runtime_repo = RuntimeRepo::new(state.pool.clone());
        let auth_run = runtime_repo
            .get_authoritative_run_context(rid)
            .await?
            .ok_or_else(|| {
                ApiError::forbidden("invalid_run_context", "Referenced runId does not exist")
            })?;
        if auth_run.bot_id != req.bot_id {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "runId does not belong to botId",
            ));
        }
        if let Some(ref claimed_origin) = req.run_origin
            && claimed_origin != &auth_run.origin
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                format!(
                    "Claimed runOrigin '{}' mismatches authoritative run origin '{}'",
                    claimed_origin, auth_run.origin
                ),
            ));
        }
        if let (Some(auth_cid), Some(claimed_cid)) = (auth_run.channel_id, req.channel_id)
            && auth_cid != claimed_cid
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Claimed channelId mismatches authoritative run channelId",
            ));
        }
        if auth_run.is_subagent && !req.is_subagent {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Subagent run cannot claim isSubagent=false",
            ));
        }
        if auth_run.is_subagent
            && let (Some(auth_st), Some(claimed_st)) = (
                auth_run.subagent_type.as_deref(),
                req.subagent_type.as_deref(),
            )
            && normalize_subagent_type(Some(auth_st)) != normalize_subagent_type(Some(claimed_st))
        {
            return Err(ApiError::forbidden(
                "run_context_mismatch",
                "Claimed subagentType mismatches authoritative subagent type",
            ));
        }
        (
            Some(auth_run.origin),
            auth_run.channel_id.or(req.channel_id),
            auth_run.is_subagent || req.is_subagent,
            auth_run.subagent_type.or(req.subagent_type.clone()),
            Some(auth_run.status),
        )
    } else {
        (
            req.run_origin.clone(),
            req.channel_id,
            req.is_subagent,
            req.subagent_type.clone(),
            None,
        )
    };

    // Hard server-side subagent tool isolation (`Spec 005` §10.2)
    if effective_is_subagent {
        let stype = normalize_subagent_type(effective_subagent_type.as_deref());
        let forbidden = parent_only_tools_for(stype);
        if stype.is_zero_tool() || forbidden.contains(&req.tool_name.as_str()) {
            return Ok(Json(json!({
                "ok": false,
                "result": format!("refused: tool '{}' is forbidden for subagent type '{}'", req.tool_name, stype.as_str()),
            })));
        }
    }

    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let channel = match effective_channel_id {
        Some(cid) => chat_repo.get_channel(cid).await?,
        None => None,
    };
    let channel_kind = channel.as_ref().map(|c| c.kind);

    match req.tool_name.as_str() {
        // --------------------------------------------------------------------
        // Bot & Channel Administration (`CreateAgent`, `UpdateAgent`, `ListAgents`,
        // `CreateChannel`, `UpdateChannel`, `DisconnectChannel`, `ListSections`, `ReactToMessage`)
        // --------------------------------------------------------------------
        "CreateAgent" => {
            if !bot.is_primary {
                return Err(ApiError::forbidden(
                    "primary_bot_required",
                    "Only the owner's primary bot can create new bots",
                ));
            }
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: CreateAgent is not allowed during background automation turns",
                })));
            }
            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if name.is_empty() || name.chars().count() > 120 {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "CreateAgent requires 'name' (1..=120 characters)",
                ));
            }
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let instructions = req
                .arguments
                .get("instructions")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let icon = req
                .arguments
                .get("icon")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let color = req
                .arguments
                .get("color")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let briefing_arg = req
                .arguments
                .get("briefing")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let (resolved_icon, resolved_color) = resolve_bot_look(name, icon, color);

            let now = Utc::now();
            let new_bot = Bot {
                id: new_uuid_v7(),
                owner_user_id: bot.owner_user_id.clone(),
                name: name.to_owned(),
                title,
                description,
                instructions,
                voice: None,
                icon: Some(resolved_icon),
                color: Some(resolved_color),
                named_by: Some("agent".to_owned()),
                is_primary: false,
                status: BotStatus::Active,
                onboarding_status: "ready".to_owned(),
                space_type: bot.space_type,
                enterprise_lifecycle: EnterpriseLifecycle::Active,
                freeze_reason: None,
                ownership_epoch: 1,
                environment_mode: "box".to_owned(),
                target_computer_id: None,
                required_isolation_rank: 0,
                default_working_directory: None,
                inference_config: None,
                drafting_policy: json!({}),
                template_recipe: None,
                notify_level: "every_message".to_owned(),
                preferences: json!({}),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };

            let (created, dm_channel_id, hub_registered) =
                crate::enterprise::create_and_register_enterprise_bot(&state, &new_bot).await?;

            // Brief the new bot privately (A2A) with its role and the owner's preferences, then
            // let it acknowledge the creator and greet the owner on its own.
            let briefing = briefing_arg.unwrap_or_else(|| default_create_agent_briefing(&created));
            let (agent_channel_id, _) = Spec005GroupRepo::new(state.pool.clone())
                .send_agent_dm_message(
                    &bot.owner_user_id,
                    bot.id,
                    created.id,
                    req.run_id,
                    &briefing,
                    &[],
                )
                .await?;
            crate::spec005::bots::enqueue_bot_introduction(
                &state,
                created.id,
                dm_channel_id,
                Some(crate::spec005::bots::BotIntroductionSource {
                    creator_bot_id: bot.id,
                    creator_name: bot.name.clone(),
                    agent_channel_id,
                    briefing,
                }),
            )
            .await?;

            let active_bots = BotRepo::new(state.pool.clone())
                .list_active_bots_by_owner(&bot.owner_user_id)
                .await?;
            let active_bot_summaries: Vec<Value> = active_bots
                .iter()
                .map(|b| {
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "title": b.title,
                        "isPrimary": b.is_primary,
                        "status": b.status.as_str(),
                        "isSelf": b.id == bot.id,
                    })
                })
                .collect();

            Ok(Json(json!({
                "ok": true,
                "bot": {
                    "id": created.id,
                    "name": created.name,
                    "title": created.title,
                    "description": created.description,
                    "icon": created.icon,
                    "color": created.color,
                    "isPrimary": created.is_primary,
                    "status": created.status.as_str(),
                },
                "dmChannelId": dm_channel_id,
                "hubRegistered": hub_registered,
                "briefingSent": true,
                "activeBotCount": active_bot_summaries.len(),
                "activeBots": active_bot_summaries,
                "result": "Bot created. Your briefing was delivered to it privately; it will reply to you and greet the owner in its own chat. Do not send a duplicate briefing. Use activeBotCount/activeBots above for the exact live list of active bots.",
            })))
        }

        "UpdateAgent" => {
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: UpdateAgent is not allowed during background automation turns",
                })));
            }
            let attempts_delete_or_archive = req
                .arguments
                .get("delete")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || req
                    .arguments
                    .get("archive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || req
                    .arguments
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| {
                        s.eq_ignore_ascii_case("archived") || s.eq_ignore_ascii_case("deleted")
                    });
            if attempts_delete_or_archive {
                return Err(ApiError::forbidden(
                    "bot_delete_tool_forbidden",
                    "Bots can only be deleted manually by the owner and cannot be deleted or archived via UpdateAgent",
                ));
            }
            let target_id = req
                .arguments
                .get("botId")
                .or_else(|| req.arguments.get("agentId"))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "botId required"))?;

            let target = bot_repo
                .get_bot(target_id)
                .await?
                .ok_or_else(|| ApiError::not_found("bot_not_found", "Target bot not found"))?;
            if target.owner_user_id != bot.owner_user_id {
                return Err(ApiError::forbidden(
                    "bot_ownership_forbidden",
                    "Cannot update a bot owned by another user",
                ));
            }
            if target.id != bot.id
                && (req.arguments.get("identity").is_some()
                    || req.arguments.get("instructions").is_some())
            {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: UpdateAgent cannot modify another bot's identity or instructions",
                })));
            }

            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(|s| Some(s.trim().to_owned()));
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(|s| Some(s.trim().to_owned()));
            let icon = req
                .arguments
                .get("icon")
                .and_then(Value::as_str)
                .map(|s| Some(s.trim().to_owned()));
            let color = req
                .arguments
                .get("color")
                .and_then(Value::as_str)
                .map(|s| Some(s.trim().to_owned()));

            let updated = bot_repo
                .update_bot(
                    target.id,
                    &UpdateBotParams {
                        name,
                        title,
                        description,
                        icon,
                        color,
                        ..Default::default()
                    },
                )
                .await?
                .ok_or_else(|| ApiError::not_found("bot_not_found", "Target bot not found"))?;
            state.wakeup.notify();

            Ok(Json(json!({
                "ok": true,
                "bot": {
                    "id": updated.id,
                    "name": updated.name,
                    "title": updated.title,
                    "description": updated.description,
                    "status": updated.status.as_str(),
                },
            })))
        }

        "ListAgents" => {
            let repo = BotRepo::new(state.pool.clone());
            let bots = repo.list_active_bots_by_owner(&bot.owner_user_id).await?;
            let items: Vec<Value> = bots
                .into_iter()
                .map(|b| {
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "title": b.title,
                        "description": b.description,
                        "isPrimary": b.is_primary,
                        "status": b.status.as_str(),
                        "isSelf": b.id == bot.id,
                    })
                })
                .collect();
            let active_count = items.len();
            Ok(Json(json!({
                "ok": true,
                "activeCount": active_count,
                "bots": items,
            })))
        }

        "CreateChannel" => {
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: CreateChannel is not allowed during background automation turns",
                })));
            }
            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if name.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "CreateChannel requires non-empty 'name'",
                ));
            }
            let description = req.arguments.get("description").and_then(Value::as_str);
            let mode: GroupMode = req
                .arguments
                .get("groupMode")
                .and_then(Value::as_str)
                .unwrap_or("relay")
                .parse()?;
            let wake_policy = match req.arguments.get("wakePolicy").and_then(Value::as_str) {
                Some(wp) => WakePolicy::parse(wp)?,
                None => WakePolicy::ChiefFirst,
            };
            let mut member_bot_ids: Vec<Uuid> = req
                .arguments
                .get("memberBotIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter_map(|s| Uuid::parse_str(s).ok())
                        .collect()
                })
                .unwrap_or_default();
            if member_bot_ids.is_empty() {
                member_bot_ids.push(bot.id);
            }
            let coordinator_bot_id = req
                .arguments
                .get("coordinatorBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let (created_ch, members) = group_repo
                .create_group_channel(
                    &bot.owner_user_id,
                    name,
                    description,
                    mode,
                    &member_bot_ids,
                    coordinator_bot_id,
                    wake_policy,
                )
                .await?;
            super::channels::enqueue_group_kickoff(
                &state,
                &created_ch,
                &members,
                Some((bot.id, bot.name.clone())),
            )
            .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "channel": {
                    "id": created_ch.id,
                    "name": created_ch.name,
                    "description": created_ch.description,
                    "groupMode": created_ch.group_mode.as_str(),
                },
                "members": members.into_iter().map(|m| json!({
                    "botId": m.bot_id,
                    "name": m.name,
                    "ordinal": m.ordinal,
                })).collect::<Vec<_>>(),
            })))
        }

        "UpdateChannel" => {
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: UpdateChannel is not allowed during background automation turns",
                })));
            }
            let target_cid = req
                .arguments
                .get("channelId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .or(effective_channel_id)
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let existing_ch = chat_repo
                .verify_channel_owner(target_cid, &bot.owner_user_id)
                .await?;
            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(|s| Some(s.trim()));
            let mut updated_ch = existing_ch;
            if (name.is_some() || description.is_some())
                && let Some(ch) = chat_repo
                    .update_channel_name_or_profile(target_cid, name, description, None)
                    .await?
            {
                updated_ch = ch;
            }
            let mut updated_members = None;
            let new_coord = req
                .arguments
                .get("coordinatorBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            if let Some(arr) = req.arguments.get("memberBotIds").and_then(Value::as_array) {
                if updated_ch.kind != ChannelKind::Group {
                    return Err(ApiError::bad_request(
                        "invalid_request",
                        "Cannot update memberBotIds on a non-group channel",
                    ));
                }
                let ids: Vec<Uuid> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|s| Uuid::parse_str(s).ok())
                    .collect();
                let group_repo = Spec005GroupRepo::new(state.pool.clone());
                let (ch, members) = group_repo
                    .update_group_members(target_cid, &bot.owner_user_id, &ids, new_coord)
                    .await?;
                updated_ch = ch;
                updated_members = Some(members);
            } else if let Some(coord_id) = new_coord {
                if updated_ch.kind != ChannelKind::Group {
                    return Err(ApiError::bad_request(
                        "invalid_request",
                        "Cannot update coordinatorBotId on a non-group channel",
                    ));
                }
                let group_repo = Spec005GroupRepo::new(state.pool.clone());
                let current_ids: Vec<Uuid> = group_repo
                    .list_channel_members(target_cid)
                    .await?
                    .into_iter()
                    .map(|m| m.bot_id)
                    .collect();
                let (ch, members) = group_repo
                    .update_group_members(
                        target_cid,
                        &bot.owner_user_id,
                        &current_ids,
                        Some(coord_id),
                    )
                    .await?;
                updated_ch = ch;
                updated_members = Some(members);
            }
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "channel": {
                    "id": updated_ch.id,
                    "name": updated_ch.name,
                    "description": updated_ch.description,
                },
                "members": updated_members.map(|ms| ms.into_iter().map(|m| json!({
                    "botId": m.bot_id,
                    "name": m.name,
                    "ordinal": m.ordinal,
                })).collect::<Vec<_>>()),
            })))
        }

        "DisconnectChannel" => {
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: DisconnectChannel is not allowed during background automation turns",
                })));
            }
            let target_cid = req
                .arguments
                .get("channelId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .or(effective_channel_id)
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let target_ch = chat_repo
                .verify_channel_owner(target_cid, &bot.owner_user_id)
                .await?;
            if target_ch.kind == ChannelKind::Group {
                let group_repo = Spec005GroupRepo::new(state.pool.clone());
                let members = group_repo.list_channel_members(target_cid).await?;
                let remaining: Vec<Uuid> = members
                    .into_iter()
                    .filter(|m| m.bot_id != bot.id)
                    .map(|m| m.bot_id)
                    .collect();
                if remaining.is_empty() {
                    let _ = chat_repo.set_channel_hidden(target_cid, true).await?;
                } else {
                    let _ = group_repo
                        .update_group_members(target_cid, &bot.owner_user_id, &remaining, None)
                        .await?;
                }
            } else {
                let _ = chat_repo.set_channel_hidden(target_cid, true).await?;
            }
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "channelId": target_cid })))
        }

        "ListSections" => {
            let active_bots = BotRepo::new(state.pool.clone())
                .list_active_bots_by_owner(&bot.owner_user_id)
                .await?;
            let todos = bot_repo.list_bot_todos(bot.id).await?;
            let channels = chat_repo
                .list_channels_for_owner(&bot.owner_user_id)
                .await?;
            let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
            let memories = mem_repo.list_bot_memories(bot.id, false, 50, 0).await?;
            let active_bot_count = active_bots.len();
            Ok(Json(json!({
                "ok": true,
                "self": {
                    "id": bot.id,
                    "name": bot.name,
                    "title": bot.title,
                    "description": bot.description,
                },
                "activeBotCount": active_bot_count,
                "bots": active_bots.into_iter().map(|b| json!({
                    "id": b.id,
                    "name": b.name,
                    "title": b.title,
                    "description": b.description,
                    "isPrimary": b.is_primary,
                })).collect::<Vec<_>>(),
                "channels": channels.into_iter().map(|c| json!({
                    "id": c.id,
                    "kind": c.kind.as_str(),
                    "name": c.name,
                    "groupMode": c.group_mode.as_str(),
                })).collect::<Vec<_>>(),
                "todoCount": todos.len(),
                "activeMemoryCount": memories.len(),
            })))
        }

        "GetTokenUsage" => {
            if !bot.is_primary {
                return Err(ApiError::forbidden(
                    "primary_bot_required",
                    "Only the owner's primary bot can query workspace token usage",
                ));
            }
            if matches!(
                effective_origin.as_deref(),
                Some("curation" | "voice_digest_silent")
            ) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: GetTokenUsage is not allowed during silent/curation background turns",
                })));
            }

            let period = UsagePeriod::parse(req.arguments.get("period").and_then(Value::as_str))?;

            if state.config.is_enterprise() {
                let view = state
                    .model_gateway
                    .hub_client
                    .fetch_employee_token_usage(&state.config, &bot.owner_user_id, period.as_str())
                    .await;
                let mut payload = serde_json::to_value(&view).unwrap_or_else(|_| json!({}));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("ok".to_owned(), json!(true));
                }
                return Ok(Json(payload));
            }

            let explicit_tz_offset = match req.arguments.get("tzOffsetMinutes") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let raw = v.as_i64().ok_or_else(|| {
                        ApiError::bad_request(
                            "invalid_usage_timezone",
                            "tzOffsetMinutes must be an integer between -840 and 840",
                        )
                    })?;
                    let offset = i32::try_from(raw).map_err(|_| {
                        ApiError::bad_request(
                            "invalid_usage_timezone",
                            "tzOffsetMinutes must be an integer between -840 and 840",
                        )
                    })?;
                    Some(validate_tz_offset_minutes(offset)?)
                }
            };

            let (tz_offset, resolved_time_zone) = match explicit_tz_offset {
                Some(offset) => (offset, None),
                None => {
                    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
                    let tz_name = cal_repo
                        .effective_owner_time_zone()
                        .await
                        .unwrap_or_else(|_| "UTC".to_owned());
                    let offset_min: i32 = sqlx::query_scalar(
                        "SELECT (EXTRACT(EPOCH FROM utc_offset)::bigint / 60)::int FROM pg_timezone_names WHERE name = $1",
                    )
                    .bind(&tz_name)
                    .fetch_optional(&state.pool)
                    .await?
                    .unwrap_or(0);
                    (
                        validate_tz_offset_minutes(offset_min).unwrap_or(0),
                        Some(tz_name),
                    )
                }
            };

            let repo = ModelUsageRepo::new(state.pool.clone());
            let space_id = state.config.effective_space_id();
            let details = repo
                .query_personal_usage_details(&space_id, period, tz_offset, Utc::now())
                .await?;
            let mut payload = serde_json::to_value(&details).unwrap_or_else(|_| json!({}));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("ok".to_owned(), json!(true));
                if let Some(tz_name) = resolved_time_zone {
                    obj.insert("timeZone".to_owned(), json!(tz_name));
                }
            }
            Ok(Json(payload))
        }

        "ReactToMessage" => {
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: ReactToMessage is not allowed during background automation turns",
                })));
            }
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let _ = chat_repo
                .verify_channel_owner(cid, &bot.owner_user_id)
                .await?;
            let message_id = req
                .arguments
                .get("messageId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "messageId required"))?;
            let emoji = req
                .arguments
                .get("emoji")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "emoji required"))?;
            let msg = chat_repo
                .get_message(message_id)
                .await?
                .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
            if msg.channel_id != cid {
                return Err(ApiError::forbidden(
                    "message_channel_mismatch",
                    "Message does not belong to the active channel",
                ));
            }
            let updated = chat_repo
                .toggle_reaction(message_id, &format!("bot:{}", bot.id), emoji, false)
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "messageId": message_id,
                "emoji": emoji,
                "updated": updated.is_some(),
            })))
        }

        // --------------------------------------------------------------------
        // Regular Chat Outcome Tools (`TrackOutcome`, `CloseOutcome`, `CreateTodo`, `SuggestTodo`)
        // --------------------------------------------------------------------
        "TrackOutcome" => {
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "title required"))?
                .to_owned();
            let summary = req
                .arguments
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let out = execute_outcome_tool(
                &state,
                &bot.owner_user_id,
                state.config.space_env.enterprise_id.as_deref(),
                OutcomeToolCall::TrackOutcome {
                    bot_id: bot.id,
                    channel_id: effective_channel_id,
                    title,
                    summary,
                },
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": out })))
        }

        "CloseOutcome" => {
            let outcome_id = req
                .arguments
                .get("outcomeId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "outcomeId required"))?;
            let close_summary = req
                .arguments
                .get("closeSummary")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let out = execute_outcome_tool(
                &state,
                &bot.owner_user_id,
                state.config.space_env.enterprise_id.as_deref(),
                OutcomeToolCall::CloseOutcome {
                    outcome_id,
                    close_summary,
                },
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": out })))
        }

        "CreateTodo" => {
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "title required"))?
                .to_owned();
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut owner_message_id = req
                .arguments
                .get("ownerMessageId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            if owner_message_id.is_none()
                && let Some(rid) = req.run_id
            {
                owner_message_id = sqlx::query_scalar::<_, Option<Uuid>>(
                    "SELECT user_message_id FROM runs WHERE id = $1",
                )
                .bind(rid)
                .fetch_optional(&state.pool)
                .await?
                .flatten();
            }
            let due_at = req
                .arguments
                .get("dueAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let urgency = req
                .arguments
                .get("urgency")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let fallback_to_suggested = req
                .arguments
                .get("fallbackToSuggested")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let out = execute_outcome_tool(
                &state,
                &bot.owner_user_id,
                state.config.space_env.enterprise_id.as_deref(),
                OutcomeToolCall::CreateTodo {
                    title,
                    description,
                    bot_id: Some(bot.id),
                    channel_id: cid,
                    owner_message_id,
                    due_at,
                    urgency,
                    fallback_to_suggested,
                },
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": out })))
        }

        "SuggestTodo" => {
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "title required"))?
                .to_owned();
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let due_at = req
                .arguments
                .get("dueAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let urgency = req
                .arguments
                .get("urgency")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let out = execute_outcome_tool(
                &state,
                &bot.owner_user_id,
                state.config.space_env.enterprise_id.as_deref(),
                OutcomeToolCall::SuggestTodo {
                    title,
                    description,
                    bot_id: Some(bot.id),
                    routine_id: None,
                    source_kind: Some("chat".to_owned()),
                    due_at,
                    urgency,
                },
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": out })))
        }

        // --------------------------------------------------------------------
        // Identity & Profile (`UpdateProfile`)
        // --------------------------------------------------------------------
        "UpdateProfile" => {
            let mut results = Vec::new();
            let identity = req.arguments.get("identity").and_then(Value::as_str);
            let identity_append = req.arguments.get("identity_append").and_then(Value::as_str);

            if identity.is_some() || identity_append.is_some() {
                let decision = evaluate_identity_write(&IdentityWriteInput {
                    is_owner_api: false,
                    run_origin: effective_origin.as_deref(),
                    channel_kind,
                    is_subagent: effective_is_subagent,
                    current_identity: &bot.instructions,
                    identity,
                    identity_append,
                });
                match decision {
                    IdentityWriteDecision::Allowed {
                        new_content,
                        changed,
                    } => {
                        if changed {
                            let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
                            let rev = mem_repo
                                .set_identity(
                                    bot.id,
                                    &new_content,
                                    "agent",
                                    req.run_id,
                                    None,
                                    None,
                                    effective_channel_id,
                                )
                                .await?;
                            state.wakeup.notify();
                            results.push(format!("identity updated (revision {})", rev.id));
                        } else {
                            results.push("identity unchanged".to_owned());
                        }
                    }
                    IdentityWriteDecision::Refused(reason) => {
                        results.push(format!("refused: {reason}"));
                    }
                }
            }

            // Other profile fields succeed independently even if identity write was refused (`Spec 005` §2.2)
            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            if name.is_some() || description.is_some() {
                let _ = bot_repo
                    .update_bot(
                        bot.id,
                        &UpdateBotParams {
                            name,
                            description,
                            ..Default::default()
                        },
                    )
                    .await?;
                state.wakeup.notify();
                results.push("profile fields updated".to_owned());
            }

            Ok(Json(json!({
                "ok": true,
                "result": results.join("; "),
            })))
        }

        // --------------------------------------------------------------------
        // Custom Photo Avatar (`UpdateAvatar`)
        // --------------------------------------------------------------------
        "UpdateAvatar" => {
            if effective_is_subagent {
                return Err(ApiError::forbidden(
                    "subagent_forbidden",
                    "Subagents cannot modify bot avatars",
                ));
            }
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Err(ApiError::forbidden(
                    "background_automation_forbidden",
                    "UpdateAvatar is only permitted during foreground user turns",
                ));
            }
            let action = req
                .arguments
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_tool_args",
                        "UpdateAvatar requires 'action' ('inspect', 'set', or 'clear')",
                    )
                })?;

            // Target defaults to the calling bot; optional `botId` may target a sibling bot owned
            // by the same user.
            let target_bot = if let Some(raw_bid) = req
                .arguments
                .get("botId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let target_id = Uuid::parse_str(raw_bid)
                    .map_err(|_| ApiError::bad_request("invalid_bot_id", "Invalid target botId"))?;
                let found = bot_repo
                    .get_bot(target_id)
                    .await?
                    .ok_or_else(|| ApiError::not_found("bot_not_found", "Target bot not found"))?;
                if found.owner_user_id != bot.owner_user_id {
                    return Err(ApiError::forbidden(
                        "cross_owner_bot_forbidden",
                        "Cannot update avatar of a bot owned by another user",
                    ));
                }
                found
            } else {
                bot.clone()
            };
            if target_bot.status != BotStatus::Active {
                return Err(ApiError::conflict(
                    "bot_inactive",
                    "Cannot update the avatar for an inactive bot",
                ));
            }

            if action == "clear" {
                let has_custom = target_bot
                    .preferences
                    .get("avatarAssetSha256")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if !has_custom {
                    return Ok(Json(json!({
                        "ok": true,
                        "result": {
                            "target": "avatar",
                            "action": "clear",
                            "botId": target_bot.id,
                            "cleared": false,
                            "refused": "Bot already uses the default robot avatar."
                        }
                    })));
                }
                let mut prefs = target_bot
                    .preferences
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                prefs.remove("avatarAssetSha256");
                prefs.remove("avatarMimeType");
                let _ = bot_repo
                    .update_bot(
                        target_bot.id,
                        &UpdateBotParams {
                            preferences: Some(Value::Object(prefs)),
                            ..Default::default()
                        },
                    )
                    .await?;
                state.wakeup.notify();
                return Ok(Json(json!({
                    "ok": true,
                    "result": {
                        "target": "avatar",
                        "action": "clear",
                        "botId": target_bot.id,
                        "cleared": true,
                        "avatarUrl": Value::Null,
                    }
                })));
            }

            if action != "inspect" && action != "set" {
                return Err(ApiError::bad_request(
                    "invalid_tool_args",
                    format!("Unsupported UpdateAvatar action '{action}'"),
                ));
            }

            // Load candidate image bytes from `imageBase64` (supplied by worker from sandbox/URL)
            // or `assetSha256` (chat attachment stored in `state.assets`).
            let raw_bytes: Vec<u8> = if let Some(b64) = req
                .arguments
                .get("imageBase64")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let decoded = B64.decode(b64).map_err(|e| {
                    ApiError::bad_request(
                        "invalid_avatar",
                        format!("Invalid base64 image payload: {e}"),
                    )
                })?;
                if decoded.is_empty() || decoded.len() > MAX_AVATAR_BYTES {
                    return Err(ApiError::bad_request(
                        "invalid_avatar",
                        "Avatar image must be non-empty and under 5 MiB",
                    ));
                }
                decoded
            } else if let Some(sha) = req
                .arguments
                .get("assetSha256")
                .or_else(|| req.arguments.get("asset_sha256"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(ApiError::bad_request(
                        "invalid_asset_sha256",
                        "assetSha256 must be a 64-character hex string",
                    ));
                }
                let blob_path = state.assets.blob_path(sha);
                let data = tokio::fs::read(&blob_path).await.map_err(|_| {
                    ApiError::not_found("asset_not_found", format!("Image asset '{sha}' not found"))
                })?;
                if data.is_empty() || data.len() > MAX_AVATAR_BYTES {
                    return Err(ApiError::bad_request(
                        "invalid_avatar",
                        "Avatar image must be non-empty and under 5 MiB",
                    ));
                }
                data
            } else {
                return Err(ApiError::bad_request(
                    "invalid_tool_args",
                    "UpdateAvatar requires an image source ('path', 'url', 'assetSha256', or 'imageBase64')",
                ));
            };

            if action == "inspect" {
                let info = inspect_image_for_vision(&raw_bytes)?;
                let mut res = json!({
                    "target": "avatar",
                    "action": "inspect",
                    "botId": target_bot.id,
                    "mimeType": info.mime_type,
                    "width": info.width,
                    "height": info.height,
                    "bytes": info.byte_len,
                    "hint": "Inspect the attached image, locate the person's head/face or upper body (or main subject), then call UpdateAvatar(action='set') with a normalized 0.0-1.0 crop box { x, y, width, height } around that region."
                });
                if let Some(preview) = info.preview_image {
                    res["previewBase64"] = json!(preview.data_base64);
                    res["previewMimeType"] = json!(preview.mime_type);
                }
                return Ok(Json(json!({ "ok": true, "result": res })));
            }

            let crop: Option<AvatarCropInput> = match req.arguments.get("crop") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    serde_json::from_value::<AvatarCropInput>(v.clone()).map_err(|e| {
                        ApiError::bad_request(
                            "invalid_crop",
                            format!("Invalid 'crop' object (expected x, y, width, height): {e}"),
                        )
                    })?,
                ),
            };

            let processed = process_avatar_image(&raw_bytes, crop)?;
            let filename = format!("bot-avatar.{}", processed.extension);
            let byte_len = processed.bytes.len();
            let stream =
                futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from(processed.bytes))]);
            let stored = state
                .assets
                .store_stream(&state.pool, stream, &processed.mime_type, Some(&filename))
                .await?;

            let mut prefs = target_bot
                .preferences
                .as_object()
                .cloned()
                .unwrap_or_default();
            prefs.insert("avatarAssetSha256".to_owned(), json!(stored.sha256));
            prefs.insert(
                "avatarMimeType".to_owned(),
                json!(processed.mime_type.clone()),
            );
            let updated_prefs = Value::Object(prefs);
            let avatar_url = bot_avatar_url_from_preferences(target_bot.id, &updated_prefs);

            let _ = bot_repo
                .update_bot(
                    target_bot.id,
                    &UpdateBotParams {
                        preferences: Some(updated_prefs),
                        ..Default::default()
                    },
                )
                .await?;
            state.wakeup.notify();

            let mut res = json!({
                "target": "avatar",
                "action": "set",
                "botId": target_bot.id,
                "updated": true,
                "sha256": stored.sha256,
                "avatarUrl": avatar_url,
                "mimeType": processed.mime_type,
                "width": processed.width,
                "height": processed.height,
                "originalWidth": processed.original_width,
                "originalHeight": processed.original_height,
                "cropped": processed.cropped,
                "bytes": byte_len,
            });
            if let Some(rect) = processed.crop_rect {
                res["cropRect"] = json!(rect);
            }
            if let Some(preview) = processed.preview_image {
                res["previewBase64"] = json!(preview.data_base64);
                res["previewMimeType"] = json!(preview.mime_type);
            }
            Ok(Json(json!({ "ok": true, "result": res })))
        }

        // --------------------------------------------------------------------
        // Memory Tools (`RecallMemory`, `UpdateMemory`, `RetireMemory`, `ListMemory`)
        // --------------------------------------------------------------------
        "RecallMemory" => {
            let scope_str = req
                .arguments
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("agent");
            let scope: MemoryScope = scope_str.parse()?;
            if let Err(err) =
                check_memory_scope_access(scope, channel_kind, false, effective_is_subagent)
            {
                return Ok(Json(json!({
                    "ok": false,
                    "result": format!("refused: {}", err.message()),
                })));
            }
            let query = req
                .arguments
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let include_history = req
                .arguments
                .get("includeHistory")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = req
                .arguments
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20) as usize;
            let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
            let facts = mem_repo
                .recall_memories(
                    if scope == MemoryScope::Agent {
                        Some(bot.id)
                    } else {
                        None
                    },
                    &bot.owner_user_id,
                    scope,
                    query,
                    include_history,
                    limit,
                )
                .await?;
            let formatted: Vec<Value> = facts
                .into_iter()
                .map(|f| {
                    json!({
                        "id": f.id,
                        "logicalId": f.logical_id,
                        "tier": f.tier.as_str(),
                        "fact": f.fact,
                        "origin": f.origin,
                        "status": if f.deleted_at.is_some() { "retired_or_replaced" } else { "active" },
                    })
                })
                .collect();
            Ok(Json(json!({ "ok": true, "memories": formatted })))
        }

        "ListMemory" => {
            if effective_is_subagent {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: subagents cannot call ListMemory",
                })));
            }
            let limit = req
                .arguments
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50) as usize;
            let offset = req
                .arguments
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            if offset >= 1_000 {
                return Ok(Json(
                    json!({ "ok": true, "memories": [], "hasMore": false }),
                ));
            }
            let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
            let facts = mem_repo.list_memory_page(bot.id, limit, offset).await?;
            let has_more = facts.len() == limit.clamp(1, 50) && offset + facts.len() < 1_000;
            Ok(Json(json!({
                "ok": true,
                "memories": facts,
                "hasMore": has_more,
            })))
        }

        "RetireMemory" => {
            if effective_is_subagent {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: subagents cannot call RetireMemory",
                })));
            }
            let scope_str = req
                .arguments
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("agent");
            if scope_str != "agent" {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: RetireMemory can only retire agent-scoped facts, never user memory",
                })));
            }
            let fact_ref = req
                .arguments
                .get("id")
                .or_else(|| req.arguments.get("logicalId"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let reason_raw = req
                .arguments
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let reason = match validate_retire_reason(reason_raw) {
                Ok(r) => r,
                Err(e) => {
                    return Ok(Json(json!({
                        "ok": false,
                        "result": format!("refused: {}", e.message()),
                    })));
                }
            };

            let is_curation = effective_origin.as_deref() == Some("curation");
            let mem_repo = Spec005MemoryRepo::new(state.pool.clone());

            if is_curation {
                let run_id = req.run_id.ok_or_else(|| {
                    ApiError::forbidden(
                        "curation_run_id_required",
                        "Daily curation tool calls require an authoritative runId",
                    )
                })?;
                // Lookup target fact first so nonexistent refs don't consume budget
                let maybe_uuid = Uuid::parse_str(fact_ref).ok();
                let origin_row: Option<String> = sqlx::query_scalar(
                    r#"
                    SELECT origin
                    FROM memory_facts
                    WHERE bot_id = $1 AND scope = 'agent' AND deleted_at IS NULL
                      AND ($2::uuid IS NOT NULL AND id = $2 OR logical_id = $3)
                    LIMIT 1
                    "#,
                )
                .bind(bot.id)
                .bind(maybe_uuid)
                .bind(fact_ref)
                .fetch_optional(&state.pool)
                .await?;
                let Some(fact_origin) = origin_row else {
                    return Err(ApiError::not_found(
                        "memory_fact_not_found",
                        "Active memory fact not found",
                    ));
                };

                // Enforce live server-side `MemoryCurationGuardState` (`P1-2`):
                // forbids owner facts & caps retire count at `clamp(floor(total * 0.20), 3, 30)`
                match evaluate_curation_guardrail(&state.pool, bot.id, run_id, |g| {
                    g.try_retire(&fact_origin)
                })
                .await?
                {
                    CurationActionDecision::Allowed => {}
                    CurationActionDecision::Refused {
                        reason,
                        mark_partial,
                    } => {
                        return Ok(Json(json!({
                            "ok": false,
                            "hitGuardrail": mark_partial,
                            "result": format!("refused: {reason}"),
                        })));
                    }
                }
            }

            let source = if is_curation { "curation" } else { "tool" };
            let (retired, snap_id) = mem_repo
                .retire_memory_fact(bot.id, fact_ref, &reason, source, req.run_id, None)
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "retiredId": retired.id,
                "logicalId": retired.logical_id,
                "snapshotId": snap_id,
            })))
        }

        "UpdateMemory" => {
            let action = req
                .arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("add");
            let scope_str = req
                .arguments
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("agent");
            let scope: MemoryScope = scope_str.parse()?;
            if let Err(err) =
                check_memory_scope_access(scope, channel_kind, true, effective_is_subagent)
            {
                return Ok(Json(json!({
                    "ok": false,
                    "result": format!("refused: {}", err.message()),
                })));
            }
            let is_curation = effective_origin.as_deref() == Some("curation");
            if is_curation {
                if scope != MemoryScope::Agent {
                    return Ok(Json(json!({
                        "ok": false,
                        "result": "refused: daily curation can only update agent-scoped memory",
                    })));
                }
                let run_id = req.run_id.ok_or_else(|| {
                    ApiError::forbidden(
                        "curation_run_id_required",
                        "Daily curation tool calls require an authoritative runId",
                    )
                })?;
                // Enforce live server-side `MemoryCurationGuardState` (`P1-2`):
                // forbids `forget`/`replace` and caps new facts at 10 per run
                match evaluate_curation_guardrail(&state.pool, bot.id, run_id, |g| {
                    g.try_update_memory(action)
                })
                .await?
                {
                    CurationActionDecision::Allowed => {}
                    CurationActionDecision::Refused {
                        reason,
                        mark_partial,
                    } => {
                        return Ok(Json(json!({
                            "ok": false,
                            "hitGuardrail": mark_partial,
                            "result": format!("refused: {reason}"),
                        })));
                    }
                }
            }

            let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
            let source = if is_curation { "curation" } else { "tool" };
            let normalized_action = match action {
                "write" => "add",
                other => other,
            };
            let parse_tier = |raw: Option<&str>| -> Result<MemoryTier, botseat_core::CoreError> {
                match raw.unwrap_or("profile") {
                    "journal" => Ok(MemoryTier::Log),
                    "permanent" => Ok(MemoryTier::Profile),
                    other => other.parse(),
                }
            };
            let reason = req
                .arguments
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(200).collect::<String>());
            match normalized_action {
                "forget" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("logicalId"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let erased = mem_repo
                        .forget_memory_fact(bot.id, target, source, req.run_id, None)
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "erasedLogicalId": erased })))
                }
                "replace" => {
                    let fact_text = req
                        .arguments
                        .get("fact")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_memory_fact",
                                "UpdateMemory(replace) requires a non-empty fact",
                            )
                        })?;
                    let new_tier = req
                        .arguments
                        .get("tier")
                        .and_then(Value::as_str)
                        .map(|raw| parse_tier(Some(raw)))
                        .transpose()?;
                    if scope == MemoryScope::Agent {
                        let target = req
                            .arguments
                            .get("id")
                            .or_else(|| req.arguments.get("logicalId"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                ApiError::bad_request(
                                    "missing_target_fact",
                                    "UpdateMemory(replace) requires id or logicalId",
                                )
                            })?;
                        let fact_id = mem_repo
                            .find_active_fact_id(bot.id, target)
                            .await?
                            .ok_or_else(|| {
                                ApiError::not_found(
                                    "memory_fact_not_found",
                                    "Active memory fact not found for replacement",
                                )
                            })?;
                        let (fact, snap_id) = mem_repo
                            .update_memory_fact(
                                bot.id,
                                fact_id,
                                fact_text,
                                new_tier,
                                None,
                                source,
                                req.run_id,
                                None,
                                reason.as_deref(),
                            )
                            .await?;
                        state.wakeup.notify();
                        Ok(Json(json!({
                            "ok": true,
                            "replaced": true,
                            "memory": fact,
                            "snapshotId": snap_id,
                        })))
                    } else {
                        let tier = new_tier.unwrap_or(MemoryTier::Profile);
                        let vis: MemoryVisibility = req
                            .arguments
                            .get("visibilityClass")
                            .and_then(Value::as_str)
                            .unwrap_or("personal_private")
                            .parse()?;
                        let (fact, dup, snap_id) = mem_repo
                            .add_memory_fact(&AddMemoryInput {
                                bot_id: None,
                                owner_user_id: bot.owner_user_id.clone(),
                                scope,
                                tier,
                                visibility_class: vis,
                                fact: fact_text.to_owned(),
                                logical_id: req
                                    .arguments
                                    .get("logicalId")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                importance: 0.5,
                                origin: source.to_owned(),
                                source: source.to_owned(),
                                run_id: req.run_id,
                                actor_user_id: None,
                                ownership_epoch: bot.ownership_epoch,
                                reason,
                            })
                            .await?;
                        state.wakeup.notify();
                        Ok(Json(json!({
                            "ok": true,
                            "replaced": true,
                            "memory": fact,
                            "duplicate": dup,
                            "snapshotId": snap_id,
                        })))
                    }
                }
                _ => {
                    let fact_text = req
                        .arguments
                        .get("fact")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_memory_fact",
                                "UpdateMemory requires a non-empty fact",
                            )
                        })?;
                    let tier = parse_tier(req.arguments.get("tier").and_then(Value::as_str))?;
                    let vis: MemoryVisibility = req
                        .arguments
                        .get("visibilityClass")
                        .and_then(Value::as_str)
                        .unwrap_or("personal_private")
                        .parse()?;
                    let (fact, dup, snap_id) = mem_repo
                        .add_memory_fact(&AddMemoryInput {
                            bot_id: if scope == MemoryScope::Agent {
                                Some(bot.id)
                            } else {
                                None
                            },
                            owner_user_id: bot.owner_user_id.clone(),
                            scope,
                            tier,
                            visibility_class: vis,
                            fact: fact_text.to_owned(),
                            logical_id: req
                                .arguments
                                .get("logicalId")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            importance: 0.5,
                            origin: source.to_owned(),
                            source: source.to_owned(),
                            run_id: req.run_id,
                            actor_user_id: None,
                            ownership_epoch: bot.ownership_epoch,
                            reason,
                        })
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "memory": fact,
                        "duplicate": dup,
                        "snapshotId": snap_id,
                    })))
                }
            }
        }

        // --------------------------------------------------------------------
        // Bot Internal Todos (`TodoWrite` -> `09 bot_todo_items`)
        // --------------------------------------------------------------------
        "TodoWrite" => {
            let raw_items = req
                .arguments
                .get("todos")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut parsed = Vec::with_capacity(raw_items.len());
            for (idx, item) in raw_items.iter().enumerate() {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("todo-{}", idx + 1));
                let content = item
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let status: BotTodoStatus = item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("pending")
                    .parse()?;
                parsed.push((id, content, status));
            }
            let saved = bot_repo.replace_bot_todos(bot.id, &parsed).await?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "todos": saved })))
        }

        // --------------------------------------------------------------------
        // Skills & Routines (`UpdateSkill`, `UpdateRoutine`)
        // --------------------------------------------------------------------
        "UpdateSkill" => {
            let slug = req
                .arguments
                .get("slug")
                .or_else(|| req.arguments.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(slug);
            let body = req
                .arguments
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let shared = req
                .arguments
                .get("shared")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let skill_repo = Spec005SkillRepo::new(state.pool.clone());
            let skill = skill_repo
                .create_skill(
                    if shared { None } else { Some(bot.id) },
                    slug,
                    name,
                    req.arguments.get("description").and_then(Value::as_str),
                    &json!({}),
                    body,
                    None,
                )
                .await?;
            Ok(Json(json!({ "ok": true, "skill": skill })))
        }

        "UpdateRoutine" => {
            if req.arguments.get("model").is_some() && bot.space_type == SpaceType::Enterprise {
                let ctx = botseat_core::SpaceContext::enterprise(
                    "",
                    bot.owner_user_id.clone(),
                    botseat_core::SpacePolicyState::Active,
                );
                SpacePolicyGuard::check_model_config_write(&ctx)?;
            }
            let routine_id = req
                .arguments
                .get("routineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "routineId required"))?;
            let r_repo = Spec005RoutineRepo::new(state.pool.clone());
            let updated = r_repo
                .update_routine(
                    routine_id,
                    &UpdateRoutineInput {
                        name: req
                            .arguments
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        prompt: req
                            .arguments
                            .get("prompt")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        ..Default::default()
                    },
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "routine": updated })))
        }

        // --------------------------------------------------------------------
        // Messaging, Direct-Text Preview, Cards & Place References (`FP-030`..`FP-032`)
        // --------------------------------------------------------------------
        "PublishReplyPreview" => {
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let assistant_id = req
                .arguments
                .get("assistantId")
                .and_then(Value::as_str)
                .unwrap_or("turn");
            let retract = req
                .arguments
                .get("retract")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reason = req.arguments.get("reason").and_then(Value::as_str);
            if retract {
                let snap =
                    state
                        .spec005
                        .reply_preview
                        .retract(cid, bot.id, Some(assistant_id), reason);
                return Ok(Json(json!({ "ok": true, "preview": snap })));
            }
            // Drop late in-flight deltas from runs already cancelled/finished (e.g. after clear-history or stop).
            if let Some(status) = effective_run_status.as_deref()
                && !matches!(status, "queued" | "running")
            {
                return Ok(Json(json!({
                    "ok": true,
                    "heldBack": true,
                    "preview": Value::Null,
                })));
            }
            if !crate::settings::features::is_stream_bot_replies_enabled(&state.pool).await {
                return Ok(Json(json!({
                    "ok": true,
                    "heldBack": true,
                    "preview": Value::Null,
                })));
            }
            let text = req
                .arguments
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let snap = state
                .spec005
                .reply_preview
                .publish_delta(cid, bot.id, assistant_id, text);
            Ok(Json(json!({
                "ok": true,
                "heldBack": snap.is_none(),
                "preview": snap,
            })))
        }

        "SendToUser" | "SendRichMessageToUser" => {
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let ch = channel
                .ok_or_else(|| ApiError::not_found("channel_not_found", "Channel not found"))?;
            let msg_type = req
                .arguments
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("text");
            let client_id = req.arguments.get("clientId").and_then(Value::as_str);

            match msg_type {
                "file" | "desktop_job" => {
                    if effective_is_subagent
                        || is_background_automation_origin(effective_origin.as_deref())
                    {
                        return Err(ApiError::forbidden(
                            "foreground_required",
                            "File delivery requires a foreground chat",
                        ));
                    }
                    super::delivery::send(&state, &bot, &ch, req.run_id, &req.arguments).await
                }
                "secret" => {
                    let secret_name = req
                        .arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("SECRET_VALUE");
                    let prompt = req
                        .arguments
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("Please enter secret credential");
                    let (msg, dup) = chat_repo
                        .append_agent_message(
                            cid,
                            Some(bot.id),
                            req.run_id,
                            prompt,
                            client_id,
                            json!({
                                "type": "secret",
                                "secretRequest": {
                                    "name": secret_name,
                                    "prompt": prompt,
                                }
                            }),
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "message": msg,
                        "duplicate": dup,
                    })))
                }
                "question" => {
                    let prompt = req
                        .arguments
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let options = req
                        .arguments
                        .get("options")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let multi_select = req
                        .arguments
                        .get("multiSelect")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let root_message_id = req
                        .arguments
                        .get("rootMessageId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok());
                    let (msg, superseded) = chat_repo
                        .publish_question_card_atomic(
                            cid,
                            Some(bot.id),
                            req.run_id,
                            root_message_id,
                            prompt,
                            &options,
                            multi_select,
                            client_id,
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "message": msg,
                        "supersededQuestionIds": superseded,
                    })))
                }
                "presentation" => {
                    // Resolve references against 24h plugin index with ~3s short retry (`Spec 005` §7.2)
                    let payload_val = req.arguments.get("presentation").unwrap_or(&req.arguments);
                    let mut last_err = None;
                    let mut resolved_opt = None;
                    for attempt in 0..6 {
                        let idx = chat_repo.lookup_recent_place_references(bot.id).await?;
                        match resolve_and_validate_presentation(ch.kind, payload_val, &idx) {
                            Ok(resolved) => {
                                resolved_opt = Some(resolved);
                                break;
                            }
                            Err(err)
                                if err.code() == "presentation_reference_unresolved"
                                    && attempt < 5 =>
                            {
                                last_err = Some(err);
                                tokio::time::sleep(Duration::from_millis(500)).await;
                            }
                            Err(err) => {
                                return Err(ApiError::from(err));
                            }
                        }
                    }
                    let resolved = match resolved_opt {
                        Some(r) => r,
                        None => return Err(ApiError::from(last_err.unwrap())),
                    };
                    let fallback = presentation_fallback_text(&resolved);
                    let (msg, dup) = chat_repo
                        .append_agent_message(
                            cid,
                            Some(bot.id),
                            req.run_id,
                            &fallback,
                            client_id,
                            json!({
                                "type": "presentation",
                                "presentation": resolved,
                            }),
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "message": msg,
                        "duplicate": dup,
                        "fallbackText": fallback,
                    })))
                }
                _ => {
                    let raw_content = req
                        .arguments
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    // Apply silent-reply sanitization (`FP-030`)
                    match sanitize_silent_reply_text(raw_content) {
                        SilentReplyResult::Suppressed => {
                            let run_key = req.run_id.map(|r| r.to_string());
                            let _ = state.spec005.reply_preview.retract(
                                cid,
                                bot.id,
                                run_key.as_deref().or(client_id),
                                Some("silent"),
                            );
                            Ok(Json(json!({
                                "ok": true,
                                "suppressed": true,
                            })))
                        }
                        SilentReplyResult::Deliver(clean) => {
                            let mut meta = req
                                .arguments
                                .get("metadata")
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            // In coordinated groups, ordinary bot replies are `visible` only and NEVER auto-wake others
                            if ch.kind == ChannelKind::Group
                                && ch.group_mode == GroupMode::Coordinated
                            {
                                meta.insert("coordinationVisibility".to_owned(), json!("visible"));
                            }
                            let (msg, dup) = chat_repo
                                .append_agent_message(
                                    cid,
                                    Some(bot.id),
                                    req.run_id,
                                    &clean,
                                    client_id,
                                    Value::Object(meta),
                                )
                                .await?;
                            let run_key = req.run_id.map(|r| r.to_string());
                            let _ = state.spec005.reply_preview.retract(
                                cid,
                                bot.id,
                                run_key.as_deref().or(client_id),
                                Some("delivered"),
                            );
                            state.wakeup.notify();
                            Ok(Json(json!({
                                "ok": true,
                                "suppressed": false,
                                "duplicate": dup,
                                "message": msg,
                            })))
                        }
                    }
                }
            }
        }

        "RequestUserForm" => {
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let spec: UserFormSpec =
                serde_json::from_value(req.arguments.clone()).map_err(|e| {
                    ApiError::bad_request(
                        "user_form_invalid",
                        format!("Invalid user form spec: {e}"),
                    )
                })?;
            validate_user_form_spec(&spec)?;
            let fallback = format!("Form request: {} — {}", spec.title, spec.instruction);
            let (msg, _) = chat_repo
                .append_agent_message(
                    cid,
                    Some(bot.id),
                    req.run_id,
                    &fallback,
                    None,
                    json!({
                        "type": "user-form",
                        "userForm": spec,
                    }),
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "message": msg })))
        }

        "RecordUserFormRemap" => {
            let remaps = validate_user_form_remap(&req.arguments)?;
            Ok(Json(json!({ "ok": true, "remaps": remaps })))
        }

        "CreateBotShareJson" => {
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let raw_recipe = req.arguments.get("recipe").unwrap_or(&req.arguments);
            let validated = parse_and_validate_recipe(raw_recipe, bot.space_type)?;
            let fallback = format!("Shared Bot Role Template: {}", validated.profile.name);
            let (msg, _) = chat_repo
                .append_agent_message(
                    cid,
                    Some(bot.id),
                    req.run_id,
                    &fallback,
                    None,
                    json!({
                        "type": "bot-template",
                        "botTemplateRecipe": validated,
                    }),
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(
                json!({ "ok": true, "message": msg, "recipe": validated }),
            ))
        }

        "ReadProcessSecrets" => {
            let owner_key = format!("user:{}", bot.owner_user_id);
            let secrets = chat_repo
                .read_process_secrets(&state.config.auth_secret, &owner_key, Some(bot.id))
                .await?;
            // Return count and names only for audit, plus runtime env map (caller injects directly into subprocess env, never logs)
            Ok(Json(json!({
                "ok": true,
                "env": secrets,
            })))
        }

        "SendToAgent" => {
            let to_bot_id = req
                .arguments
                .get("toBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "toBotId required"))?;
            let content = req
                .arguments
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let workspace_refs: Vec<String> = req
                .arguments
                .get("workspaceRefs")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let (ch_id, msg_id) = group_repo
                .send_agent_dm_message(
                    &bot.owner_user_id,
                    bot.id,
                    to_bot_id,
                    req.run_id,
                    content,
                    &workspace_refs,
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "channelId": ch_id,
                "messageId": msg_id,
            })))
        }

        "WakeParent" => {
            let rid = req
                .run_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "runId required"))?;
            if effective_origin.as_deref() == Some("curation") {
                match evaluate_curation_guardrail(&state.pool, bot.id, rid, |g| g.try_wake_parent())
                    .await?
                {
                    CurationActionDecision::Allowed => {}
                    CurationActionDecision::Refused {
                        reason,
                        mark_partial,
                    } => {
                        return Ok(Json(json!({
                            "ok": false,
                            "hitGuardrail": mark_partial,
                            "result": format!("refused: {reason}"),
                        })));
                    }
                }
            }
            let message = req
                .arguments
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Background task update");
            let r_repo = Spec005RoutineRepo::new(state.pool.clone());
            r_repo.record_automation_result(rid, message, None).await?;
            Ok(Json(json!({ "ok": true })))
        }

        // --------------------------------------------------------------------
        // Group Task Board & Coordinated Group Tools (`FP-034`)
        // --------------------------------------------------------------------
        "CheckGroupTaskWork" => {
            let cid = effective_channel_id
                .ok_or_else(|| ApiError::bad_request("invalid_request", "channelId required"))?;
            let target_tool = req
                .arguments
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("Shell");
            if !requires_group_task_claim(target_tool, req.is_coordinated_assigned_turn) {
                return Ok(Json(json!({ "ok": true, "allowed": true })));
            }
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let has_claim = group_repo.bot_has_active_claimed_task(cid, bot.id).await?;
            if has_claim {
                Ok(Json(json!({ "ok": true, "allowed": true })))
            } else {
                Ok(Json(json!({
                    "ok": false,
                    "allowed": false,
                    "result": "refused: claim a group task via ClaimGroupTask before executing work tools in a group",
                })))
            }
        }

        "ListGroupTasks" | "CreateGroupTask" | "ClaimGroupTask" | "UpdateGroupTask" => {
            let ch = channel.ok_or_else(|| {
                ApiError::forbidden(
                    "group_task_unavailable",
                    "Group task tools require a group channel",
                )
            })?;
            if ch.kind != ChannelKind::Group {
                return Err(ApiError::forbidden(
                    "group_task_unavailable",
                    "Group task tools are only available inside group channels",
                ));
            }
            if req.arguments.get("channelId").is_some() {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "Passing channelId explicitly is forbidden for group task tools",
                ));
            }
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            match req.tool_name.as_str() {
                "ListGroupTasks" => {
                    let include_closed = req
                        .arguments
                        .get("includeClosed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let tasks = group_repo.list_group_tasks(ch.id, include_closed).await?;
                    Ok(Json(json!({ "ok": true, "tasks": tasks })))
                }
                "CreateGroupTask" => {
                    let title = req
                        .arguments
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let description = req.arguments.get("description").and_then(Value::as_str);
                    let parent_number = req
                        .arguments
                        .get("parentNumber")
                        .and_then(Value::as_i64)
                        .map(|n| n as i32);
                    let assign_to = req.arguments.get("assignTo").and_then(Value::as_str);
                    let (assignee, claim_me) = match assign_to {
                        Some("me") => (Some(bot.id), true),
                        Some("none") | None => (None, false),
                        Some(other) => (Uuid::parse_str(other).ok(), false),
                    };
                    let client_req_id =
                        req.arguments.get("clientRequestId").and_then(Value::as_str);
                    let (task, duplicate) = group_repo
                        .create_group_task(
                            ch.id,
                            title,
                            description,
                            parent_number,
                            Some(bot.id),
                            assignee,
                            claim_me,
                            client_req_id,
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(
                        json!({ "ok": true, "task": task, "duplicate": duplicate }),
                    ))
                }
                "ClaimGroupTask" => {
                    let num = req
                        .arguments
                        .get("number")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| {
                            ApiError::bad_request("invalid_request", "number required")
                        })? as i32;
                    let exp_rev = req
                        .arguments
                        .get("expectedRevision")
                        .and_then(Value::as_i64)
                        .map(|r| r as i32);
                    let task = group_repo
                        .mutate_group_task(
                            ch.id,
                            num,
                            exp_rev,
                            GroupTaskAction::Claim {
                                actor_bot_id: bot.id,
                            },
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "task": task })))
                }
                _ => {
                    let num = req
                        .arguments
                        .get("number")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| {
                            ApiError::bad_request("invalid_request", "number required")
                        })? as i32;
                    let exp_rev = req
                        .arguments
                        .get("expectedRevision")
                        .and_then(Value::as_i64)
                        .map(|r| r as i32);
                    let note = req
                        .arguments
                        .get("note")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let status_str = req
                        .arguments
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("in_progress");
                    let new_status: GroupTaskStatus = status_str.parse()?;
                    let task = group_repo
                        .mutate_group_task(
                            ch.id,
                            num,
                            exp_rev,
                            GroupTaskAction::UpdateStatus {
                                actor_bot_id: Some(bot.id),
                                is_owner: false,
                                new_status,
                                note,
                                has_open_subtasks: false,
                            },
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "task": task })))
                }
            }
        }

        "DelegateGroupWork" | "SetGroupGoal" | "ReviewGroupStage" | "UpdateGroupMemory"
        | "ReportGroupWork" => {
            let ch = channel.ok_or_else(|| {
                ApiError::forbidden(
                    "coordination_forbidden",
                    "Requires a coordinated group channel",
                )
            })?;
            if ch.kind != ChannelKind::Group || ch.group_mode != GroupMode::Coordinated {
                return Err(ApiError::forbidden(
                    "coordination_forbidden",
                    "Tool is only available in coordinated groups",
                ));
            }
            let coordinator_id = ch
                .metadata
                .get("coordinatorBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            if is_coordinator_only_tool(&req.tool_name) && coordinator_id != Some(bot.id) {
                return Err(ApiError::forbidden(
                    "coordination_forbidden",
                    format!(
                        "Tool '{}' is restricted exclusively to the group coordinator bot",
                        req.tool_name
                    ),
                ));
            }
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            match req.tool_name.as_str() {
                "DelegateGroupWork" => {
                    let parent_title = req
                        .arguments
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("Delegated Work Batch");
                    let assignments: Vec<DelegationAssignmentInput> = req
                        .arguments
                        .get("assignments")
                        .ok_or_else(|| {
                            ApiError::bad_request("invalid_request", "assignments array required")
                        })
                        .and_then(|v| {
                            serde_json::from_value(v.clone()).map_err(|e| {
                                ApiError::bad_request(
                                    "invalid_request",
                                    format!("Invalid assignments: {e}"),
                                )
                            })
                        })?;
                    let batch = group_repo
                        .delegate_group_work(ch.id, bot.id, parent_title, &assignments)
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "parentTask": batch.parent_task,
                        "childTasks": batch.child_tasks,
                        "roundIds": batch.rounds.iter().map(|r| r.id).collect::<Vec<_>>(),
                    })))
                }
                "ReportGroupWork" => {
                    let num = req
                        .arguments
                        .get("taskNumber")
                        .or_else(|| req.arguments.get("number"))
                        .and_then(Value::as_i64)
                        .ok_or_else(|| {
                            ApiError::bad_request("invalid_request", "taskNumber required")
                        })? as i32;
                    let status: GroupTaskStatus = req
                        .arguments
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("done")
                        .parse()?;
                    let evidence = req.arguments.get("evidence").and_then(Value::as_str);
                    let note = req.arguments.get("note").and_then(Value::as_str);
                    let outcome = group_repo
                        .report_group_work(ch.id, num, bot.id, status, evidence, note)
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "task": outcome.task,
                        "barrierSummaryRoundId": outcome.barrier_summary_round_id,
                    })))
                }
                "SetGroupGoal" => {
                    let title = req
                        .arguments
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let criteria = req.arguments.get("criteria").and_then(Value::as_str);
                    let stages: Vec<String> = req
                        .arguments
                        .get("stages")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let status = match req.arguments.get("status").and_then(Value::as_str) {
                        Some(s) => Some(GroupGoalStatus::parse(s)?),
                        None => None,
                    };
                    let goal = group_repo
                        .set_group_goal(ch.id, title, criteria, &stages, status)
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "goal": goal })))
                }
                "ReviewGroupStage" => {
                    let stage_index = req
                        .arguments
                        .get("stageIndex")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| {
                            ApiError::bad_request("invalid_request", "stageIndex required")
                        })? as usize;
                    let verdict = req
                        .arguments
                        .get("verdict")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let decision = match verdict {
                        "pass" => GroupGoalReviewDecision::Pass {
                            evidence: req
                                .arguments
                                .get("evidence")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        },
                        "rework" => GroupGoalReviewDecision::Rework {
                            reason: req
                                .arguments
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        },
                        other => {
                            return Err(ApiError::bad_request(
                                "invalid_request",
                                format!("Invalid verdict '{other}'; expected 'pass' or 'rework'"),
                            ));
                        }
                    };
                    let goal = group_repo
                        .review_group_stage(ch.id, stage_index, decision)
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "goal": goal })))
                }
                _ => {
                    let content = req
                        .arguments
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let updated = group_repo.update_group_memory(ch.id, content).await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "channel": updated })))
                }
            }
        }

        // --------------------------------------------------------------------
        // Subagents (`Task`, `CheckSubagent`, `MessageSubagent`, `StopSubagent`)
        // --------------------------------------------------------------------
        "Task" => {
            if req.arguments.get("model").is_some() && bot.space_type == SpaceType::Enterprise {
                let ctx = botseat_core::SpaceContext::enterprise(
                    "",
                    bot.owner_user_id.clone(),
                    botseat_core::SpacePolicyState::Active,
                );
                SpacePolicyGuard::check_model_config_write(&ctx)?;
            }
            let prompt = req
                .arguments
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if prompt.trim().is_empty() {
                return Err(ApiError::bad_request("invalid_request", "prompt required"));
            }
            let raw_type = req
                .arguments
                .get("subagent_type")
                .or_else(|| req.arguments.get("subagentType"))
                .and_then(Value::as_str);
            let canonical_type = normalize_subagent_type(raw_type);
            let reminder = build_parent_tool_reminder(prompt, canonical_type);
            let parent_run_id = req.run_id.unwrap_or_else(Uuid::now_v7);
            let call_id = req
                .arguments
                .get("launchCallId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call-{}", Uuid::now_v7().simple()));
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let sub = group_repo
                .create_subagent(
                    bot.id,
                    parent_run_id,
                    effective_channel_id,
                    &call_id,
                    raw_type,
                    req.arguments.get("description").and_then(Value::as_str),
                    prompt,
                    req.arguments.get("model").and_then(Value::as_str),
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "subagent": sub,
                "systemReminder": reminder,
            })))
        }

        "CheckSubagent" => {
            let sid = req
                .arguments
                .get("subagentId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "subagentId required"))?;
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let sub = group_repo
                .get_subagent(sid)
                .await?
                .ok_or_else(|| ApiError::not_found("subagent_not_found", "Subagent not found"))?;
            Ok(Json(json!({ "ok": true, "subagent": sub })))
        }

        "StopSubagent" => {
            let sid = req
                .arguments
                .get("subagentId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "subagentId required"))?;
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let sub = group_repo
                .update_subagent_status(sid, "stopped", None, Some("stopped by parent"))
                .await?
                .ok_or_else(|| ApiError::not_found("subagent_not_found", "Subagent not found"))?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "subagent": sub })))
        }

        "MessageSubagent" => {
            let sid = req
                .arguments
                .get("subagentId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "subagentId required"))?;
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let sub = group_repo
                .get_subagent(sid)
                .await?
                .ok_or_else(|| ApiError::not_found("subagent_not_found", "Subagent not found"))?;
            Ok(Json(json!({
                "ok": true,
                "accepted": true,
                "subagentId": sub.id,
            })))
        }

        "ReadChannelAttachment" => {
            let sha = req
                .arguments
                .get("assetSha256")
                .or_else(|| req.arguments.get("sha256"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| {
                    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                })
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_asset_sha256",
                        "ReadChannelAttachment requires a valid 64-character hex assetSha256",
                    )
                })?;

            // Scope guard: asset MUST belong to a message attachment in the current channel
            // OR to a library entry owned by this bot's owner and bound to this bot (or shared).
            let mut authorized = false;
            if let Some(cid) = effective_channel_id {
                let in_channel: bool = sqlx::query_scalar(
                    r#"
                    SELECT EXISTS(
                        SELECT 1 FROM channel_messages m,
                             LATERAL jsonb_array_elements(
                                 CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
                                      THEN m.metadata->'attachments'
                                      ELSE '[]'::jsonb END
                             ) AS att
                        WHERE m.channel_id = $1
                          AND (
                              LOWER(COALESCE(att->>'sha256', '')) = $2
                              OR LOWER(COALESCE(att->>'assetRef', '')) = 'asset:' || $2
                          )
                    )
                    "#,
                )
                .bind(cid)
                .bind(&sha)
                .fetch_one(&state.pool)
                .await?;
                if in_channel {
                    authorized = true;
                }
            }
            if !authorized {
                let in_library: bool = sqlx::query_scalar(
                    r#"
                    SELECT EXISTS(
                        SELECT 1 FROM library_entries
                        WHERE owner_id = $1
                          AND (
                              bot_id = $2
                              OR (bot_id IS NULL AND source_kind <> 'chat_attachment')
                          )
                          AND LOWER(COALESCE(asset_sha256, '')) = $3
                          AND trashed_at IS NULL
                    )
                    "#,
                )
                .bind(&bot.owner_user_id)
                .bind(bot.id)
                .bind(&sha)
                .fetch_one(&state.pool)
                .await?;
                if in_library {
                    authorized = true;
                }
            }
            if !authorized {
                return Err(ApiError::forbidden(
                    "attachment_access_denied",
                    "Asset is not attached to the current channel or this bot's library",
                ));
            }

            let meta = state
                .assets
                .get_metadata(&state.pool, &sha)
                .await?
                .ok_or_else(|| {
                    ApiError::not_found("asset_not_found", "Attachment asset not found")
                })?;
            let blob_path = state.assets.blob_path(&sha);
            let raw_bytes = tokio::fs::read(&blob_path).await.map_err(|_| {
                ApiError::not_found("asset_not_found", "Attachment file missing on disk")
            })?;

            let offset_chars = req
                .arguments
                .get("offsetChars")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let max_chars = req
                .arguments
                .get("maxChars")
                .and_then(Value::as_u64)
                .unwrap_or(32_768)
                .clamp(256, 65_536) as usize;

            let result = extract_channel_attachment_content(
                &sha,
                meta.file_name.as_deref(),
                &meta.mime_type,
                meta.byte_size,
                &raw_bytes,
                offset_chars,
                max_chars,
            )?;
            Ok(Json(json!({ "ok": true, "result": result })))
        }

        "StorageExecute" => {
            let connection_id = req
                .arguments
                .get("connectionId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_request", "StorageExecute requires connectionId")
                })?;
            let tool_name = req
                .arguments
                .get("toolName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_request", "StorageExecute requires toolName")
                })?;
            let call_id = req
                .arguments
                .get("callId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("st-{}", Uuid::now_v7().simple()));
            let inner_args = req
                .arguments
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let is_research_ro = effective_is_subagent
                && effective_subagent_type
                    .as_deref()
                    .is_some_and(|st| st.eq_ignore_ascii_case("research_readonly"));

            let out = crate::plugins::storage_service::execute_bot_storage_tool(
                &state,
                crate::plugins::storage_service::BotStorageToolCall {
                    auth_user_id: &bot.owner_user_id,
                    space_type: state.config.space_env.space_type,
                    enterprise_id: state.config.space_env.enterprise_id.clone(),
                    connection_id,
                    tool_name,
                    arguments: &inner_args,
                    call_id: &call_id,
                    bot_id: Some(bot.id),
                    run_id: req.run_id,
                    claimed_research_readonly: is_research_ro,
                    approval_already_consumed: false,
                },
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": out })))
        }

        "request_box_help" => {
            let channel_id = req.channel_id.ok_or_else(|| {
                ApiError::bad_request(
                    "channel_required",
                    "request_box_help requires an active channelId",
                )
            })?;
            let reason = req
                .arguments
                .get("reason")
                .or_else(|| req.arguments.get("message"))
                .or_else(|| req.arguments.get("prompt"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Please take control of the cloud computer to complete this step.");
            let chat_repo = Spec005ChatRepo::new(state.pool.clone());
            let metadata = json!({
                "type": "computer_handoff",
                "kind": "computer_handoff",
                "botId": bot.id,
                "runId": req.run_id,
                "status": "pending",
                "reason": reason,
                "card": {
                    "kind": "computer_handoff",
                    "botId": bot.id,
                    "status": "pending",
                    "reason": reason,
                },
            });
            let (msg, _) = chat_repo
                .append_agent_message(channel_id, Some(bot.id), req.run_id, reason, None, metadata)
                .await?;
            let ev_repo = botseat_db::EventLogRepo::new(state.pool.clone());
            let _ = ev_repo
                .append(&botseat_core::models::NewEvent {
                    topic: botseat_core::event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                    entity_id: Some(msg.id.to_string()),
                    payload: json!({
                        "channelId": channel_id,
                        "messageId": msg.id,
                        "botId": bot.id,
                        "kind": "computer_handoff",
                        "reason": reason,
                    }),
                })
                .await;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "result": {
                    "messageId": msg.id,
                    "status": "waiting_for_human",
                    "reason": reason,
                }
            })))
        }

        "ListMachines" => {
            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let machines = repo.list_host_machines(&bot.owner_user_id).await?;
            let items: Vec<Value> = machines
                .into_iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "machineId": m.machine_id,
                        "name": m.display_name,
                        "deviceKind": m.device_kind.as_str(),
                        "enabled": m.enabled,
                        "lastSeenAt": m.last_seen_at,
                    })
                })
                .collect();
            Ok(Json(json!({
                "ok": true,
                "result": { "machines": items }
            })))
        }

        "UpdateComputerNetworkPolicy" => {
            let channel_id = req.channel_id.ok_or_else(|| {
                ApiError::bad_request(
                    "channel_required",
                    "UpdateComputerNetworkPolicy requires an active channelId",
                )
            })?;
            let run_id = req.run_id.unwrap_or_else(new_uuid_v7);
            let mode_str = req
                .arguments
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("allowlist");
            let requested_mode = match mode_str.trim().to_ascii_lowercase().as_str() {
                "lan" => botseat_core::network_policy::ComputerNetworkPolicyMode::Lan,
                _ => botseat_core::network_policy::ComputerNetworkPolicyMode::Allowlist,
            };
            let additional_rules: Vec<botseat_core::network_policy::ComputerNetworkPolicyRule> =
                req.arguments
                    .get("rules")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
            let computer_id = req
                .arguments
                .get("computerId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| bot.target_computer_id.map(|id| id.to_string()));
            let source_call_id = req
                .arguments
                .get("callId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("netpol-{}", new_uuid_v7().simple()));
            let svc = crate::spec007::network_policy::BotNetworkPolicyApprovalService::new(
                state.pool.clone(),
            );
            let approval = svc
                .propose(&crate::spec007::network_policy::BotNetworkPolicyProposal {
                    owner_user_id: bot.owner_user_id.clone(),
                    bot_id: bot.id,
                    run_id,
                    channel_id,
                    source_call_id,
                    is_top_level_bot: !effective_is_subagent,
                    computer_id,
                    requested_mode,
                    additional_rules,
                })
                .await?;
            Ok(Json(json!({
                "ok": true,
                "result": {
                    "approvalId": approval.id,
                    "status": approval.status.as_str(),
                    "kind": approval.kind.as_str(),
                }
            })))
        }

        other => Err(ApiError::not_found(
            "tool_not_found",
            format!("Unknown or unsupported internal tool '{other}'"),
        )),
    }
}

fn slice_chars_paginated(
    text: &str,
    offset_chars: usize,
    max_chars: usize,
) -> (String, usize, bool) {
    let total_chars = text.chars().count();
    let content: String = text.chars().skip(offset_chars).take(max_chars).collect();
    let truncated = offset_chars.saturating_add(max_chars) < total_chars;
    (content, total_chars, truncated)
}

fn extract_docx_text(raw_bytes: &[u8]) -> Option<String> {
    let cursor = std::io::Cursor::new(raw_bytes);
    let mut archive = zip::ZipArchive::new(cursor).ok()?;
    read_office_xml(&mut archive, "word/document.xml")
}

fn extract_pptx_text(raw_bytes: &[u8]) -> Option<String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(raw_bytes)).ok()?;
    let mut slides = Vec::new();
    for index in 1..=256 {
        let Some(text) = read_office_xml(&mut archive, &format!("ppt/slides/slide{index}.xml"))
        else {
            break;
        };
        slides.push(text);
    }
    (!slides.is_empty()).then(|| slides.join("\n\n"))
}

fn read_office_xml(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    path: &str,
) -> Option<String> {
    let mut xml_file = archive.by_name(path).ok()?;
    if xml_file.size() > 32 * 1024 * 1024 {
        return None;
    }
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut xml_file, &mut xml).ok()?;
    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(quick_xml::events::Event::Start(e)) => {
                let local = e.local_name().as_ref().to_owned();
                if local == "t" {
                    in_text = true;
                } else if local == "p" && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            Ok(quick_xml::events::Event::Text(t)) if in_text => {
                let raw = t.into_inner();
                let unescaped = quick_xml::escape::unescape(&raw)
                    .unwrap_or(std::borrow::Cow::Borrowed(raw.as_ref()));
                out.push_str(&unescaped);
            }
            Ok(quick_xml::events::Event::End(e)) => {
                let local = e.local_name().as_ref().to_owned();
                if local == "t" {
                    in_text = false;
                }
            }
            Ok(quick_xml::events::Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    Some(out.trim().to_owned())
}

fn extract_xlsx_text(raw_bytes: &[u8]) -> Option<String> {
    use calamine::{Reader, Xlsx};
    let cursor = std::io::Cursor::new(raw_bytes);
    let mut wb: Xlsx<_> = calamine::open_workbook_from_rs(cursor).ok()?;
    let names = wb.sheet_names().to_vec();
    let mut out = String::new();
    for sheet in names {
        if let Ok(range) = wb.worksheet_range(&sheet) {
            out.push_str(&format!("## Sheet: {sheet}\n"));
            for row in range.rows().take(500) {
                let cells: Vec<String> = row.iter().map(|c| c.to_string()).collect();
                if cells.iter().any(|c| !c.trim().is_empty()) {
                    out.push_str(&cells.join("\t"));
                    out.push('\n');
                }
            }
        }
    }
    Some(out.trim().to_owned())
}

fn extract_pdf_text_from_chunk(chunk: &[u8], parts: &mut Vec<String>) {
    let lossy = String::from_utf8_lossy(chunk);
    let bytes = lossy.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            i += 1;
            let mut cur = String::new();
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let next = bytes[i + 1] as char;
                    match next {
                        'n' => cur.push('\n'),
                        'r' => cur.push('\r'),
                        't' => cur.push('\t'),
                        other => cur.push(other),
                    }
                    i += 2;
                    continue;
                }
                if bytes[i] == b'(' {
                    depth += 1;
                    cur.push('(');
                } else if bytes[i] == b')' {
                    depth -= 1;
                    if depth > 0 {
                        cur.push(')');
                    }
                } else {
                    cur.push(bytes[i] as char);
                }
                i += 1;
            }
            let trimmed = cur.trim();
            if trimmed.len() >= 2
                && trimmed
                    .chars()
                    .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
            {
                parts.push(trimmed.to_owned());
            }
        } else {
            i += 1;
        }
    }
}

fn extract_pdf_text_best_effort(raw_bytes: &[u8]) -> String {
    use std::io::Read;

    const MAX_STREAMS: usize = 64;
    const MAX_DECOMPRESSED_PER_STREAM: u64 = 2 * 1024 * 1024;

    let mut parts: Vec<String> = Vec::new();
    // 1. Decompress standard FlateDecode (`stream` ... `endstream`) content streams
    let needle = b"stream";
    let end_needle = b"endstream";
    let mut pos = 0usize;
    let mut decoded_streams = 0usize;
    while pos + needle.len() < raw_bytes.len() && decoded_streams < MAX_STREAMS {
        let Some(rel) = raw_bytes[pos..]
            .windows(needle.len())
            .position(|w| w == needle)
        else {
            break;
        };
        let mut s_start = pos + rel + needle.len();
        // Skip `endstream` false positives (preceded by "end")
        if pos + rel >= 3 && &raw_bytes[pos + rel - 3..pos + rel] == b"end" {
            pos = s_start;
            continue;
        }
        if s_start < raw_bytes.len() && raw_bytes[s_start] == b'\r' {
            s_start += 1;
        }
        if s_start < raw_bytes.len() && raw_bytes[s_start] == b'\n' {
            s_start += 1;
        } else {
            pos = s_start;
            continue;
        }
        let Some(end_rel) = raw_bytes[s_start..]
            .windows(end_needle.len())
            .position(|w| w == end_needle)
        else {
            break;
        };
        let stream_slice = &raw_bytes[s_start..s_start + end_rel];
        let mut decoder =
            flate2::read::ZlibDecoder::new(stream_slice).take(MAX_DECOMPRESSED_PER_STREAM);
        let mut decompressed = Vec::new();
        if decoder.read_to_end(&mut decompressed).is_ok() && !decompressed.is_empty() {
            extract_pdf_text_from_chunk(&decompressed, &mut parts);
            decoded_streams += 1;
        }
        pos = s_start + end_rel + end_needle.len();
    }

    // 2. Also scan uncompressed literal PDF text tokens when FlateDecode yielded nothing
    if parts.is_empty() {
        extract_pdf_text_from_chunk(raw_bytes, &mut parts);
    }
    parts.join("\n")
}

fn extract_channel_attachment_content(
    sha256: &str,
    file_name: Option<&str>,
    mime_type: &str,
    byte_size: i64,
    raw_bytes: &[u8],
    offset_chars: usize,
    max_chars: usize,
) -> ApiResult<Value> {
    let lower_mime = mime_type.to_ascii_lowercase();
    let lower_name = file_name.unwrap_or("").to_ascii_lowercase();

    // 1. Image vision preview
    if (lower_mime.starts_with("image/")
        || lower_name.ends_with(".png")
        || lower_name.ends_with(".jpg")
        || lower_name.ends_with(".jpeg")
        || lower_name.ends_with(".webp")
        || lower_name.ends_with(".gif"))
        && raw_bytes.len() <= 10 * 1024 * 1024
        && let Ok(info) = inspect_image_for_vision(raw_bytes)
    {
        let mut res = json!({
            "kind": "image",
            "assetSha256": sha256,
            "fileName": file_name,
            "mimeType": info.mime_type,
            "byteSize": byte_size,
            "width": info.width,
            "height": info.height,
        });
        if let Some(preview) = info.preview_image {
            res["previewBase64"] = json!(preview.data_base64);
            res["previewMimeType"] = json!(preview.mime_type);
        }
        return Ok(res);
    }

    // 2. Office documents
    let text = if lower_name.ends_with(".pptx") || lower_mime.contains("presentationml") {
        extract_pptx_text(raw_bytes)
    } else if lower_name.ends_with(".docx") || lower_mime.contains("wordprocessingml") {
        extract_docx_text(raw_bytes)
    } else {
        None
    };
    if let Some(text) = text {
        let (content, total_chars, truncated) =
            slice_chars_paginated(&text, offset_chars, max_chars);
        return Ok(json!({
            "kind": "text",
            "assetSha256": sha256,
            "fileName": file_name,
            "mimeType": mime_type,
            "byteSize": byte_size,
            "content": content,
            "totalChars": total_chars,
            "truncated": truncated,
        }));
    }

    // 3. XLSX
    if (lower_name.ends_with(".xlsx") || lower_mime.contains("spreadsheetml"))
        && let Some(text) = extract_xlsx_text(raw_bytes)
    {
        let (content, total_chars, truncated) =
            slice_chars_paginated(&text, offset_chars, max_chars);
        return Ok(json!({
            "kind": "text",
            "assetSha256": sha256,
            "fileName": file_name,
            "mimeType": mime_type,
            "byteSize": byte_size,
            "content": content,
            "totalChars": total_chars,
            "truncated": truncated,
        }));
    }

    // 4. PDF
    if lower_name.ends_with(".pdf") || lower_mime == "application/pdf" {
        let extracted = extract_pdf_text_best_effort(raw_bytes);
        if !extracted.trim().is_empty() {
            let (content, total_chars, truncated) =
                slice_chars_paginated(&extracted, offset_chars, max_chars);
            return Ok(json!({
                "kind": "text",
                "assetSha256": sha256,
                "fileName": file_name,
                "mimeType": mime_type,
                "byteSize": byte_size,
                "content": content,
                "totalChars": total_chars,
                "truncated": truncated,
            }));
        }
        return Ok(json!({
            "kind": "binary",
            "assetSha256": sha256,
            "fileName": file_name,
            "mimeType": mime_type,
            "byteSize": byte_size,
            "note": "PDF contains no directly extractable uncompressed text stream (may be scanned or compressed).",
        }));
    }

    // 5. Plain UTF-8 text / code / markdown / JSON / CSV
    if let Ok(text) = std::str::from_utf8(raw_bytes) {
        let (content, total_chars, truncated) =
            slice_chars_paginated(text, offset_chars, max_chars);
        return Ok(json!({
            "kind": "text",
            "assetSha256": sha256,
            "fileName": file_name,
            "mimeType": mime_type,
            "byteSize": byte_size,
            "content": content,
            "totalChars": total_chars,
            "truncated": truncated,
        }));
    }

    // 6. Other binary formats
    Ok(json!({
        "kind": "binary",
        "assetSha256": sha256,
        "fileName": file_name,
        "mimeType": mime_type,
        "byteSize": byte_size,
        "note": "Binary attachment cannot be decoded directly as UTF-8 text.",
    }))
}
