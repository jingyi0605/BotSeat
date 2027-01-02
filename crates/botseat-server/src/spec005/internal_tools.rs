//! Unified internal Agent tool dispatcher (`POST /api/internal/tools/call`) covering Spec 005 tools
//! with strict server-side permission boundaries, curation guardrails, place reference resolution
//! (with 3-second short retry), coordinated group tool stratification, and subagent isolation.

use std::collections::BTreeSet;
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
    SilentReplyResult, UserFormSpec, normalize_process_secret_name, presentation_fallback_text,
    resolve_and_validate_presentation, sanitize_silent_reply_text, validate_user_form_remap,
    validate_user_form_spec,
};
use botseat_core::enums::{
    BotStatus, BotTodoStatus, ChannelKind, EnterpriseLifecycle, GroupMode, GroupTaskStatus,
    JobQueueName, MemoryScope, MemoryTier, MemoryVisibility, OutcomeKind, PluginConnectionStatus,
    PluginInstallationStatus, RoutineExecutionKind, RoutineScheduleKind, SpaceType,
};
use botseat_core::group::{
    DelegationAssignmentInput, GroupGoalReviewDecision, GroupGoalStatus, GroupTaskAction,
    WakePolicy, is_coordinator_only_tool, requires_group_task_claim,
    resolve_coordinated_responder_ids, resolve_relay_responder_ids,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::memory::{
    CurationActionDecision, MemoryCurationGuardState, check_memory_scope_access,
    validate_retire_reason,
};
use botseat_core::model_governance::{UsagePeriod, validate_tz_offset_minutes};
use botseat_core::models::{Bot, EnqueueJob, Outcome, PluginConnection, PluginInstallation};
use botseat_core::outcome::{
    CreateOutcomeValidation, initial_status_for_kind, validate_create_outcome,
};
use botseat_core::routine::{compute_next_cron_naive, validate_cron_schedules};
use botseat_core::subagent::{
    SubagentType, build_parent_tool_reminder, is_task_tool_enabled, normalize_subagent_type,
    parent_only_tools_for, resolve_executor_profile,
};
use botseat_core::tool_contracts::ToolContractRegistry;
use botseat_db::{
    AddMemoryInput, BotRepo, CreateRoutineInput, JobQueueRepo, ModelUsageRepo, OutcomeEventMeta,
    OutcomeRepo, RuntimeRepo, Spec005BotRepo, Spec005CalendarRepo, Spec005ChatRepo,
    Spec005GroupRepo, Spec005MemoryRepo, Spec005RoutineRepo, Spec005SkillRepo, Spec010PluginRepo,
    TaskSettingsRepo, UpdateBotParams, UpdateRoutineInput,
};
use botseat_messaging::{inspect_image_for_vision, process_avatar_image};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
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

/// Strict interactive-origin allowlist for `SendIMessage` (`M7`):
/// only interactive foreground user turns (`user`, `group`) may initiate an outbound text.
fn is_interactive_imessage_send_origin(origin: Option<&str>) -> bool {
    matches!(origin, Some("user") | Some("group"))
}

/// Interactive-origin allowlist for macOS Messages/Contacts read tools (`M7`):
/// allows user DM/group turns plus post-approval `imessage_send_settled` verification turns,
/// rejecting all background/scheduled/webhook/automation/event/missing origins.
fn is_allowed_imessage_read_origin(origin: Option<&str>) -> bool {
    matches!(
        origin,
        Some("user") | Some("group") | Some("imessage_send_settled")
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
    pub user_message_id: Option<Uuid>,
    #[serde(default)]
    pub project_id: Option<String>,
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

    // Intentionally deferred legacy aliases return explicit unsupported with replacement guidance.
    if botseat_core::tool_contracts::is_deferred_unsupported_tool(&req.tool_name) {
        let detail = if req.tool_name == "ReadIMessages" {
            "Tool 'ReadIMessages' is retired; use FindIMessageChats to locate conversations and ChatItems to read message history.".to_owned()
        } else {
            format!(
                "Tool '{}' is unsupported in this BotSeat deployment.",
                req.tool_name
            )
        };
        return Err(ApiError::custom(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "tool_unsupported",
            detail,
            false,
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
        run_channel_id,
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
            auth_run.channel_id,
        )
    } else {
        (
            req.run_origin.clone(),
            req.channel_id,
            req.is_subagent,
            req.subagent_type.clone(),
            None,
            None,
        )
    };

    // Global disabled tool enforcement (`Spec 005.3`)
    let task_cfg = TaskSettingsRepo::new(state.pool.clone())
        .get_task_configuration()
        .await?;
    let disabled_tool_set = task_cfg.disabled_tool_set();
    if !is_task_tool_enabled(&disabled_tool_set, &req.tool_name) {
        return Err(ApiError::forbidden(
            "tool_disabled",
            format!(
                "Tool '{}' is disabled by workspace task settings",
                req.tool_name
            ),
        ));
    }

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
        "FindEnterpriseColleagues"
        | "ListEnterpriseDelegations"
        | "PrepareEnterpriseDelegation" => {
            if effective_is_subagent
                || effective_origin.as_deref() != Some("user")
                || effective_run_status.as_deref() != Some("running")
                || channel_kind != Some(ChannelKind::BotDm)
            {
                return Err(ApiError::forbidden(
                    "delegation_chat_required",
                    "Use the primary bot’s private chat",
                ));
            }
            let result = crate::enterprise::delegation_chat::invoke(
                &state,
                &bot,
                run_channel_id,
                req.run_id,
                &req.tool_name,
                &req.arguments,
            )
            .await?;
            Ok(Json(json!({"ok":true, "result":result})))
        }
        // --------------------------------------------------------------------
        // Bot & Channel Administration (`CreateAgent`, `UpdateAgent`, `ListAgents`,
        // `CreateChannel`, `UpdateChannel`, `DisconnectChannel`, `ListSections`, `ReactToMessage`)
        // --------------------------------------------------------------------
        "ListProjectSeats"
        | "ReadProjectMessage"
        | "SendProjectMessage"
        | "AssignProjectTask"
        | "ReportProjectProgress"
        | "SubmitProjectDeliverable"
        | "ReviewProjectDeliverable" => {
            if effective_is_subagent
                || effective_run_status.as_deref() != Some("running")
                || !bot.is_primary
                || !bot.is_active()
                || !state.config.is_enterprise()
                || bot.space_type != SpaceType::Enterprise
            {
                return Err(ApiError::forbidden(
                    "primary_bot_required",
                    "Project actions require a running top-level enterprise primary bot",
                ));
            }
            if let Some(project) = channel
                .as_ref()
                .and_then(|c| c.metadata.get("hubProjectId"))
                && project != &req.arguments["projectId"]
            {
                return Err(ApiError::forbidden(
                    "project_scope_mismatch",
                    "Cannot switch projects in an incoming project turn",
                ));
            }
            let grant = channel
                .as_ref()
                .and_then(|c| c.metadata["grantVersion"].as_i64());
            if let Some(c) = channel.as_ref().filter(|_| grant.is_some()) {
                let mismatch = match req.tool_name.as_str() {
                    "ReadProjectMessage" => req.arguments["messageId"] != c.metadata["messageId"],
                    "ListProjectSeats" | "AssignProjectTask" => c.metadata["fromOwner"] != true,
                    "SendProjectMessage" => {
                        !c.metadata["hubDelegationId"].is_null()
                            || (c.metadata["fromOwner"] != true
                                && req.arguments["targetSeatId"] != c.metadata["senderSeatId"])
                    }
                    "ReportProjectProgress"
                    | "SubmitProjectDeliverable"
                    | "ReviewProjectDeliverable" => {
                        req.arguments["delegationId"] != c.metadata["hubDelegationId"]
                    }
                    _ => true,
                };
                if mismatch {
                    return Err(ApiError::forbidden(
                        "project_scope_mismatch",
                        "This turn can only respond to its addressed project item",
                    ));
                }
            }
            let result = crate::enterprise::project::invoke(
                &state,
                &bot,
                &req.tool_name,
                &req.arguments,
                if let Some(version) = grant {
                    let seat = channel
                        .as_ref()
                        .and_then(|c| c.metadata["seatId"].as_str())
                        .and_then(|s| Uuid::parse_str(s).ok())
                        .ok_or_else(|| {
                            ApiError::forbidden("invalid_project_grant", "Missing originating seat")
                        })?;
                    Some((seat, version))
                } else {
                    None
                },
            )
            .await?;
            Ok(Json(json!({"ok":true,"result":result})))
        }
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
            let layout =
                crate::settings::sidebar_layout::load_layout(&state.pool, &bot.owner_user_id)
                    .await?;
            let items: Vec<Value> = bots
                .into_iter()
                .map(|b| {
                    let section = layout.section_of(&b.id.to_string());
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "title": b.title,
                        "description": b.description,
                        "isPrimary": b.is_primary,
                        "status": b.status.as_str(),
                        "isSelf": b.id == bot.id,
                        "sectionId": section.map(|s| s.id.as_str()),
                        "sectionName": section.map(|s| s.name.as_str()),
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
                .get("group_mode")
                .or_else(|| req.arguments.get("groupMode"))
                .and_then(Value::as_str)
                .unwrap_or("relay")
                .parse()?;
            let wake_policy = match req
                .arguments
                .get("wake_policy")
                .or_else(|| req.arguments.get("wakePolicy"))
                .and_then(Value::as_str)
            {
                Some(wp) => WakePolicy::parse(wp)?,
                None => WakePolicy::ChiefFirst,
            };
            let raw_member_ids = req
                .arguments
                .get("member_ids")
                .or_else(|| req.arguments.get("memberBotIds"))
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_request",
                        "CreateChannel requires non-empty 'member_ids'",
                    )
                })?;
            let member_arr = raw_member_ids.as_array().ok_or_else(|| {
                ApiError::bad_request(
                    "invalid_request",
                    "CreateChannel 'member_ids' must be an array of agent UUIDs",
                )
            })?;
            let mut member_bot_ids = Vec::with_capacity(member_arr.len());
            for item in member_arr {
                let raw = item.as_str().map(str::trim).unwrap_or_default();
                let uid = Uuid::parse_str(raw).map_err(|_| {
                    ApiError::bad_request(
                        "invalid_request",
                        format!(
                            "CreateChannel 'member_ids' contains invalid agent ID '{raw}'; supply agent UUIDs from ListAgents"
                        ),
                    )
                })?;
                member_bot_ids.push(uid);
            }
            if member_bot_ids.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "CreateChannel requires at least 1 agent ID in 'member_ids'",
                ));
            }
            let coordinator_bot_id = req
                .arguments
                .get("coordinator_bot_id")
                .or_else(|| req.arguments.get("coordinatorBotId"))
                .and_then(Value::as_str)
                .map(str::trim)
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
            let raw_target_cid = req
                .arguments
                .get("channel_id")
                .or_else(|| req.arguments.get("channelId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_request", "UpdateChannel requires 'channel_id'")
                })?;
            let target_cid = Uuid::parse_str(raw_target_cid)
                .map_err(|_| ApiError::not_found("channel_not_found", "Channel not found"))?;
            let existing_ch = match chat_repo
                .verify_channel_owner(target_cid, &bot.owner_user_id)
                .await
            {
                Ok(ch) => ch,
                Err(_) => {
                    return Err(ApiError::not_found(
                        "channel_not_found",
                        "Channel not found",
                    ));
                }
            };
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
            let has_add = req.arguments.get("add_member_ids").is_some();
            let has_remove = req.arguments.get("remove_member_ids").is_some();
            let raw_replace = req
                .arguments
                .get("memberBotIds")
                .or_else(|| req.arguments.get("member_ids"));
            let new_coord = req
                .arguments
                .get("coordinator_bot_id")
                .or_else(|| req.arguments.get("coordinatorBotId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .and_then(|s| Uuid::parse_str(s).ok());

            if existing_ch.kind != ChannelKind::Group {
                if has_add || has_remove || raw_replace.is_some() || new_coord.is_some() {
                    return Err(ApiError::not_found(
                        "channel_not_found",
                        "Channel not found",
                    ));
                }
                if name.is_none() && description.is_none() {
                    return Err(ApiError::not_found(
                        "channel_not_found",
                        "Channel not found",
                    ));
                }
            }

            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let current_members = if existing_ch.kind == ChannelKind::Group {
                let members = group_repo.list_channel_members(target_cid).await?;
                if !members.iter().any(|m| m.bot_id == bot.id) {
                    return Err(ApiError::not_found(
                        "channel_not_found",
                        "Channel not found",
                    ));
                }
                Some(members)
            } else {
                None
            };

            let mut updated_ch = existing_ch;
            if (name.is_some() || description.is_some())
                && let Some(ch) = chat_repo
                    .update_channel_name_or_profile(target_cid, name, description, None)
                    .await?
            {
                updated_ch = ch;
            }

            let mut updated_members = current_members;
            let mut skipped_member_ids: Vec<String> = Vec::new();
            if has_add || has_remove {
                let add_arr = match req.arguments.get("add_member_ids") {
                    Some(v) => Some(v.as_array().ok_or_else(|| {
                        ApiError::bad_request(
                            "invalid_request",
                            "UpdateChannel 'add_member_ids' must be an array",
                        )
                    })?),
                    None => None,
                };
                let remove_arr = match req.arguments.get("remove_member_ids") {
                    Some(v) => Some(v.as_array().ok_or_else(|| {
                        ApiError::bad_request(
                            "invalid_request",
                            "UpdateChannel 'remove_member_ids' must be an array",
                        )
                    })?),
                    None => None,
                };

                let remove_set: BTreeSet<Uuid> = remove_arr
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter_map(|s| Uuid::parse_str(s).ok())
                            .collect()
                    })
                    .unwrap_or_default();

                let mut next_ids: Vec<Uuid> = updated_members
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(|m| m.bot_id)
                    .filter(|id| !remove_set.contains(id))
                    .collect();

                if let Some(arr) = add_arr {
                    let active_owned_ids: BTreeSet<Uuid> = BotRepo::new(state.pool.clone())
                        .list_active_bots_by_owner(&bot.owner_user_id)
                        .await?
                        .into_iter()
                        .map(|b| b.id)
                        .collect();
                    for item in arr {
                        let raw = item.as_str().map(str::trim).unwrap_or_default();
                        match Uuid::parse_str(raw) {
                            Ok(uid) if active_owned_ids.contains(&uid) => {
                                if !remove_set.contains(&uid) && !next_ids.contains(&uid) {
                                    next_ids.push(uid);
                                }
                            }
                            _ => {
                                if !raw.is_empty() {
                                    skipped_member_ids.push(raw.to_owned());
                                }
                            }
                        }
                    }
                }

                let (ch, members) = group_repo
                    .update_group_members(target_cid, &bot.owner_user_id, &next_ids, new_coord)
                    .await?;
                updated_ch = ch;
                updated_members = Some(members);
            } else if let Some(raw_ids) = raw_replace {
                let arr = raw_ids.as_array().ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_request",
                        "UpdateChannel 'memberBotIds' must be an array",
                    )
                })?;
                let mut ids = Vec::with_capacity(arr.len());
                for item in arr {
                    let raw = item.as_str().map(str::trim).unwrap_or_default();
                    let uid = Uuid::parse_str(raw).map_err(|_| {
                        ApiError::bad_request(
                            "invalid_request",
                            format!("UpdateChannel contains invalid agent ID '{raw}'"),
                        )
                    })?;
                    ids.push(uid);
                }
                let (ch, members) = group_repo
                    .update_group_members(target_cid, &bot.owner_user_id, &ids, new_coord)
                    .await?;
                updated_ch = ch;
                updated_members = Some(members);
            } else if let Some(coord_id) = new_coord {
                let current_ids: Vec<Uuid> = updated_members
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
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
            let mut resp = json!({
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
            });
            if !skipped_member_ids.is_empty()
                && let Some(obj) = resp.as_object_mut()
            {
                obj.insert("skippedMemberIds".to_owned(), json!(skipped_member_ids));
            }
            Ok(Json(resp))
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
            let layout =
                crate::settings::sidebar_layout::load_layout(&state.pool, &bot.owner_user_id)
                    .await?;
            // Each user-defined section with the bots and group chats filed under it, in
            // sidebar order; bots without a section are listed under `unsectionedBots`.
            let sections: Vec<Value> = layout
                .sections
                .iter()
                .map(|s| {
                    let members: Vec<Value> = active_bots
                        .iter()
                        .filter(|b| {
                            layout
                                .section_of(&b.id.to_string())
                                .is_some_and(|x| x.id == s.id)
                        })
                        .map(|b| json!({ "id": b.id, "name": b.name, "title": b.title }))
                        .collect();
                    let group_chats: Vec<Value> = channels
                        .iter()
                        .filter(|c| c.kind.as_str() == "group")
                        .filter(|c| {
                            layout
                                .section_of(&c.id.to_string())
                                .is_some_and(|x| x.id == s.id)
                        })
                        .map(|c| json!({ "id": c.id, "name": c.name }))
                        .collect();
                    json!({
                        "id": s.id,
                        "name": s.name,
                        "bots": members,
                        "groupChats": group_chats,
                    })
                })
                .collect();
            let unsectioned_bots: Vec<Value> = active_bots
                .iter()
                .filter(|b| layout.section_of(&b.id.to_string()).is_none())
                .map(|b| json!({ "id": b.id, "name": b.name, "title": b.title }))
                .collect();
            let active_bot_count = active_bots.len();
            Ok(Json(json!({
                "ok": true,
                "self": {
                    "id": bot.id,
                    "name": bot.name,
                    "title": bot.title,
                    "description": bot.description,
                },
                "sections": sections,
                "unsectionedBots": unsectioned_bots,
                "activeBotCount": active_bot_count,
                "bots": active_bots.into_iter().map(|b| {
                    let section = layout.section_of(&b.id.to_string());
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "title": b.title,
                        "description": b.description,
                        "isPrimary": b.is_primary,
                        "sectionId": section.map(|s| s.id.as_str()),
                        "sectionName": section.map(|s| s.name.as_str()),
                    })
                }).collect::<Vec<_>>(),
                "channels": channels.into_iter().map(|c| {
                    let section = layout.section_of(&c.id.to_string());
                    json!({
                        "id": c.id,
                        "kind": c.kind.as_str(),
                        "name": c.name,
                        "groupMode": c.group_mode.as_str(),
                        "sectionId": section.map(|s| s.id.as_str()),
                    })
                }).collect::<Vec<_>>(),
                "todoCount": todos.len(),
                "activeMemoryCount": memories.len(),
            })))
        }

        "GetUserLocation" => {
            if !state.config.location_enabled {
                return Ok(Json(json!({
                    "ok": true,
                    "available": false,
                    "reason": "Location sharing is disabled on this server.",
                })));
            }
            if let Err(denial) = state.enterprise_policy.check_privacy(
                state.config.is_enterprise(),
                None,
                botseat_core::enterprise::PrivacyPolicyOp::LocationUseByBots,
            ) {
                return Ok(Json(json!({
                    "ok": true,
                    "available": false,
                    "reason": denial.message,
                    "policyKey": denial.policy_key,
                })));
            }
            let existing: Option<Value> = sqlx::query_scalar(
                "SELECT value FROM system_settings WHERE namespace = 'user_location'",
            )
            .fetch_optional(&state.pool)
            .await?;

            let entry = existing
                .as_ref()
                .and_then(|v| v.as_object())
                .and_then(|m| m.get(&bot.owner_user_id));

            let sharing_enabled = entry
                .and_then(|e| e.get("sharing"))
                .and_then(|s| s.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if !sharing_enabled {
                return Ok(Json(json!({
                    "ok": true,
                    "available": false,
                    "reason": "No location is currently shared.",
                })));
            }

            let loc = entry
                .and_then(|e| e.get("location"))
                .and_then(Value::as_object);
            let parsed = loc.and_then(|m| {
                let lat = m.get("latitude").and_then(Value::as_f64)?;
                let lon = m.get("longitude").and_then(Value::as_f64)?;
                let captured_raw = m.get("capturedAt").and_then(Value::as_str)?;
                let captured_dt = chrono::DateTime::parse_from_rfc3339(captured_raw).ok()?;
                let device = m.get("device").and_then(Value::as_str)?;
                if !matches!(device, "phone" | "computer") {
                    return None;
                }
                let accuracy = m
                    .get("accuracyMeters")
                    .and_then(Value::as_f64)
                    .map(|v| v.round() as i64);
                let age_minutes = ((chrono::Utc::now() - captured_dt.with_timezone(&chrono::Utc))
                    .num_seconds() as f64
                    / 60.0)
                    .round()
                    .max(0.0) as i64;
                Some((
                    lat,
                    lon,
                    accuracy,
                    captured_dt.with_timezone(&chrono::Utc).to_rfc3339(),
                    age_minutes,
                    device.to_owned(),
                ))
            });

            if let Some((lat, lon, accuracy, captured_at, age_minutes, device)) = parsed {
                let mut payload = serde_json::Map::new();
                payload.insert("ok".to_owned(), json!(true));
                payload.insert("available".to_owned(), json!(true));
                payload.insert("latitude".to_owned(), json!(lat));
                payload.insert("longitude".to_owned(), json!(lon));
                if let Some(acc) = accuracy {
                    payload.insert("accuracyMeters".to_owned(), json!(acc));
                }
                payload.insert("capturedAt".to_owned(), json!(captured_at));
                payload.insert("ageMinutes".to_owned(), json!(age_minutes));
                payload.insert("device".to_owned(), json!(device));
                Ok(Json(Value::Object(payload)))
            } else {
                Ok(Json(json!({
                    "ok": true,
                    "available": false,
                    "reason": "No location is currently shared.",
                })))
            }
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
                        .effective_owner_time_zone(&bot.owner_user_id)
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
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            let icon = req
                .arguments
                .get("avatar_shape")
                .or_else(|| req.arguments.get("icon"))
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            let color = req
                .arguments
                .get("avatar_color")
                .or_else(|| req.arguments.get("color"))
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()));
            let notify_level = req
                .arguments
                .get("notify_on_updates")
                .and_then(Value::as_bool)
                .map(|v| {
                    if v {
                        "all".to_owned()
                    } else {
                        "muted".to_owned()
                    }
                });
            let drafting_disabled = req
                .arguments
                .get("drafting_disabled")
                .and_then(Value::as_bool);
            let preferences = drafting_disabled.map(|disabled| {
                let mut prefs = bot.preferences.clone();
                if let Some(obj) = prefs.as_object_mut() {
                    obj.insert("draftingDisabled".to_owned(), json!(disabled));
                }
                prefs
            });

            if name.is_some()
                || title.is_some()
                || description.is_some()
                || icon.is_some()
                || color.is_some()
                || notify_level.is_some()
                || preferences.is_some()
            {
                let _ = bot_repo
                    .update_bot(
                        bot.id,
                        &UpdateBotParams {
                            name,
                            title,
                            description,
                            icon,
                            color,
                            notify_level,
                            preferences,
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
            // Shorthand `type` parameter supports `profile | journal | shared_profile | shared_journal`.
            let memory_type = req.arguments.get("type").and_then(Value::as_str);
            let (inferred_scope, inferred_tier) = match memory_type {
                Some("shared_profile") => (Some("user"), Some("profile")),
                Some("shared_journal") => (Some("user"), Some("log")),
                Some("profile") => (Some("agent"), Some("profile")),
                Some("journal") => (Some("agent"), Some("log")),
                _ => (None, None),
            };
            let scope_str = req
                .arguments
                .get("scope")
                .and_then(Value::as_str)
                .or(inferred_scope)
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
                    let erased = if scope == MemoryScope::User {
                        mem_repo
                            .forget_user_memory_fact(&bot.owner_user_id, target, source)
                            .await?
                    } else {
                        mem_repo
                            .forget_memory_fact(bot.id, target, source, req.run_id, None)
                            .await?
                    };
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
                        .or(inferred_tier)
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
                    let tier = parse_tier(
                        req.arguments
                            .get("tier")
                            .and_then(Value::as_str)
                            .or(inferred_tier),
                    )?;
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
        // Bot Internal Todos (`TodoWrite` -> `09 bot_todo_items`, supports `merge`)
        // --------------------------------------------------------------------
        "TodoWrite" => {
            let merge = req
                .arguments
                .get("merge")
                .and_then(Value::as_bool)
                .unwrap_or(false);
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
            let effective_list = if merge {
                let existing = bot_repo.list_bot_todos(bot.id).await?;
                let mut merged: Vec<(String, String, BotTodoStatus)> = existing
                    .into_iter()
                    .map(|t| (t.id, t.content, t.status))
                    .collect();
                for (id, content, status) in parsed {
                    if let Some(slot) = merged.iter_mut().find(|(eid, _, _)| eid == &id) {
                        if !content.trim().is_empty() {
                            slot.1 = content;
                        }
                        slot.2 = status;
                    } else {
                        merged.push((id, content, status));
                    }
                }
                merged
            } else {
                parsed
            };
            let saved = bot_repo.replace_bot_todos(bot.id, &effective_list).await?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "todos": saved })))
        }

        // --------------------------------------------------------------------
        // Skills & Routines (`ReadSkill`, `UpdateSkill`, `UpdateRoutine`)
        // --------------------------------------------------------------------
        "ReadSkill" => {
            let needle = req
                .arguments
                .get("slug")
                .or_else(|| req.arguments.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_request", "ReadSkill requires 'slug' or 'id'")
                })?;

            if let Some(managed) = ToolContractRegistry::global().managed_skill(needle) {
                return Ok(Json(json!({
                    "ok": true,
                    "skill": {
                        "id": managed.id,
                        "slug": managed.id,
                        "name": managed.name,
                        "scope": "managed",
                        "readOnly": true,
                        "description": managed.description,
                        "body": managed.content,
                    }
                })));
            }

            let skill_repo = Spec005SkillRepo::new(state.pool.clone());
            let skill = skill_repo
                .find_skill_for_bot(bot.id, needle)
                .await?
                .ok_or_else(|| {
                    ApiError::not_found(
                        "skill_not_found",
                        format!("Skill '{needle}' was not found in managed or saved skills"),
                    )
                })?;
            let scope = if skill.source_plugin_id.is_some() {
                "plugin"
            } else if skill.bot_id.is_none() {
                "shared"
            } else {
                "private"
            };
            Ok(Json(json!({
                "ok": true,
                "skill": {
                    "id": skill.id,
                    "slug": skill.slug,
                    "name": skill.name,
                    "scope": scope,
                    "readOnly": skill.source_plugin_id.is_some(),
                    "description": skill.description,
                    "body": skill.body,
                }
            })))
        }

        "UpdateSkill" => {
            let action = req
                .arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("write");
            let id_or_slug = req
                .arguments
                .get("id")
                .or_else(|| req.arguments.get("slug"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            // Strictly protect managed skills from edits or deletion.
            if let Some(target) = id_or_slug
                && ToolContractRegistry::global()
                    .managed_skill(target)
                    .is_some()
            {
                return Err(ApiError::forbidden(
                    "managed_skill_read_only",
                    format!(
                        "Managed skill '{target}' is read-only and cannot be modified or deleted"
                    ),
                ));
            }

            let skill_repo = Spec005SkillRepo::new(state.pool.clone());
            match action {
                "delete" => {
                    let target = id_or_slug.ok_or_else(|| {
                        ApiError::bad_request(
                            "invalid_request",
                            "UpdateSkill(delete) requires 'id' or 'slug'",
                        )
                    })?;
                    let existing = skill_repo
                        .find_skill_for_bot(bot.id, target)
                        .await?
                        .ok_or_else(|| {
                            ApiError::not_found(
                                "skill_not_found",
                                format!("Skill '{target}' not found"),
                            )
                        })?;
                    let deleted = skill_repo.delete_custom_skill(existing.id).await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": deleted,
                        "deletedId": existing.id,
                        "slug": existing.slug,
                    })))
                }
                "write" | "create" | "update" => {
                    let raw_name = req
                        .arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let body = req
                        .arguments
                        .get("body")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let desc = req.arguments.get("description").and_then(Value::as_str);

                    // If caller explicitly supplied `id` (or matching existing slug), update in place.
                    if let Some(target) = id_or_slug
                        && let Some(existing) =
                            skill_repo.find_skill_for_bot(bot.id, target).await?
                    {
                        let updated = skill_repo
                            .update_skill(existing.id, raw_name, desc.map(Some), None, body)
                            .await?
                            .ok_or_else(|| {
                                ApiError::not_found("skill_not_found", "Skill not found")
                            })?;
                        state.wakeup.notify();
                        return Ok(Json(json!({
                            "ok": true,
                            "updated": true,
                            "skill": updated,
                        })));
                    }

                    let name = raw_name.or(id_or_slug).ok_or_else(|| {
                        ApiError::bad_request(
                            "invalid_skill",
                            "UpdateSkill(write) requires 'name' or 'slug'",
                        )
                    })?;
                    let body_text = body.ok_or_else(|| {
                        ApiError::bad_request(
                            "invalid_skill",
                            "UpdateSkill(write) requires non-empty 'body'",
                        )
                    })?;
                    if let Some(dup) = skill_repo.find_skill_by_name_in_scope(bot.id, name).await? {
                        return Err(ApiError::conflict(
                            "skill_name_exists",
                            format!(
                                "A skill named '{}' already exists (id: {}, slug: '{}'). Pass its id or slug to rewrite it instead of duplicating.",
                                dup.name, dup.id, dup.slug
                            ),
                        ));
                    }
                    let raw_slug = req
                        .arguments
                        .get("slug")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    let ascii_slug = botseat_db::normalize_skill_slug(raw_slug);
                    let effective_slug = if ascii_slug.is_empty() {
                        format!("skill-{}", &new_uuid_v7().simple().to_string()[..8])
                    } else {
                        ascii_slug
                    };
                    let shared = req
                        .arguments
                        .get("shared")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let skill = skill_repo
                        .create_skill(
                            if shared { None } else { Some(bot.id) },
                            &effective_slug,
                            name,
                            desc,
                            &json!({}),
                            body_text,
                            None,
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({ "ok": true, "created": true, "skill": skill })))
                }
                other => Err(ApiError::bad_request(
                    "invalid_action",
                    format!(
                        "Unsupported UpdateSkill action '{other}' (expected 'write' or 'delete')"
                    ),
                )),
            }
        }

        "UpdateRoutine" => boxed_arm(async {
            if req.arguments.get("model").is_some() && bot.space_type == SpaceType::Enterprise {
                let ctx = botseat_core::SpaceContext::enterprise(
                    "",
                    bot.owner_user_id.clone(),
                    botseat_core::SpacePolicyState::Active,
                );
                SpacePolicyGuard::check_model_config_write(&ctx)?;
            }

            let action = req
                .arguments
                .get("action")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| {
                    // Legacy `{ routineId, name?, prompt? }` compatibility -> default to `update`
                    if req.arguments.get("routineId").is_some() || req.arguments.get("id").is_some()
                    {
                        "update".to_owned()
                    } else {
                        "list".to_owned()
                    }
                });

            let r_repo = Spec005RoutineRepo::new(state.pool.clone());
            let resolve_bot_routine = |target_raw: &str| {
                let target = target_raw.trim().to_owned();
                let r_repo_ref = r_repo.clone();
                let bot_id = bot.id;
                async move {
                    if let Ok(uid) = Uuid::parse_str(&target) {
                        let Some(r) = r_repo_ref.get_routine(uid).await? else {
                            return Err(ApiError::not_found(
                                "routine_not_found",
                                format!("Routine '{uid}' not found"),
                            ));
                        };
                        if r.bot_id != Some(bot_id) && r.executor_bot_id != Some(bot_id) {
                            return Err(ApiError::forbidden(
                                "routine_forbidden",
                                "Routine does not belong to this bot",
                            ));
                        }
                        return Ok(r);
                    }
                    let matches = r_repo_ref
                        .find_bot_routines_by_slug(bot_id, &target)
                        .await?;
                    match matches.len() {
                        0 => Err(ApiError::not_found(
                            "routine_not_found",
                            format!("Routine '{target}' not found for this bot"),
                        )),
                        1 => Ok(matches.into_iter().next().unwrap()),
                        _ => {
                            let ids: Vec<String> = matches
                                .iter()
                                .map(|r| format!("{} ({})", r.id, r.name))
                                .collect();
                            Err(ApiError::conflict(
                                "slug_ambiguous",
                                format!(
                                    "Multiple routines share slug '{target}': {}. Specify the exact UUID.",
                                    ids.join(", ")
                                ),
                            ))
                        }
                    }
                }
            };

            let build_webhook_public_summary =
                |base_url: &str, wh: &botseat_core::models::AutomationWebhook| {
                    json!({
                        "webhookId": wh.id,
                        "sourceKind": wh.source_kind,
                        "publicUrl": base_url,
                        "path": format!("/api/v0/automation-hooks/{}", wh.id),
                        "callbackUrl": format!("{base_url}/api/v0/automation-hooks/{}", wh.id),
                        "legacyCallbackUrl": format!("{base_url}/api/automation-hooks/{}", wh.id),
                        "enabled": wh.enabled,
                        "status": if wh.enabled { wh.status.as_str() } else { "paused" },
                    })
                };

            match action.as_str() {
                "list" => {
                    let routines = r_repo.list_bot_routines(bot.id).await?;
                    let base_url =
                        crate::settings::webhooks::resolve_public_webhook_base_url(&state).await?;
                    let mut routine_webhooks = serde_json::Map::new();
                    for rt in &routines {
                        if let Ok(Some(wh)) = r_repo.get_webhook_for_routine(rt.id).await {
                            routine_webhooks.insert(
                                rt.id.to_string(),
                                build_webhook_public_summary(&base_url, &wh),
                            );
                        }
                    }
                    Ok(Json(json!({
                        "ok": true,
                        "count": routines.len(),
                        "webhookPublicUrl": base_url,
                        "routines": routines,
                        "routineWebhooks": routine_webhooks,
                    })))
                }
                "get" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let base_url =
                        crate::settings::webhooks::resolve_public_webhook_base_url(&state).await?;
                    let Some(target) = target else {
                        let routines = r_repo.list_bot_routines(bot.id).await?;
                        let mut routine_webhooks = serde_json::Map::new();
                        for rt in &routines {
                            if let Ok(Some(wh)) = r_repo.get_webhook_for_routine(rt.id).await {
                                routine_webhooks.insert(
                                    rt.id.to_string(),
                                    build_webhook_public_summary(&base_url, &wh),
                                );
                            }
                        }
                        return Ok(Json(json!({
                            "ok": true,
                            "count": routines.len(),
                            "webhookPublicUrl": base_url,
                            "routines": routines,
                            "routineWebhooks": routine_webhooks,
                        })));
                    };
                    let routine = resolve_bot_routine(target).await?;
                    let executions = r_repo.list_executions(routine.id, 5).await?;
                    let webhook = match r_repo.get_webhook_for_routine(routine.id).await? {
                        Some(wh) => build_webhook_public_summary(&base_url, &wh),
                        None => Value::Null,
                    };
                    Ok(Json(json!({
                        "ok": true,
                        "webhookPublicUrl": base_url,
                        "routine": routine,
                        "webhook": webhook,
                        "recentExecutions": executions,
                    })))
                }
                "create" => {
                    let name = req
                        .arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(create) requires non-empty 'name'",
                            )
                        })?;
                    let prompt = req
                        .arguments
                        .get("prompt")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(create) requires non-empty 'prompt'",
                            )
                        })?;
                    let schedule_opt = req
                        .arguments
                        .get("schedule")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let trigger_opt = req.arguments.get("trigger").filter(|v| !v.is_null());
                    if schedule_opt.is_some() && trigger_opt.is_some() {
                        return Err(ApiError::bad_request(
                            "invalid_request",
                            "Pass either 'schedule' or 'trigger', never both",
                        ));
                    }
                    if schedule_opt.is_none() && trigger_opt.is_none() {
                        return Err(ApiError::bad_request(
                            "invalid_request",
                            "UpdateRoutine(create) requires either 'schedule' or 'trigger'",
                        ));
                    }

                    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
                    let enabled = req
                        .arguments
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let explicit_tz_arg = req
                        .arguments
                        .get("timezone")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);

                    let mut effective_tz = cal_repo
                        .effective_owner_time_zone(&bot.owner_user_id)
                        .await?;
                    let mut timezone_mode = "user".to_owned();

                    let (schedule_kind, cron_expr, interval_secs, trigger_config, next_run_at) =
                        if let Some(raw_sched) = schedule_opt {
                            let parsed_sched =
                                crate::spec005::routines::parse_routine_schedule_str(raw_sched)?;
                            if let Some(tz) = parsed_sched.pinned_timezone.or(explicit_tz_arg) {
                                if !cal_repo.validate_iana_timezone(&tz).await? {
                                    return Err(ApiError::bad_request(
                                        "invalid_time_zone",
                                        format!("Unrecognized IANA timezone '{tz}'"),
                                    ));
                                }
                                effective_tz = tz;
                                timezone_mode = "fixed".to_owned();
                            }
                            match parsed_sched.schedule_kind {
                                RoutineScheduleKind::Cron => {
                                    let expr = parsed_sched.cron_expression.unwrap();
                                    let now_local = cal_repo
                                        .utc_to_local_naive(Utc::now(), &effective_tz)
                                        .await?;
                                    let parsed = validate_cron_schedules(
                                        std::slice::from_ref(&expr),
                                        now_local,
                                    )?;
                                    let next_local = compute_next_cron_naive(&parsed, now_local);
                                    let next_utc = match next_local {
                                        Some(nl) => Some(
                                            cal_repo.local_naive_to_utc(nl, &effective_tz).await?,
                                        ),
                                        None => None,
                                    };
                                    (
                                        RoutineScheduleKind::Cron,
                                        Some(expr.clone()),
                                        None,
                                        json!({ "schedules": [expr] }),
                                        next_utc,
                                    )
                                }
                                RoutineScheduleKind::Interval => {
                                    let secs = parsed_sched.interval_seconds.unwrap_or(300);
                                    (
                                        RoutineScheduleKind::Interval,
                                        None,
                                        Some(secs),
                                        json!({}),
                                        Some(
                                            Utc::now() + chrono::Duration::seconds(i64::from(secs)),
                                        ),
                                    )
                                }
                                RoutineScheduleKind::Event => {
                                    (RoutineScheduleKind::Event, None, None, json!({}), None)
                                }
                            }
                        } else {
                            let trig = botseat_core::routine::parse_and_validate_automation_trigger(
                                trigger_opt.unwrap(),
                            )?;
                            let embedded_crons =
                                botseat_core::routine::extract_trigger_cron_schedules(&trig);
                            if !embedded_crons.is_empty() {
                                let mut normalized_exprs = Vec::with_capacity(embedded_crons.len());
                                for raw_c in &embedded_crons {
                                    let parsed_c =
                                        crate::spec005::routines::parse_routine_schedule_str(raw_c)?;
                                    if let Some(tz) = parsed_c.pinned_timezone {
                                        if !cal_repo.validate_iana_timezone(&tz).await? {
                                            return Err(ApiError::bad_request(
                                                "invalid_time_zone",
                                                format!("Unrecognized IANA timezone '{tz}'"),
                                            ));
                                        }
                                        effective_tz = tz;
                                        timezone_mode = "fixed".to_owned();
                                    }
                                    let Some(expr) = parsed_c.cron_expression else {
                                        return Err(ApiError::bad_request(
                                            "invalid_automation_trigger",
                                            "Cron listener inside 'trigger' must use a 5-field cron expression or calendar shorthand (not @every); use top-level 'schedule' for interval routines",
                                        ));
                                    };
                                    normalized_exprs.push(expr);
                                }
                                if !normalized_exprs.is_empty() {
                                    let now_local = cal_repo
                                        .utc_to_local_naive(Utc::now(), &effective_tz)
                                        .await?;
                                    let parsed =
                                        validate_cron_schedules(&normalized_exprs, now_local)?;
                                    let next_local = compute_next_cron_naive(&parsed, now_local);
                                    let next_utc = match next_local {
                                        Some(nl) => Some(
                                            cal_repo.local_naive_to_utc(nl, &effective_tz).await?,
                                        ),
                                        None => None,
                                    };
                                    let mut hybrid_cfg = trig;
                                    if let Some(obj) = hybrid_cfg.as_object_mut() {
                                        obj.insert(
                                            "schedules".to_owned(),
                                            json!(normalized_exprs),
                                        );
                                    }
                                    (
                                        RoutineScheduleKind::Cron,
                                        Some(normalized_exprs[0].clone()),
                                        None,
                                        hybrid_cfg,
                                        next_utc,
                                    )
                                } else {
                                    (RoutineScheduleKind::Event, None, None, trig, None)
                                }
                            } else {
                                (RoutineScheduleKind::Event, None, None, trig, None)
                            }
                        };

                    if crate::spec005::routines::trigger_contains_webhook(&trigger_config) {
                        state.enterprise_policy.check_automation(
                            state.config.is_enterprise(),
                            botseat_core::enterprise::AutomationOp::InboundWebhook {
                                source: "generic",
                            },
                        )?;
                    }

                    let base_slug =
                        crate::spec005::routines::normalize_routine_slug(name, new_uuid_v7());
                    let slug = crate::spec005::routines::deduplicate_bot_routine_slug(
                        &r_repo,
                        Some(bot.id),
                        &base_slug,
                    )
                    .await?;
                    let target_channel_id = effective_channel_id;
                    let created = r_repo
                        .create_routine(&CreateRoutineInput {
                            bot_id: Some(bot.id),
                            channel_id: target_channel_id,
                            executor_bot_id: Some(bot.id),
                            slug,
                            name: name.to_owned(),
                            prompt: prompt.to_owned(),
                            schedule_kind,
                            cron_expression: cron_expr,
                            interval_seconds: interval_secs,
                            timezone_mode,
                            timezone: Some(effective_tz),
                            trigger_config: trigger_config.clone(),
                            enabled,
                            next_run_at,
                        })
                        .await?;

                    let mut webhook_configured = false;
                    let mut webhook_id = None;
                    let mut webhook_info = Value::Null;
                    if crate::spec005::routines::trigger_contains_webhook(&trigger_config) {
                        let raw_key = req
                            .arguments
                            .get("webhook")
                            .and_then(|w| w.get("key"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                crate::spec005::routines::generate_random_secret_token()
                                    .unwrap_or_else(|_| {
                                        format!(
                                            "whk_{}{}",
                                            new_uuid_v7().simple(),
                                            new_uuid_v7().simple()
                                        )
                                    })
                            });
                        let wh = r_repo
                            .create_webhook(
                                &state.config.auth_secret,
                                &bot.owner_user_id,
                                "generic",
                                &created.name,
                                created.id,
                                &raw_key,
                                None,
                            )
                            .await?;
                        let base_url =
                            crate::settings::webhooks::resolve_public_webhook_base_url(&state)
                                .await?;
                        webhook_configured = true;
                        webhook_id = Some(wh.id);
                        webhook_info = build_webhook_public_summary(&base_url, &wh);
                    }

                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "created": true,
                        "routine": created,
                        "webhookConfigured": webhook_configured,
                        "webhookId": webhook_id,
                        "webhook": webhook_info,
                        "note": if webhook_configured {
                            Some("Webhook endpoint provisioned; callbackUrl dynamically tracks Server Settings -> Webhook base URL. Call RequestRoutineWebhookSecret if you need owner approval for the bearer key.")
                        } else {
                            None
                        }
                    })))
                }
                "update" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(update) requires 'id' or 'routineId'",
                            )
                        })?;
                    let existing = resolve_bot_routine(target).await?;
                    let project_meta =
                        crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
                            &existing.trigger_config,
                        );
                    if let Some(ref meta) = project_meta
                        && meta.pending_delete
                    {
                        return Err(ApiError::conflict(
                            "routine_pending_delete",
                            "Cannot edit a project schedule that is pending deletion",
                        ));
                    }
                    let schedule_opt = req
                        .arguments
                        .get("schedule")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let trigger_opt = req.arguments.get("trigger").filter(|v| !v.is_null());
                    if project_meta.is_some() && trigger_opt.is_some() {
                        return Err(ApiError::bad_request(
                            "invalid_schedule_kind",
                            "Project schedules only support 'cron' or 'interval' schedule kinds",
                        ));
                    }

                    let mut patch = UpdateRoutineInput {
                        name: req
                            .arguments
                            .get("name")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty()),
                        prompt: req
                            .arguments
                            .get("prompt")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty()),
                        enabled: req.arguments.get("enabled").and_then(Value::as_bool),
                        ..Default::default()
                    };

                    if let Some(raw_sched) = schedule_opt {
                        let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
                        let parsed_sched =
                            crate::spec005::routines::parse_routine_schedule_str(raw_sched)?;
                        let explicit_tz_arg = req
                            .arguments
                            .get("timezone")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let effective_tz =
                            if let Some(tz) = parsed_sched.pinned_timezone.or(explicit_tz_arg) {
                                if !cal_repo.validate_iana_timezone(&tz).await? {
                                    return Err(ApiError::bad_request(
                                        "invalid_time_zone",
                                        format!("Unrecognized IANA timezone '{tz}'"),
                                    ));
                                }
                                patch.timezone_mode = Some("fixed".to_owned());
                                patch.timezone = Some(Some(tz.clone()));
                                tz
                            } else {
                                match existing
                                    .timezone
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    Some(t) => t.to_owned(),
                                    None => {
                                        cal_repo
                                            .effective_owner_time_zone(&bot.owner_user_id)
                                            .await?
                                    }
                                }
                            };
                        patch.schedule_kind = Some(parsed_sched.schedule_kind);
                        if project_meta.is_some()
                            && parsed_sched.schedule_kind == RoutineScheduleKind::Event
                        {
                            return Err(ApiError::bad_request(
                                "invalid_schedule_kind",
                                "Project schedules only support 'cron' or 'interval' schedule kinds",
                            ));
                        }
                        match parsed_sched.schedule_kind {
                            RoutineScheduleKind::Cron => {
                                let expr = parsed_sched.cron_expression.unwrap();
                                let now_local = cal_repo
                                    .utc_to_local_naive(Utc::now(), &effective_tz)
                                    .await?;
                                let parsed = validate_cron_schedules(
                                    std::slice::from_ref(&expr),
                                    now_local,
                                )?;
                                let next_local = compute_next_cron_naive(&parsed, now_local);
                                let next_utc = match next_local {
                                    Some(nl) => {
                                        Some(cal_repo.local_naive_to_utc(nl, &effective_tz).await?)
                                    }
                                    None => None,
                                };
                                patch.cron_expression = Some(Some(expr.clone()));
                                patch.interval_seconds = Some(None);
                                let mut next_cfg = if project_meta.is_some() {
                                    existing.trigger_config.clone()
                                } else {
                                    json!({})
                                };
                                if let Some(obj) = next_cfg.as_object_mut() {
                                    obj.insert("schedules".to_owned(), json!([expr]));
                                }
                                patch.trigger_config = Some(next_cfg);
                                patch.next_run_at = Some(next_utc);
                            }
                            RoutineScheduleKind::Interval => {
                                let secs = parsed_sched.interval_seconds.unwrap_or(300);
                                patch.cron_expression = Some(None);
                                patch.interval_seconds = Some(Some(secs));
                                patch.next_run_at = Some(Some(
                                    Utc::now() + chrono::Duration::seconds(i64::from(secs)),
                                ));
                            }
                            RoutineScheduleKind::Event => {
                                patch.cron_expression = Some(None);
                                patch.interval_seconds = Some(None);
                                patch.next_run_at = Some(None);
                            }
                        }
                    } else if let Some(trig) = trigger_opt {
                        let normalized_trig =
                            botseat_core::routine::parse_and_validate_automation_trigger(trig)?;
                        let embedded_crons =
                            botseat_core::routine::extract_trigger_cron_schedules(&normalized_trig);
                        if !embedded_crons.is_empty() {
                            let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
                            let mut effective_tz = match existing
                                .timezone
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                Some(t) => t.to_owned(),
                                None => {
                                    cal_repo
                                        .effective_owner_time_zone(&bot.owner_user_id)
                                        .await?
                                }
                            };
                            let mut normalized_exprs = Vec::with_capacity(embedded_crons.len());
                            for raw_c in &embedded_crons {
                                let parsed_c =
                                    crate::spec005::routines::parse_routine_schedule_str(raw_c)?;
                                if let Some(tz) = parsed_c.pinned_timezone {
                                    if !cal_repo.validate_iana_timezone(&tz).await? {
                                        return Err(ApiError::bad_request(
                                            "invalid_time_zone",
                                            format!("Unrecognized IANA timezone '{tz}'"),
                                        ));
                                    }
                                    patch.timezone_mode = Some("fixed".to_owned());
                                    patch.timezone = Some(Some(tz.clone()));
                                    effective_tz = tz;
                                }
                                let Some(expr) = parsed_c.cron_expression else {
                                    return Err(ApiError::bad_request(
                                        "invalid_automation_trigger",
                                        "Cron listener inside 'trigger' must use a 5-field cron expression or calendar shorthand (not @every); use top-level 'schedule' for interval routines",
                                    ));
                                };
                                normalized_exprs.push(expr);
                            }
                            let now_local = cal_repo
                                .utc_to_local_naive(Utc::now(), &effective_tz)
                                .await?;
                            let parsed = validate_cron_schedules(&normalized_exprs, now_local)?;
                            let next_local = compute_next_cron_naive(&parsed, now_local);
                            let next_utc = match next_local {
                                Some(nl) => {
                                    Some(cal_repo.local_naive_to_utc(nl, &effective_tz).await?)
                                }
                                None => None,
                            };
                            let mut hybrid_cfg = normalized_trig;
                            if let Some(obj) = hybrid_cfg.as_object_mut() {
                                obj.insert("schedules".to_owned(), json!(normalized_exprs));
                            }
                            patch.schedule_kind = Some(RoutineScheduleKind::Cron);
                            patch.cron_expression = Some(Some(normalized_exprs[0].clone()));
                            patch.interval_seconds = Some(None);
                            patch.trigger_config = Some(hybrid_cfg);
                            patch.next_run_at = Some(next_utc);
                        } else {
                            patch.schedule_kind = Some(RoutineScheduleKind::Event);
                            patch.cron_expression = Some(None);
                            patch.interval_seconds = Some(None);
                            patch.trigger_config = Some(normalized_trig);
                            patch.next_run_at = Some(None);
                        }
                    }

                    let mut updated = r_repo
                        .update_routine(existing.id, &patch)
                        .await?
                        .ok_or_else(|| {
                            ApiError::not_found("routine_not_found", "Routine not found")
                        })?;
                    let mut hub_synced: Option<bool> = None;
                    if let Some(ref meta) = project_meta {
                        let synced =
                            crate::enterprise::project_schedules::sync_project_routine_after_local_update(
                                &state,
                                &bot.owner_user_id,
                                &mut updated,
                                meta,
                            )
                            .await?;
                        hub_synced = Some(synced);
                    }
                    let mut webhook_info = Value::Null;
                    if crate::spec005::routines::trigger_contains_webhook(&updated.trigger_config) {
                        let hook = crate::spec005::routines::ensure_routine_generic_webhook(
                            &state,
                            &bot.owner_user_id,
                            &updated,
                        )
                        .await?;
                        let _ = r_repo
                            .set_routine_generic_webhook_enabled(updated.id, updated.enabled)
                            .await;
                        let base_url =
                            crate::settings::webhooks::resolve_public_webhook_base_url(&state)
                                .await?;
                        let mut summary = build_webhook_public_summary(&base_url, &hook);
                        if let Some(obj) = summary.as_object_mut() {
                            obj.insert(
                                "note".to_owned(),
                                json!("Webhook active; callbackUrl dynamically tracks Server Settings -> Webhook base URL. Call RequestRoutineWebhookSecret if you need owner approval for the bearer key."),
                            );
                        }
                        webhook_info = summary;
                    } else if trigger_opt.is_some() || schedule_opt.is_some() {
                        let _ = r_repo.delete_routine_generic_webhooks(updated.id).await;
                    }
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "routine": updated,
                        "hubSynced": hub_synced,
                        "webhook": webhook_info,
                    })))
                }
                "pause" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(pause) requires 'id' or 'routineId'",
                            )
                        })?;
                    let existing = resolve_bot_routine(target).await?;
                    let project_meta =
                        crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
                            &existing.trigger_config,
                        );
                    if let Some(ref meta) = project_meta
                        && meta.pending_delete
                    {
                        return Err(ApiError::conflict(
                            "routine_pending_delete",
                            "Cannot pause a project schedule that is pending deletion",
                        ));
                    }
                    let mut updated = r_repo
                        .set_routine_enabled_with_next_run(existing.id, false, None)
                        .await?
                        .ok_or_else(|| {
                            ApiError::not_found("routine_not_found", "Routine not found")
                        })?;
                    let _ = r_repo
                        .set_routine_generic_webhook_enabled(existing.id, false)
                        .await;
                    let mut hub_synced: Option<bool> = None;
                    if let Some(ref meta) = project_meta {
                        let synced =
                            crate::enterprise::project_schedules::sync_project_routine_after_local_update(
                                &state,
                                &bot.owner_user_id,
                                &mut updated,
                                meta,
                            )
                            .await?;
                        hub_synced = Some(synced);
                    }
                    state.wakeup.notify();
                    Ok(Json(
                        json!({ "ok": true, "routine": updated, "hubSynced": hub_synced }),
                    ))
                }
                "resume" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(resume) requires 'id' or 'routineId'",
                            )
                        })?;
                    let existing = resolve_bot_routine(target).await?;
                    let project_meta =
                        crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
                            &existing.trigger_config,
                        );
                    if let Some(ref meta) = project_meta
                        && meta.pending_delete
                    {
                        return Err(ApiError::conflict(
                            "routine_pending_delete",
                            "Cannot resume a project schedule that is pending deletion",
                        ));
                    }
                    let next_run = crate::spec005::routines::recompute_routine_next_run_at(
                        &state.pool,
                        &bot.owner_user_id,
                        &existing,
                    )
                    .await?;
                    let mut updated = r_repo
                        .set_routine_enabled_with_next_run(existing.id, true, Some(next_run))
                        .await?
                        .ok_or_else(|| {
                            ApiError::not_found("routine_not_found", "Routine not found")
                        })?;
                    let _ = r_repo
                        .set_routine_generic_webhook_enabled(existing.id, true)
                        .await;
                    let mut hub_synced: Option<bool> = None;
                    if let Some(ref meta) = project_meta {
                        let synced =
                            crate::enterprise::project_schedules::sync_project_routine_after_local_update(
                                &state,
                                &bot.owner_user_id,
                                &mut updated,
                                meta,
                            )
                            .await?;
                        hub_synced = Some(synced);
                    }
                    state.wakeup.notify();
                    Ok(Json(
                        json!({ "ok": true, "routine": updated, "hubSynced": hub_synced }),
                    ))
                }
                "run" | "trigger" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(run) requires 'id' or 'routineId'",
                            )
                        })?;
                    let existing = resolve_bot_routine(target).await?;
                    let exec = r_repo
                        .trigger_routine_execution(
                            existing.id,
                            RoutineExecutionKind::Test,
                            None,
                            Some(Utc::now()),
                            None,
                        )
                        .await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": true,
                        "routine": existing,
                        "execution": exec,
                    })))
                }
                "delete" => {
                    let target = req
                        .arguments
                        .get("id")
                        .or_else(|| req.arguments.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::bad_request(
                                "invalid_request",
                                "UpdateRoutine(delete) requires 'id' or 'routineId'",
                            )
                        })?;
                    let existing = resolve_bot_routine(target).await?;
                    if let Some(meta) =
                        crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
                            &existing.trigger_config,
                        )
                    {
                        let (hub_synced, pending_delete) =
                            crate::enterprise::project_schedules::delete_project_routine_with_hub_sync(
                                &state,
                                &bot.owner_user_id,
                                &existing,
                                &meta,
                            )
                            .await?;
                        state.wakeup.notify();
                        return Ok(Json(json!({
                            "ok": true,
                            "deletedId": existing.id,
                            "name": existing.name,
                            "hubSynced": hub_synced,
                            "pendingDelete": pending_delete,
                        })));
                    }
                    let deleted = r_repo.delete_routine(existing.id).await?;
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "ok": deleted,
                        "deletedId": existing.id,
                        "name": existing.name,
                    })))
                }
                other => Err(ApiError::bad_request(
                    "invalid_action",
                    format!(
                        "Unsupported UpdateRoutine action '{other}' (expected create, get, list, update, pause, resume, run, or delete)"
                    ),
                )),
            }
        })
        .await,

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
            if !crate::settings::features::is_stream_bot_replies_enabled(
                &state.pool,
                &bot.owner_user_id,
            )
            .await
            {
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
                    let raw_secret_name = req
                        .arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("SECRET_VALUE");
                    let secret_name = normalize_process_secret_name(raw_secret_name)?;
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
                        "name": secret_name,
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

        "RemapUserFormTargets" => {
            let remaps = validate_user_form_remap(&req.arguments)?;
            let mut tx = state.pool.begin().await?;
            let row: Option<(Uuid, Uuid, Value)> = sqlx::query_as(
                r#"
                SELECT id, channel_id, metadata
                FROM channel_messages
                WHERE sender_bot_id = $1
                  AND metadata->>'type' = 'user-form'
                  AND ($2::uuid IS NULL OR channel_id = $2)
                ORDER BY created_at DESC, sequence DESC
                LIMIT 1
                FOR UPDATE
                "#,
            )
            .bind(bot.id)
            .bind(effective_channel_id)
            .fetch_optional(&mut *tx)
            .await?;

            let Some((msg_id, msg_channel_id, metadata)) = row else {
                tx.rollback().await?;
                return Ok(Json(json!({
                    "ok": true,
                    "kind": "no_hold",
                    "message": "No held form fields remain for this bot; nothing was written.",
                })));
            };

            if metadata.get("userFormRemappedAt").is_some() {
                tx.rollback().await?;
                return Ok(Json(json!({
                    "ok": true,
                    "kind": "no_hold",
                    "message": "No held form fields remain for this bot; the previous hold was already consumed.",
                })));
            }

            let Some(receipt_val) = metadata.get("userFormReceipt") else {
                tx.rollback().await?;
                return Ok(Json(json!({
                    "ok": true,
                    "kind": "no_hold",
                    "message": "No held form fields remain for this bot; nothing was written.",
                })));
            };
            let mut receipt: botseat_core::chat::UserFormReceipt = match serde_json::from_value(
                receipt_val.clone(),
            ) {
                Ok(r) => r,
                Err(_) => {
                    tx.rollback().await?;
                    return Ok(Json(json!({
                        "ok": true,
                        "kind": "no_hold",
                        "message": "No held form fields remain for this bot; nothing was written.",
                    })));
                }
            };

            let held_field_ids: Vec<String> = receipt
                .fields
                .iter()
                .filter(|f| {
                    matches!(
                        f.status,
                        botseat_core::chat::UserFormReceiptStatus::Held
                            | botseat_core::chat::UserFormReceiptStatus::Pending
                    )
                })
                .map(|f| f.field_id.clone())
                .collect();
            if held_field_ids.is_empty() {
                tx.rollback().await?;
                return Ok(Json(json!({
                    "ok": true,
                    "kind": "no_hold",
                    "message": "No held form fields remain for this bot; nothing was written.",
                })));
            }

            let held_set: std::collections::BTreeSet<&str> =
                held_field_ids.iter().map(String::as_str).collect();
            let unknown_field_ids: Vec<String> = remaps
                .iter()
                .filter(|r| !held_set.contains(r.field_id.as_str()))
                .map(|r| r.field_id.clone())
                .collect();
            if !unknown_field_ids.is_empty() {
                tx.rollback().await?;
                return Ok(Json(json!({
                    "ok": true,
                    "kind": "unknown_fields",
                    "unknownFieldIds": unknown_field_ids,
                    "heldFieldIds": held_field_ids,
                    "message": format!(
                        "Unknown or non-held fieldId(s): {}. Currently held fields: {}.",
                        unknown_field_ids.join(", "),
                        held_field_ids.join(", ")
                    ),
                })));
            }

            let remapped_set: std::collections::BTreeSet<&str> =
                remaps.iter().map(|r| r.field_id.as_str()).collect();
            let mut remapped_field_ids = Vec::new();
            let mut dropped_field_ids = Vec::new();
            for field in &mut receipt.fields {
                if matches!(
                    field.status,
                    botseat_core::chat::UserFormReceiptStatus::Held
                        | botseat_core::chat::UserFormReceiptStatus::Pending
                ) {
                    if remapped_set.contains(field.field_id.as_str()) {
                        field.status = botseat_core::chat::UserFormReceiptStatus::Pending;
                        field.diagnostic = Some("pending_host_fill".to_owned());
                        remapped_field_ids.push(field.field_id.clone());
                    } else {
                        field.status = botseat_core::chat::UserFormReceiptStatus::Dropped;
                        field.diagnostic = None;
                        dropped_field_ids.push(field.field_id.clone());
                    }
                }
            }

            let mut updated_meta = metadata.as_object().cloned().unwrap_or_default();
            updated_meta.insert(
                "userFormReceipt".to_owned(),
                serde_json::to_value(&receipt).unwrap_or_else(|_| json!({})),
            );
            updated_meta.insert(
                "userFormRemappedTargets".to_owned(),
                serde_json::to_value(&remaps).unwrap_or_else(|_| json!([])),
            );
            updated_meta.insert("userFormRemappedAt".to_owned(), json!(Utc::now()));

            sqlx::query(
                "UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1",
            )
            .bind(msg_id)
            .bind(Value::Object(updated_meta))
            .execute(&mut *tx)
            .await?;

            botseat_db::EventLogRepo::append_in_tx(
                &mut tx,
                &botseat_core::models::NewEvent {
                    topic: botseat_core::event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                    entity_id: Some(msg_channel_id.to_string()),
                    payload: json!({
                        "channelId": msg_channel_id,
                        "messageId": msg_id,
                        "reason": "form-remap",
                        "userFormReceipt": receipt,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(Json(json!({
                "ok": true,
                "kind": "remapped",
                "messageId": msg_id,
                "remappedFieldIds": remapped_field_ids,
                "droppedFieldIds": dropped_field_ids,
                "remaps": remaps,
                "receipt": receipt,
            })))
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
            let target_id = req
                .arguments
                .get("target_id")
                .or_else(|| req.arguments.get("toBotId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "target_id required"))?;
            let content = req
                .arguments
                .get("message")
                .or_else(|| req.arguments.get("content"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let priority = req
                .arguments
                .get("priority")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let images: Vec<Value> = req
                .arguments
                .get("images")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if content.trim().is_empty() && images.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "SendToAgent requires non-empty 'message'",
                ));
            }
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

            if let Some(target_ch) = chat_repo.get_channel(target_id).await?
                && target_ch.kind == ChannelKind::Group
                && target_ch.archived_at.is_none()
            {
                let ch_owner = target_ch
                    .metadata
                    .get("ownerUserId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let members = group_repo.list_channel_members(target_ch.id).await?;
                if ch_owner != bot.owner_user_id || !members.iter().any(|m| m.bot_id == bot.id) {
                    return Err(ApiError::not_found(
                        "channel_not_found",
                        format!("Group channel {target_id} not found"),
                    ));
                }

                let mut msg_meta = json!({
                    "via": "SendToAgent",
                    "fromBotId": bot.id,
                    "priority": priority,
                });
                let resolved_send_project_id = resolve_effective_project_id(
                    &state.pool,
                    req.project_id.as_deref(),
                    effective_channel_id,
                )
                .await;
                if let Some(ref pid) = resolved_send_project_id
                    && let Some(obj) = msg_meta.as_object_mut()
                {
                    obj.insert("projectId".to_owned(), json!(pid));
                }
                if !workspace_refs.is_empty()
                    && let Some(obj) = msg_meta.as_object_mut()
                {
                    obj.insert("workspaceRefs".to_owned(), json!(workspace_refs));
                }
                let (posted_msg, was_duplicate) = chat_repo
                    .append_agent_message(
                        target_ch.id,
                        Some(bot.id),
                        req.run_id,
                        content,
                        None,
                        msg_meta,
                    )
                    .await?;

                let mut round_id = None;
                let mut responder_ids = Vec::new();
                if !was_duplicate {
                    let other_members: Vec<_> = members
                        .iter()
                        .filter(|m| m.bot_id != bot.id)
                        .cloned()
                        .collect();
                    if !other_members.is_empty() {
                        responder_ids = match target_ch.group_mode {
                            GroupMode::Relay => {
                                resolve_relay_responder_ids(content, &other_members)
                            }
                            GroupMode::Coordinated => {
                                let coord_id = target_ch
                                    .metadata
                                    .get("coordinatorBotId")
                                    .and_then(Value::as_str)
                                    .and_then(|s| Uuid::parse_str(s).ok())
                                    .or_else(|| members.first().map(|m| m.bot_id))
                                    .unwrap_or_else(Uuid::nil);
                                let wake_policy = target_ch
                                    .metadata
                                    .get("wakePolicy")
                                    .and_then(Value::as_str)
                                    .and_then(|s| WakePolicy::parse(s).ok())
                                    .unwrap_or(WakePolicy::ChiefFirst);
                                resolve_coordinated_responder_ids(
                                    content,
                                    &other_members,
                                    coord_id,
                                    wake_policy,
                                )
                            }
                        };
                        responder_ids.retain(|id| *id != bot.id);
                    }
                    if !responder_ids.is_empty() {
                        let (round, _) = group_repo
                            .create_round_with_deliveries(
                                target_ch.id,
                                posted_msg.id,
                                None,
                                None,
                                &responder_ids,
                            )
                            .await?;
                        round_id = Some(round.id);
                    }
                }
                state.wakeup.notify();
                return Ok(Json(json!({
                    "ok": true,
                    "targetKind": "group",
                    "channelId": target_ch.id,
                    "messageId": posted_msg.id,
                    "roundId": round_id,
                    "responderBotIds": responder_ids,
                })));
            }

            let (ch_id, msg_id) = group_repo
                .send_agent_dm_message(
                    &bot.owner_user_id,
                    bot.id,
                    target_id,
                    req.run_id,
                    content,
                    &workspace_refs,
                )
                .await?;
            if target_id != bot.id {
                let resolved_a2a_project_id = resolve_effective_project_id(
                    &state.pool,
                    req.project_id.as_deref(),
                    effective_channel_id,
                )
                .await;
                let is_a2a_reply_hop = effective_origin.as_deref() == Some("a2a")
                    && (effective_channel_id.is_none() || effective_channel_id == Some(ch_id));
                let mut wake_payload = if is_a2a_reply_hop {
                    let origin_channel_id: Option<Uuid> = sqlx::query_scalar(
                        r#"
                        SELECT payload->>'originChannelId'
                        FROM job_queue
                        WHERE queue_name = 'bot-wake'
                          AND payload->>'kind' = 'agent_dm_message'
                          AND payload->>'channelId' = $1
                        ORDER BY created_at DESC
                        LIMIT 1
                        "#,
                    )
                    .bind(ch_id.to_string())
                    .fetch_optional(&state.pool)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s: String| Uuid::parse_str(&s).ok());
                    json!({
                        "kind": "agent_dm_reply",
                        "botId": target_id,
                        "channelId": origin_channel_id,
                        "originChannelId": origin_channel_id,
                        "agentChannelId": ch_id,
                        "messageId": msg_id,
                        "fromBotId": bot.id,
                        "fromBotName": bot.name,
                        "content": content,
                        "workspaceRefs": workspace_refs,
                    })
                } else {
                    json!({
                        "kind": "agent_dm_message",
                        "botId": target_id,
                        "channelId": ch_id,
                        "messageId": msg_id,
                        "fromBotId": bot.id,
                        "fromBotName": bot.name,
                        "originChannelId": effective_channel_id,
                        "content": content,
                        "workspaceRefs": workspace_refs,
                        "priority": priority,
                    })
                };
                if let Some(ref pid) = resolved_a2a_project_id
                    && let Some(obj) = wake_payload.as_object_mut()
                {
                    obj.insert("projectId".to_owned(), json!(pid));
                }
                let mut wake_job = EnqueueJob::new(JobQueueName::BotWake, wake_payload);
                wake_job.dedupe_key = Some(format!(
                    "{}:{msg_id}",
                    if is_a2a_reply_hop {
                        "agent-dm-reply"
                    } else {
                        "agent-dm"
                    }
                ));
                let _ = JobQueueRepo::new(state.pool.clone())
                    .enqueue_deduped(&wake_job)
                    .await?;
            }
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "targetKind": "agent",
                "channelId": ch_id,
                "messageId": msg_id,
                "priority": priority,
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
            let is_enterprise_space = bot.space_type == SpaceType::Enterprise
                || state.config.space_env.space_type == SpaceType::Enterprise;
            let raw_explicit_profile = req
                .arguments
                .get("executorProfile")
                .or_else(|| req.arguments.get("executor_profile"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let raw_model = req
                .arguments
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if (raw_model.is_some() || raw_explicit_profile.is_some()) && is_enterprise_space {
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

            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let spec023 = botseat_db::Spec023Repo::new(state.pool.clone());

            // Spec 023 §2.3.2 & §3.3.1: `Task(resume)` continues an existing subagent & task in place.
            if let Some(resume_raw) = req
                .arguments
                .get("resume")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let resume_sid = Uuid::parse_str(resume_raw).map_err(|_| {
                    ApiError::bad_request("invalid_request", "resume must be a valid subagent UUID")
                })?;
                let existing_sub = group_repo
                    .get_subagent(resume_sid)
                    .await?
                    .filter(|s| s.parent_bot_id == bot.id)
                    .ok_or_else(|| {
                        ApiError::not_found("subagent_not_found", "Subagent to resume not found")
                    })?;
                if let (Some(eff_ch), Some(sub_ch)) =
                    (effective_channel_id, existing_sub.parent_channel_id)
                    && eff_ch != sub_ch
                {
                    return Err(ApiError::not_found(
                        "subagent_not_found",
                        "Subagent does not belong to this channel",
                    ));
                }

                let steer_cid = req
                    .arguments
                    .get("launchCallId")
                    .and_then(Value::as_str)
                    .map(|c| format!("task-resume:{c}"))
                    .unwrap_or_else(|| format!("task-resume:{}", Uuid::now_v7().simple()));

                if let Some(tid) = existing_sub.task_id {
                    let outcome = spec023
                        .steer_or_resume_task(
                            bot.id,
                            tid,
                            &bot.owner_user_id,
                            bot.ownership_epoch,
                            None,
                            &steer_cid,
                            prompt,
                        )
                        .await?;
                    state.wakeup.notify();
                    return Ok(Json(json!({
                        "ok": true,
                        "resumed": outcome.delivery == "resumed",
                        "delivery": outcome.delivery,
                        "taskId": outcome.task.id,
                        "task": outcome.task,
                        "subagent": existing_sub,
                        "agentId": existing_sub.id,
                    })));
                }

                // Internal non-task subagent resume
                if matches!(existing_sub.status.as_str(), "stopped" | "cancelled") {
                    return Err(ApiError::conflict(
                        "task_version_conflict",
                        "Cancelled subagent cannot be resumed",
                    ));
                }
                let (msg, _) = spec023
                    .enqueue_subagent_message(
                        existing_sub.id,
                        None,
                        botseat_core::enums::SubagentMessageSenderKind::ParentAgent,
                        &steer_cid,
                        prompt,
                    )
                    .await?;
                if matches!(existing_sub.status.as_str(), "completed" | "failed") {
                    let next_gen = existing_sub.task_generation.unwrap_or(1) + 1;
                    sqlx::query(
                        "UPDATE subagents SET status = 'queued', task_generation = $2, current_run_id = NULL, error = NULL, updated_at = now() WHERE id = $1",
                    )
                    .bind(existing_sub.id)
                    .bind(next_gen)
                    .execute(&state.pool)
                    .await?;
                    let mut wake_job = botseat_core::models::EnqueueJob::new(
                        botseat_core::enums::JobQueueName::BotWake,
                        json!({
                            "kind": "subagent_run",
                            "subagentId": existing_sub.id,
                            "parentBotId": bot.id,
                            "taskGeneration": next_gen,
                            "resumed": true,
                        }),
                    );
                    wake_job.dedupe_key = Some(format!(
                        "subagent-run:{}:g{next_gen}:resume",
                        existing_sub.id
                    ));
                    let _ = botseat_db::JobQueueRepo::new(state.pool.clone())
                        .enqueue_deduped(&wake_job)
                        .await?;
                }
                state.wakeup.notify();
                return Ok(Json(json!({
                    "ok": true,
                    "resumed": true,
                    "subagent": existing_sub,
                    "agentId": existing_sub.id,
                    "messageId": msg.id,
                })));
            }

            let raw_type = req
                .arguments
                .get("subagent_type")
                .or_else(|| req.arguments.get("subagentType"))
                .and_then(Value::as_str);
            let canonical_type = normalize_subagent_type(raw_type);
            if canonical_type == SubagentType::ComputerUse && !task_cfg.is_graphical_available() {
                return Err(ApiError::conflict(
                    "graphical_worker_unavailable",
                    "Browser and desktop workers are unavailable on this computer.",
                ));
            }

            let (resolved_model, resolved_profile, resolved_provider, resolved_reasoning) =
                if is_enterprise_space {
                    (None, None, None, None)
                } else if let Some(resolved) = resolve_executor_profile(
                    &task_cfg,
                    canonical_type,
                    raw_explicit_profile,
                    raw_model,
                )? {
                    (
                        Some(resolved.model_id),
                        Some(resolved.profile_name),
                        Some(resolved.provider_id),
                        Some(resolved.reasoning.as_str().to_owned()),
                    )
                } else {
                    (raw_model.map(str::to_owned), None, None, None)
                };

            let reminder = build_parent_tool_reminder(prompt, canonical_type);
            let parent_run_id = req.run_id.unwrap_or_else(Uuid::now_v7);
            let call_id = req
                .arguments
                .get("launchCallId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call-{}", Uuid::now_v7().simple()));
            let description = req.arguments.get("description").and_then(Value::as_str);

            // Determine whether this Task represents a user-facing assignment (persisted in `bot_tasks`)
            // vs an internal auxiliary / routine / group execution (stays hidden in `subagents` only).
            let internal_auxiliary = req
                .arguments
                .get("internalAuxiliary")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || canonical_type.is_zero_tool();
            let channel_kind_opt: Option<String> = if let Some(cid) = effective_channel_id {
                sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
                    .bind(cid)
                    .fetch_optional(&state.pool)
                    .await?
            } else {
                None
            };
            let run_meta: Option<(String, Option<Uuid>)> = if let Some(rid) = req.run_id {
                sqlx::query("SELECT origin, user_message_id FROM runs WHERE id = $1")
                    .bind(rid)
                    .fetch_optional(&state.pool)
                    .await?
                    .map(|r| {
                        (
                            r.try_get::<String, _>("origin").unwrap_or_default(),
                            r.try_get::<Option<Uuid>, _>("user_message_id")
                                .ok()
                                .flatten(),
                        )
                    })
            } else {
                None
            };
            let is_routine_or_group = matches!(
                run_meta.as_ref().map(|(o, _)| o.as_str()),
                Some("routine" | "curation" | "group" | "voice_digest_silent" | "automation")
            ) || matches!(
                req.run_origin.as_deref(),
                Some("routine" | "curation" | "group" | "voice_digest_silent" | "automation")
            );
            let is_user_facing = !internal_auxiliary
                && !is_routine_or_group
                && matches!(
                    channel_kind_opt.as_deref(),
                    Some("bot_dm" | "bot_side_chat")
                );

            if is_user_facing && let Some(origin_cid) = effective_channel_id {
                let origin_msg_id = req
                    .user_message_id
                    .or_else(|| run_meta.and_then(|(_, umid)| umid));
                let delivery_mode = if let Some(umid) = origin_msg_id {
                    sqlx::query_scalar::<_, Option<String>>(
                        "SELECT metadata->>'deliveryMode' FROM channel_messages WHERE id = $1",
                    )
                    .bind(umid)
                    .fetch_optional(&state.pool)
                    .await?
                    .flatten()
                    .and_then(|s| s.parse::<botseat_core::enums::BotTaskDeliveryMode>().ok())
                    .unwrap_or(botseat_core::enums::BotTaskDeliveryMode::Panel)
                } else {
                    botseat_core::enums::BotTaskDeliveryMode::Panel
                };
                let next_assignment_no: i32 = if let Some(umid) = origin_msg_id {
                    sqlx::query_scalar(
                        "SELECT COALESCE(MAX(assignment_no), 0) + 1 FROM bot_tasks WHERE origin_channel_id = $1 AND origin_message_id = $2",
                    )
                    .bind(origin_cid)
                    .bind(umid)
                    .fetch_one(&state.pool)
                    .await?
                } else {
                    1
                };
                let (task, sub, _dup) = spec023
                    .create_task_with_subagent(&botseat_db::CreateTaskWithSubagentInput {
                        bot_id: bot.id,
                        owner_user_id: bot.owner_user_id.clone(),
                        ownership_epoch: bot.ownership_epoch,
                        origin_channel_id: origin_cid,
                        origin_message_id: origin_msg_id,
                        assignment_no: next_assignment_no,
                        delivery_mode,
                        parent_run_id,
                        launch_call_id: call_id,
                        raw_subagent_type: raw_type.map(str::to_owned),
                        title: description.map(str::to_owned),
                        prompt: prompt.to_owned(),
                        model: resolved_model,
                        executor_profile: resolved_profile,
                        inference_provider: resolved_provider,
                        inference_reasoning: resolved_reasoning,
                    })
                    .await?;
                state.wakeup.notify();
                return Ok(Json(json!({
                    "ok": true,
                    "taskId": task.id,
                    "task": task,
                    "subagent": sub,
                    "subagentId": sub.id,
                    "agentId": sub.id,
                    "systemReminder": reminder,
                })));
            }

            let sub = group_repo
                .create_subagent_with_profile(
                    bot.id,
                    parent_run_id,
                    effective_channel_id,
                    &call_id,
                    raw_type,
                    description,
                    prompt,
                    resolved_model.as_deref(),
                    resolved_profile.as_deref(),
                    resolved_provider.as_deref(),
                    resolved_reasoning.as_deref(),
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "subagent": sub,
                "agentId": sub.id,
                "systemReminder": reminder,
            })))
        }

        "CheckSubagent" => {
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let raw_sid = req
                .arguments
                .get("subagent_id")
                .or_else(|| req.arguments.get("subagentId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if let Some(sid_str) = raw_sid {
                let sid = Uuid::parse_str(sid_str).map_err(|_| {
                    ApiError::bad_request("invalid_request", "subagent_id must be a valid UUID")
                })?;
                let sub = group_repo
                    .get_subagent(sid)
                    .await?
                    .filter(|s| s.parent_bot_id == bot.id)
                    .ok_or_else(|| {
                        ApiError::not_found("subagent_not_found", "Subagent not found")
                    })?;
                return Ok(Json(json!({
                    "ok": true,
                    "subagent": sub,
                    "taskId": sub.task_id,
                })));
            }

            // Omit `subagent_id` to enumerate all active subagents for this bot (scoped to channel when present)
            let rows = sqlx::query(
                r#"
                SELECT id, subagent_type, description, status, task_id, task_generation,
                       parent_channel_id, current_run_id, created_at, updated_at
                FROM subagents
                WHERE parent_bot_id = $1
                  AND ($2::uuid IS NULL OR parent_channel_id = $2)
                  AND status IN ('queued', 'running', 'waiting')
                ORDER BY created_at ASC
                LIMIT 50
                "#,
            )
            .bind(bot.id)
            .bind(effective_channel_id)
            .fetch_all(&state.pool)
            .await?;

            let list: Vec<Value> = rows
                .iter()
                .map(|r| {
                    json!({
                        "id": r.try_get::<Uuid, _>("id").ok(),
                        "subagentId": r.try_get::<Uuid, _>("id").ok(),
                        "subagentType": r.try_get::<String, _>("subagent_type").ok(),
                        "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                        "status": r.try_get::<String, _>("status").ok(),
                        "taskId": r.try_get::<Option<Uuid>, _>("task_id").ok().flatten(),
                        "taskGeneration": r.try_get::<Option<i64>, _>("task_generation").ok().flatten(),
                        "parentChannelId": r.try_get::<Option<Uuid>, _>("parent_channel_id").ok().flatten(),
                        "currentRunId": r.try_get::<Option<Uuid>, _>("current_run_id").ok().flatten(),
                        "createdAt": r.try_get::<chrono::DateTime<chrono::Utc>, _>("created_at").ok(),
                        "updatedAt": r.try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at").ok(),
                    })
                })
                .collect();
            Ok(Json(json!({ "ok": true, "subagents": list })))
        }

        "StopSubagent" => {
            let stop_all = req
                .arguments
                .get("all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw_sid = req
                .arguments
                .get("subagentId")
                .or_else(|| req.arguments.get("subagent_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if stop_all && raw_sid.is_some() {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "Provide either subagentId or all: true, not both",
                ));
            }
            if !stop_all && raw_sid.is_none() {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "subagentId or all: true is required",
                ));
            }

            if stop_all {
                let active_ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"
                    SELECT id
                    FROM subagents
                    WHERE parent_bot_id = $1
                      AND ($2::uuid IS NULL OR parent_channel_id = $2)
                      AND status IN ('queued', 'running', 'waiting')
                    "#,
                )
                .bind(bot.id)
                .bind(effective_channel_id)
                .fetch_all(&state.pool)
                .await?;
                let stopped = crate::stop::stop_specific_subagents(
                    &state,
                    &active_ids,
                    "stopped_all_by_parent",
                )
                .await
                .map_err(|e| ApiError::unavailable("cancel_transport_pending", e))?;
                return Ok(Json(json!({
                    "ok": true,
                    "all": true,
                    "stoppedSubagentIds": stopped,
                })));
            }

            let sid = Uuid::parse_str(raw_sid.unwrap()).map_err(|_| {
                ApiError::bad_request("invalid_request", "subagentId must be a valid UUID")
            })?;
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let sub = group_repo
                .get_subagent(sid)
                .await?
                .filter(|s| s.parent_bot_id == bot.id)
                .ok_or_else(|| ApiError::not_found("subagent_not_found", "Subagent not found"))?;

            let stopped =
                crate::stop::stop_specific_subagents(&state, &[sub.id], "stopped_by_parent")
                    .await
                    .map_err(|e| ApiError::unavailable("cancel_transport_pending", e))?;
            let updated = group_repo.get_subagent(sub.id).await?.unwrap_or(sub);
            Ok(Json(json!({
                "ok": true,
                "subagent": updated,
                "stoppedSubagentIds": stopped,
            })))
        }

        "MessageSubagent" => {
            let sid = req
                .arguments
                .get("subagent_id")
                .or_else(|| req.arguments.get("subagentId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_request", "subagent_id (or subagentId) required")
                })?;
            let message_text = req
                .arguments
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::bad_request("invalid_request", "message required"))?;
            let group_repo = Spec005GroupRepo::new(state.pool.clone());
            let sub = group_repo
                .get_subagent(sid)
                .await?
                .filter(|s| s.parent_bot_id == bot.id)
                .ok_or_else(|| ApiError::not_found("subagent_not_found", "Subagent not found"))?;

            if matches!(
                sub.status.as_str(),
                "completed" | "failed" | "stopped" | "cancelled"
            ) {
                return Err(ApiError::conflict(
                    "subagent_already_finished",
                    format!(
                        "Subagent {} has already finished (status: {}). Use Task with resume to continue it.",
                        sub.id, sub.status
                    ),
                ));
            }

            let client_id = req
                .arguments
                .get("clientId")
                .or_else(|| req.arguments.get("callId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("msg-sub:{}", Uuid::now_v7().simple()));
            let spec023 = botseat_db::Spec023Repo::new(state.pool.clone());
            let (saved_msg, was_dup) = spec023
                .enqueue_subagent_message(
                    sub.id,
                    sub.task_id,
                    botseat_core::enums::SubagentMessageSenderKind::ParentAgent,
                    &client_id,
                    message_text,
                )
                .await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "accepted": true,
                "duplicate": was_dup,
                "subagentId": sub.id,
                "taskId": sub.task_id,
                "messageId": saved_msg.id,
                "sequence": saved_msg.sequence,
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
            let online_set = state.host_bridge.relay.online_machine_ids().await;
            let is_ent = state.config.is_enterprise();
            let scope_id = bot.id.to_string();
            let mut items = Vec::with_capacity(machines.len());
            for m in machines {
                let effective_online = online_set.contains(&m.machine_id);
                let caps: botseat_core::host_bridge::HostMachineCapabilities =
                    serde_json::from_value(m.capabilities.clone()).unwrap_or_default();
                let screen =
                    if is_ent || m.device_kind != botseat_core::enums::HostDeviceKind::Desktop {
                        "unavailable".to_owned()
                    } else {
                        caps.screen
                            .as_ref()
                            .map(botseat_core::host_bridge::HostScreenCapability::effective_status)
                            .unwrap_or("off")
                            .to_owned()
                    };
                let messages = if is_ent
                    || m.device_kind != botseat_core::enums::HostDeviceKind::Desktop
                {
                    if is_ent {
                        "unavailable".to_owned()
                    } else {
                        "unsupported".to_owned()
                    }
                } else {
                    caps.messages()
                        .as_ref()
                        .map(botseat_core::host_bridge::HostMessagesCapability::effective_status)
                        .unwrap_or("unsupported")
                        .to_owned()
                };
                let grants = repo.list_active_grants_for_machine(m.id).await?;
                let has_history = repo.has_any_grant_for_machine(m.id).await?;
                let matching =
                    |pred: &dyn Fn(&botseat_core::models::HostMachineGrant) -> bool| -> bool {
                        if is_ent || has_history {
                            grants
                                .iter()
                                .filter(|g| g.scope_type != "bot" || g.scope_id == scope_id)
                                .any(pred)
                        } else {
                            m.enabled
                        }
                    };
                items.push(json!({
                    "id": m.id,
                    "machineId": m.machine_id,
                    "name": m.display_name,
                    "label": m.display_name,
                    "deviceKind": m.device_kind.as_str(),
                    "transport": m.transport,
                    "bridgeUrl": m.bridge_url,
                    "enabled": m.enabled,
                    "online": effective_online,
                    "connected": effective_online,
                    "screen": screen,
                    "messages": messages,
                    "allowHostShell": matching(&|g| g.allow_host_shell),
                    "allowFileTransfer": matching(&|g| g.allow_file_transfer),
                    "allowBrowserEgress": matching(&|g| g.allow_browser_egress),
                    "lastSeenAt": m.last_seen_at,
                }));
            }
            Ok(Json(json!({
                "ok": true,
                "result": { "machines": items }
            })))
        }

        "Shell" => {
            let machine_id_str = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "machine_id_required",
                        "Host Shell via internal tools requires a non-empty 'machineId'",
                    )
                })?;
            let machine_id = Uuid::parse_str(machine_id_str).map_err(|_| {
                ApiError::bad_request("invalid_machine_id", "machineId must be a valid UUID")
            })?;
            let command = req
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_tool_args", "Shell requires non-empty 'command'")
                })?
                .to_owned();
            let cwd = req
                .arguments
                .get("working_directory")
                .or_else(|| req.arguments.get("cwd"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let timeout_ms = req
                .arguments
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .unwrap_or(60_000)
                .clamp(1_000, 300_000);
            let block_until_ms = req
                .arguments
                .get("block_until_ms")
                .or_else(|| req.arguments.get("blockUntilMs"))
                .and_then(Value::as_u64)
                .unwrap_or(30_000)
                .min(120_000);

            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let machine = repo
                .get_host_machine_by_any_id(machine_id)
                .await?
                .ok_or_else(|| {
                    ApiError::not_found("machine_not_found", "Host machine not found")
                })?;
            let enforce_grant =
                state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;
            let scope_id = bot.id.to_string();
            crate::host_bridge::grants::HostMachineGrantService::assert_authorized(
                &state.pool,
                state.config.is_enterprise(),
                &machine,
                &crate::host_bridge::grants::GrantAuthRequest {
                    owner_user_id: &bot.owner_user_id,
                    scope_type: if enforce_grant { Some("bot") } else { None },
                    scope_id: if enforce_grant {
                        Some(scope_id.as_str())
                    } else {
                        None
                    },
                    capability: Some("host_shell"),
                    require_browser_egress: false,
                    require_host_shell: true,
                    require_file_transfer: false,
                    enforce_grant,
                },
            )
            .await?;

            let job_id = new_uuid_v7();
            state
                .host_bridge
                .host_jobs
                .register_job(job_id, machine.machine_id, None)
                .await;

            let spawn_body = json!({
                "jobId": job_id,
                "botId": bot.id,
                "scopeType": "bot",
                "scopeId": scope_id,
                "command": command,
                "cwd": cwd,
                "timeoutMs": timeout_ms,
            });
            let spawn_resp = crate::host_bridge::routes::forward_to_host_machine(
                &state,
                &machine,
                crate::host_bridge::RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/shell".to_owned(),
                    headers: std::collections::HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: bytes::Bytes::from(serde_json::to_vec(&spawn_body).unwrap_or_default()),
                    timeout: std::time::Duration::from_secs(20),
                },
            )
            .await?;
            if spawn_resp.status >= 400 {
                return Err(ApiError::custom(
                    axum::http::StatusCode::from_u16(spawn_resp.status)
                        .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                    "host_shell_failed",
                    String::from_utf8_lossy(&spawn_resp.body).into_owned(),
                    false,
                ));
            }
            let mut latest: Value = serde_json::from_slice(&spawn_resp.body).unwrap_or_else(|_| {
                json!({ "jobId": job_id, "machineId": machine.machine_id, "status": "running" })
            });

            if block_until_ms > 0 && latest.get("status").and_then(Value::as_str) == Some("running")
            {
                let deadline =
                    std::time::Instant::now() + std::time::Duration::from_millis(block_until_ms);
                while std::time::Instant::now() < deadline {
                    if let Some(tracked) = state.host_bridge.host_jobs.get_job(job_id).await
                        && tracked.revoked
                    {
                        latest = json!({
                            "jobId": job_id,
                            "machineId": machine.machine_id,
                            "status": "revoked",
                            "stdout": "",
                            "stderr": "Host shell job revoked and terminated",
                            "truncated": false,
                        });
                        break;
                    }
                    let remaining_ms = deadline
                        .saturating_duration_since(std::time::Instant::now())
                        .as_millis()
                        .min(20_000) as u64;
                    if remaining_ms == 0 {
                        break;
                    }
                    let await_res = crate::host_bridge::routes::forward_to_host_machine(
                        &state,
                        &machine,
                        crate::host_bridge::RelayForwardRequest {
                            method: "POST".to_owned(),
                            path: "/v1/await-shell".to_owned(),
                            headers: std::collections::HashMap::from([(
                                "content-type".to_owned(),
                                "application/json".to_owned(),
                            )]),
                            body: bytes::Bytes::from(
                                serde_json::to_vec(&json!({
                                    "jobId": job_id,
                                    "waitMs": remaining_ms,
                                }))
                                .unwrap_or_default(),
                            ),
                            timeout: std::time::Duration::from_millis(remaining_ms + 5_000),
                        },
                    )
                    .await;
                    match await_res {
                        Ok(resp) if resp.status < 400 => {
                            latest = serde_json::from_slice(&resp.body).unwrap_or(latest);
                            if latest.get("status").and_then(Value::as_str) != Some("running") {
                                break;
                            }
                        }
                        Err(_) => {
                            if let Some(tracked) = state.host_bridge.host_jobs.get_job(job_id).await
                                && tracked.revoked
                            {
                                latest = json!({
                                    "jobId": job_id,
                                    "machineId": machine.machine_id,
                                    "status": "revoked",
                                    "stdout": "",
                                    "stderr": "Host shell job revoked and terminated",
                                    "truncated": false,
                                });
                            }
                            break;
                        }
                        Ok(_) => break,
                    }
                }
            }

            Ok(Json(json!({ "ok": true, "result": latest })))
        }

        "AwaitShell" => {
            let machine_id = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_machine_id",
                        "AwaitShell requires a valid UUID 'machineId'",
                    )
                })?;
            let job_id = req
                .arguments
                .get("jobId")
                .or_else(|| req.arguments.get("shell_id"))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_job_id",
                        "AwaitShell requires a valid UUID 'jobId' (or 'shell_id')",
                    )
                })?;
            let cancel = req
                .arguments
                .get("cancel")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let wait_ms = req
                .arguments
                .get("waitMs")
                .or_else(|| req.arguments.get("block_until_ms"))
                .and_then(Value::as_u64)
                .unwrap_or(5_000)
                .min(25_000);

            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let machine = repo
                .get_host_machine_by_any_id(machine_id)
                .await?
                .ok_or_else(|| {
                    ApiError::not_found("machine_not_found", "Host machine not found")
                })?;
            if machine.owner_user_id != bot.owner_user_id {
                return Err(ApiError::forbidden(
                    "env_host_machine_unauthorized",
                    "Host machine does not belong to this bot's owner",
                ));
            }
            if let Some(tracked) = state.host_bridge.host_jobs.get_job(job_id).await
                && tracked.revoked
            {
                return Ok(Json(json!({
                    "ok": true,
                    "result": {
                        "jobId": job_id,
                        "machineId": machine.machine_id,
                        "status": "revoked",
                        "stdout": "",
                        "stderr": "Host shell job revoked and terminated",
                        "truncated": false,
                    }
                })));
            }
            let payload = if cancel {
                let _ = state
                    .host_bridge
                    .host_jobs
                    .mark_job_cancelled(machine.machine_id, job_id, false)
                    .await;
                json!({ "jobId": job_id, "cancel": true })
            } else {
                json!({ "jobId": job_id, "waitMs": wait_ms })
            };
            let resp = crate::host_bridge::routes::forward_to_host_machine(
                &state,
                &machine,
                crate::host_bridge::RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/await-shell".to_owned(),
                    headers: std::collections::HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: bytes::Bytes::from(serde_json::to_vec(&payload).unwrap_or_default()),
                    timeout: std::time::Duration::from_millis(wait_ms + 5_000),
                },
            )
            .await?;
            let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({}));
            Ok(Json(json!({ "ok": true, "result": parsed })))
        }

        "CopyToBox" => {
            let machine_id = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_machine_id",
                        "CopyToBox requires a valid UUID 'machineId'",
                    )
                })?;
            let computer_path = req
                .arguments
                .get("computer_path")
                .or_else(|| req.arguments.get("hostPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_tool_args",
                        "CopyToBox requires non-empty 'computer_path'",
                    )
                })?
                .to_owned();
            let file_name = std::path::Path::new(&computer_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("upload.bin");
            let box_path = req
                .arguments
                .get("box_path")
                .or_else(|| req.arguments.get("boxPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("/workspace/uploads/{file_name}"));
            let declared_bytes = req
                .arguments
                .get("byteSize")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if declared_bytes > botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES {
                return Err(ApiError::payload_too_large(
                    "file_transfer_too_large",
                    "Requested file exceeds 256 MiB transfer limit",
                ));
            }

            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let machine = repo
                .get_host_machine_by_any_id(machine_id)
                .await?
                .ok_or_else(|| {
                    ApiError::not_found("machine_not_found", "Host machine not found")
                })?;
            let enforce_grant =
                state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;
            let scope_id = bot.id.to_string();
            crate::host_bridge::grants::HostMachineGrantService::assert_authorized(
                &state.pool,
                state.config.is_enterprise(),
                &machine,
                &crate::host_bridge::grants::GrantAuthRequest {
                    owner_user_id: &bot.owner_user_id,
                    scope_type: if enforce_grant { Some("bot") } else { None },
                    scope_id: if enforce_grant {
                        Some(scope_id.as_str())
                    } else {
                        None
                    },
                    capability: Some("file_transfer"),
                    require_browser_egress: false,
                    require_host_shell: false,
                    require_file_transfer: true,
                    enforce_grant,
                },
            )
            .await?;

            let transfer_id = state
                .host_bridge
                .host_jobs
                .create_transfer(crate::host_bridge::host_jobs::CreateTransferInput {
                    machine_id: machine.machine_id,
                    direction: botseat_core::host_bridge::FileTransferDirection::CopyToBox,
                    host_path: computer_path.clone(),
                    box_path: box_path.clone(),
                    declared_bytes,
                    expected_sha256: None,
                    scope_type: Some("bot".to_owned()),
                    scope_id: Some(scope_id),
                })
                .await?;

            let cmd_body = json!({
                "transferId": transfer_id,
                "direction": "copy_to_box",
                "hostPath": computer_path,
                "boxPath": box_path,
                "byteSize": declared_bytes,
            });
            let relay_resp = crate::host_bridge::routes::forward_to_host_machine(
                &state,
                &machine,
                crate::host_bridge::RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/file-transfer".to_owned(),
                    headers: std::collections::HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: bytes::Bytes::from(serde_json::to_vec(&cmd_body).unwrap_or_default()),
                    timeout: std::time::Duration::from_secs(120),
                },
            )
            .await?;
            if relay_resp.status == 413 {
                state.host_bridge.host_jobs.fail_transfer(transfer_id).await;
                return Err(ApiError::payload_too_large(
                    "file_transfer_too_large",
                    "Host file exceeds 256 MiB transfer limit",
                ));
            }
            if relay_resp.status >= 400 {
                state.host_bridge.host_jobs.fail_transfer(transfer_id).await;
                return Err(ApiError::custom(
                    axum::http::StatusCode::from_u16(relay_resp.status)
                        .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                    "file_transfer_failed",
                    String::from_utf8_lossy(&relay_resp.body).into_owned(),
                    false,
                ));
            }
            let host_out: Value =
                serde_json::from_slice(&relay_resp.body).unwrap_or_else(|_| json!({}));
            Ok(Json(json!({
                "ok": true,
                "result": {
                    "transferId": transfer_id,
                    "machineId": machine.machine_id,
                    "computerPath": computer_path,
                    "boxPath": box_path,
                    "byteSize": host_out.get("byteSize").and_then(Value::as_u64).unwrap_or(0),
                    "sha256": host_out.get("sha256").and_then(Value::as_str).unwrap_or(""),
                    "downloadEndpoint": format!(
                        "/api/internal/machines/{}/bridge/v1/file-transfer/{}",
                        machine.machine_id, transfer_id
                    ),
                }
            })))
        }

        "CopyFromBox" => {
            let machine_id = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_machine_id",
                        "CopyFromBox requires a valid UUID 'machineId'",
                    )
                })?;
            let box_path = req
                .arguments
                .get("box_path")
                .or_else(|| req.arguments.get("boxPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_tool_args",
                        "CopyFromBox requires non-empty 'box_path'",
                    )
                })?
                .to_owned();
            let file_name = std::path::Path::new(&box_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("download.bin");
            let computer_path = req
                .arguments
                .get("computer_path")
                .or_else(|| req.arguments.get("hostPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("./{file_name}"));

            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let machine = repo
                .get_host_machine_by_any_id(machine_id)
                .await?
                .ok_or_else(|| {
                    ApiError::not_found("machine_not_found", "Host machine not found")
                })?;
            let enforce_grant =
                state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;
            let scope_id = bot.id.to_string();
            crate::host_bridge::grants::HostMachineGrantService::assert_authorized(
                &state.pool,
                state.config.is_enterprise(),
                &machine,
                &crate::host_bridge::grants::GrantAuthRequest {
                    owner_user_id: &bot.owner_user_id,
                    scope_type: if enforce_grant { Some("bot") } else { None },
                    scope_id: if enforce_grant {
                        Some(scope_id.as_str())
                    } else {
                        None
                    },
                    capability: Some("file_transfer"),
                    require_browser_egress: false,
                    require_host_shell: false,
                    require_file_transfer: true,
                    enforce_grant,
                },
            )
            .await?;

            // Streaming two-step mode for worker sandbox uploads up to 256 MiB: allocate staging slot
            // under the chat tool's Personal/Enterprise authorization policy and return the binary PUT endpoint.
            if req
                .arguments
                .get("initUpload")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                let declared_bytes = req
                    .arguments
                    .get("byteSize")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if declared_bytes > botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES {
                    return Err(ApiError::payload_too_large(
                        "file_transfer_too_large",
                        "Box file exceeds 256 MiB transfer limit",
                    ));
                }
                let tid = state
                    .host_bridge
                    .host_jobs
                    .create_transfer(crate::host_bridge::host_jobs::CreateTransferInput {
                        machine_id: machine.machine_id,
                        direction: botseat_core::host_bridge::FileTransferDirection::CopyFromBox,
                        host_path: computer_path.clone(),
                        box_path: box_path.clone(),
                        declared_bytes,
                        expected_sha256: None,
                        scope_type: Some("bot".to_owned()),
                        scope_id: Some(scope_id),
                    })
                    .await?;
                return Ok(Json(json!({
                    "ok": true,
                    "result": {
                        "transferId": tid,
                        "machineId": machine.machine_id,
                        "computerPath": computer_path,
                        "boxPath": box_path,
                        "uploadEndpoint": format!(
                            "/api/internal/machines/{}/bridge/v1/file-transfer/{}",
                            machine.machine_id, tid
                        ),
                    }
                })));
            }

            // If caller passed inline `contentBase64` (e.g., from direct test),
            // stage it via `host_jobs` and trigger the host pull immediately.
            let inline_bytes = if let Some(b64) =
                req.arguments.get("contentBase64").and_then(Value::as_str)
            {
                use base64::Engine as _;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .map_err(|e| {
                        ApiError::bad_request("invalid_base64", format!("Bad contentBase64: {e}"))
                    })?;
                if decoded.len() as u64 > botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES {
                    return Err(ApiError::payload_too_large(
                        "file_transfer_too_large",
                        "Box file exceeds 256 MiB transfer limit",
                    ));
                }
                Some(decoded)
            } else {
                None
            };

            let transfer_id = if let Some(existing_tid) = req
                .arguments
                .get("transferId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
            {
                existing_tid
            } else {
                let tid = state
                    .host_bridge
                    .host_jobs
                    .create_transfer(crate::host_bridge::host_jobs::CreateTransferInput {
                        machine_id: machine.machine_id,
                        direction: botseat_core::host_bridge::FileTransferDirection::CopyFromBox,
                        host_path: computer_path.clone(),
                        box_path: box_path.clone(),
                        declared_bytes: inline_bytes.as_ref().map(|b| b.len() as u64).unwrap_or(0),
                        expected_sha256: None,
                        scope_type: Some("bot".to_owned()),
                        scope_id: Some(scope_id),
                    })
                    .await?;
                if let Some(bytes_vec) = inline_bytes {
                    let stream =
                        futures_util::stream::iter(vec![Ok::<bytes::Bytes, std::io::Error>(
                            bytes::Bytes::from(bytes_vec),
                        )]);
                    let _ = state
                        .host_bridge
                        .host_jobs
                        .write_transfer_stream(machine.machine_id, tid, stream)
                        .await?;
                } else {
                    return Err(ApiError::bad_request(
                        "box_file_not_staged",
                        "CopyFromBox requires a staged box transferId or active sandbox upload",
                    ));
                }
                tid
            };

            let cmd_body = json!({
                "transferId": transfer_id,
                "direction": "copy_from_box",
                "hostPath": computer_path,
                "boxPath": box_path,
            });
            let relay_resp = crate::host_bridge::routes::forward_to_host_machine(
                &state,
                &machine,
                crate::host_bridge::RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/file-transfer".to_owned(),
                    headers: std::collections::HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: bytes::Bytes::from(serde_json::to_vec(&cmd_body).unwrap_or_default()),
                    timeout: std::time::Duration::from_secs(120),
                },
            )
            .await?;
            if relay_resp.status >= 400 {
                return Err(ApiError::custom(
                    axum::http::StatusCode::from_u16(relay_resp.status)
                        .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                    "file_transfer_failed",
                    String::from_utf8_lossy(&relay_resp.body).into_owned(),
                    false,
                ));
            }
            let host_out: Value =
                serde_json::from_slice(&relay_resp.body).unwrap_or_else(|_| json!({}));
            Ok(Json(json!({
                "ok": true,
                "result": {
                    "transferId": transfer_id,
                    "machineId": machine.machine_id,
                    "boxPath": box_path,
                    "computerPath": computer_path,
                    "byteSize": host_out.get("byteSize").and_then(Value::as_u64).unwrap_or(0),
                    "sha256": host_out.get("sha256").and_then(Value::as_str).unwrap_or(""),
                }
            })))
        }

        "RequestCookieOriginApproval" => {
            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let online_set = state.host_bridge.relay.online_machine_ids().await;
            let machine = if let Some(mid) = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
            {
                repo.get_host_machine_by_any_id(mid).await?.ok_or_else(|| {
                    ApiError::not_found("machine_not_found", "Host machine not found")
                })?
            } else {
                let machines = repo.list_host_machines(&bot.owner_user_id).await?;
                machines
                    .into_iter()
                    .find(|m| {
                        m.enabled
                            && m.device_kind == botseat_core::enums::HostDeviceKind::Desktop
                            && online_set.contains(&m.machine_id)
                    })
                    .ok_or_else(|| {
                        ApiError::conflict(
                            "machine_disconnected",
                            "No online desktop computer connected for Chrome cookie access",
                        )
                    })?
            };
            let enforce_grant =
                state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;
            let scope_id = bot.id.to_string();
            crate::host_bridge::grants::HostMachineGrantService::assert_authorized(
                &state.pool,
                state.config.is_enterprise(),
                &machine,
                &crate::host_bridge::grants::GrantAuthRequest {
                    owner_user_id: &bot.owner_user_id,
                    scope_type: if enforce_grant { Some("bot") } else { None },
                    scope_id: if enforce_grant {
                        Some(scope_id.as_str())
                    } else {
                        None
                    },
                    capability: Some("RequestCookieOriginApproval"),
                    require_browser_egress: false,
                    require_host_shell: false,
                    require_file_transfer: false,
                    enforce_grant,
                },
            )
            .await?;

            let origins = req
                .arguments
                .get("origins")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if origins.len() > botseat_core::host_bridge::MAX_COOKIE_ORIGINS_PER_REQUEST {
                return Err(ApiError::bad_request(
                    "too_many_cookie_origins",
                    "At most 32 cookie origins may be requested at once",
                ));
            }

            // Stage 2 (non-empty origins) strictly requires owner approval via `approval_requests(kind = 'host_action')`
            let mut consumed_approval_id: Option<Uuid> = None;
            if !origins.is_empty() {
                let requested_summary: Vec<String> = origins
                    .iter()
                    .filter_map(|item| {
                        if let Some(s) = item.as_str() {
                            Some(s.trim().to_ascii_lowercase())
                        } else {
                            let o = item.get("origin")?.as_str()?.trim().to_ascii_lowercase();
                            let p = item.get("profileId").and_then(Value::as_str).unwrap_or("*");
                            Some(format!("{p}:{o}"))
                        }
                    })
                    .collect();

                let approval_matches = |payload: &Value| -> bool {
                    if payload.get("capability").and_then(Value::as_str)
                        != Some("RequestCookieOriginApproval")
                    {
                        return false;
                    }
                    if payload.get("machineId").and_then(Value::as_str)
                        != Some(machine.machine_id.to_string().as_str())
                    {
                        return false;
                    }
                    let Some(approved_origins) = payload.get("origins").and_then(Value::as_array)
                    else {
                        return false;
                    };
                    let approved_set: std::collections::HashSet<&str> =
                        approved_origins.iter().filter_map(Value::as_str).collect();
                    !requested_summary.is_empty()
                        && requested_summary
                            .iter()
                            .all(|req_o| approved_set.contains(req_o.as_str()))
                };

                if let Some(aid) = req
                    .arguments
                    .get("approvalId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
                {
                    let appr = repo
                        .get_host_action_approval(aid, &bot.owner_user_id)
                        .await?
                        .ok_or_else(|| {
                            ApiError::not_found(
                                "approval_not_found",
                                "Host action approval not found",
                            )
                        })?;
                    if !approval_matches(&appr.request_payload) {
                        return Err(ApiError::forbidden(
                            "approval_scope_mismatch",
                            "Host action approval does not cover the requested machine or cookie origins",
                        ));
                    }
                    if appr.status == botseat_core::enums::ApprovalStatus::Consumed {
                        return Err(ApiError::conflict(
                            "approval_already_consumed",
                            "Host action approval was already consumed; request a new approval",
                        ));
                    }
                    if appr.status != botseat_core::enums::ApprovalStatus::Approved {
                        return Ok(Json(json!({
                            "ok": true,
                            "result": {
                                "mode": "approval_required",
                                "status": appr.status.as_str(),
                                "approvalId": appr.id,
                                "machineId": machine.machine_id,
                                "requestedOrigins": requested_summary,
                            }
                        })));
                    }
                    if appr.expires_at.is_some_and(|exp| exp <= chrono::Utc::now()) {
                        return Err(ApiError::conflict(
                            "approval_expired",
                            "Host action approval has expired; request a new approval",
                        ));
                    }
                    let consumed = repo
                        .mark_host_action_approval_consumed(aid, &bot.owner_user_id)
                        .await?;
                    if consumed.is_none() {
                        return Err(ApiError::conflict(
                            "approval_already_consumed",
                            "Host action approval was already consumed or expired",
                        ));
                    }
                    consumed_approval_id = Some(aid);
                } else {
                    // Check if owner already approved a matching pending request for these exact origins
                    let existing = repo.list_host_action_approvals(&bot.owner_user_id).await?;
                    let mut consumed_existing = None;
                    for appr in existing {
                        if appr.status == botseat_core::enums::ApprovalStatus::Approved
                            && appr.expires_at.is_none_or(|exp| exp > chrono::Utc::now())
                            && approval_matches(&appr.request_payload)
                            && repo
                                .mark_host_action_approval_consumed(appr.id, &bot.owner_user_id)
                                .await?
                                .is_some()
                        {
                            consumed_existing = Some(appr.id);
                            break;
                        }
                    }
                    if let Some(aid) = consumed_existing {
                        consumed_approval_id = Some(aid);
                    } else {
                        let payload = json!({
                            "machineId": machine.machine_id,
                            "scopeType": "bot",
                            "scopeId": bot.id.to_string(),
                            "capability": "RequestCookieOriginApproval",
                            "origins": requested_summary,
                            "targetSummary": format!("Chrome cookies for {}", requested_summary.join(", ")),
                        });
                        let created = repo
                            .insert_host_action_approval(
                                &bot.owner_user_id,
                                Some(bot.id),
                                req.run_id,
                                None,
                                &payload,
                                Some(chrono::Utc::now() + chrono::Duration::minutes(10)),
                            )
                            .await?;
                        crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
                            &state.pool,
                            "host_action_approval.requested",
                            Some(created.id.to_string()),
                            payload,
                        )
                        .await;
                        state.wakeup.notify();
                        return Ok(Json(json!({
                            "ok": true,
                            "result": {
                                "mode": "approval_required",
                                "status": "pending",
                                "approvalId": created.id,
                                "machineId": machine.machine_id,
                                "requestedOrigins": requested_summary,
                                "message": "User approval is required before reading Chrome cookies. Approve via POST /api/v0/host-action-approvals/{approvalId}/decide and retry with approvalId.",
                            }
                        })));
                    }
                }
            }

            let cap_payload = json!({
                "tool": "RequestCookieOriginApproval",
                "botId": bot.id.to_string(),
                "callId": format!("cookie-{}", new_uuid_v7().simple()),
                "machineId": machine.machine_id.to_string(),
                "arguments": { "origins": origins },
            });
            let relay_resp = crate::host_bridge::routes::forward_to_host_machine(
                &state,
                &machine,
                crate::host_bridge::RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/capabilities".to_owned(),
                    headers: std::collections::HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: bytes::Bytes::from(serde_json::to_vec(&cap_payload).unwrap_or_default()),
                    timeout: std::time::Duration::from_secs(30),
                },
            )
            .await?;
            if relay_resp.status >= 400 {
                return Err(ApiError::custom(
                    axum::http::StatusCode::from_u16(relay_resp.status)
                        .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                    "chrome_cookies_failed",
                    String::from_utf8_lossy(&relay_resp.body).into_owned(),
                    false,
                ));
            }
            let mut result: Value =
                serde_json::from_slice(&relay_resp.body).unwrap_or_else(|_| json!({}));
            if let Some(obj) = result.as_object_mut() {
                obj.insert("machineId".to_owned(), json!(machine.machine_id));
                if let Some(aid) = consumed_approval_id {
                    obj.insert("approvalId".to_owned(), json!(aid));
                }
            }
            Ok(Json(json!({ "ok": true, "result": result })))
        }

        "HostScreen" => {
            if state.config.is_enterprise() {
                return Err(ApiError::forbidden(
                    "screen_space_unsupported",
                    "Screen control of the user's computer is not available in an enterprise space.",
                ));
            }
            let repo = botseat_db::HostMachineGrantsRepo::new(state.pool.clone());
            let online_set = state.host_bridge.relay.online_machine_ids().await;
            let machines = repo.list_host_machines(&bot.owner_user_id).await?;
            let explicit_id = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            let machine = if let Some(mid) = explicit_id {
                machines
                    .into_iter()
                    .find(|m| m.machine_id == mid || m.id == mid)
                    .ok_or_else(|| {
                        ApiError::not_found("screen_machine_unknown", "Target machine not found")
                    })?
            } else {
                let candidates: Vec<_> = machines
                    .into_iter()
                    .filter(|m| {
                        if !m.enabled
                            || m.device_kind != botseat_core::enums::HostDeviceKind::Desktop
                        {
                            return false;
                        }
                        let is_online = online_set.contains(&m.machine_id);
                        if !is_online {
                            return false;
                        }
                        let caps: botseat_core::host_bridge::HostMachineCapabilities =
                            serde_json::from_value(m.capabilities.clone()).unwrap_or_default();
                        caps.screen.as_ref().is_some_and(|s| {
                            matches!(s.effective_status(), "ready" | "needs_permission")
                        })
                    })
                    .collect();
                match candidates.len() {
                    0 => {
                        return Err(ApiError::conflict(
                            "screen_machine_offline",
                            "No online desktop machine with screen control enabled",
                        ));
                    }
                    1 => candidates.into_iter().next().expect("1 candidate"),
                    _ => {
                        return Err(ApiError::conflict(
                            "screen_machine_ambiguous",
                            "Multiple desktop machines are available; specify machineId explicitly",
                        ));
                    }
                }
            };
            if !machine.enabled {
                return Err(ApiError::conflict(
                    "screen_machine_disabled",
                    "Target machine is disabled",
                ));
            }
            if !online_set.contains(&machine.machine_id) {
                return Err(ApiError::conflict(
                    "screen_machine_offline",
                    "Target machine is offline",
                ));
            }
            let enforce_grant = repo.has_any_grant_for_machine(machine.id).await?;
            let scope_id = bot.id.to_string();
            crate::host_bridge::grants::HostMachineGrantService::assert_authorized(
                &state.pool,
                false,
                &machine,
                &crate::host_bridge::grants::GrantAuthRequest {
                    owner_user_id: &bot.owner_user_id,
                    scope_type: if enforce_grant { Some("bot") } else { None },
                    scope_id: if enforce_grant {
                        Some(scope_id.as_str())
                    } else {
                        None
                    },
                    capability: Some("HostScreen"),
                    require_browser_egress: false,
                    require_host_shell: false,
                    require_file_transfer: false,
                    enforce_grant,
                },
            )
            .await?;

            let cap_payload = json!({
                "tool": "HostScreen",
                "botId": bot.id.to_string(),
                "callId": format!("screen-{}", new_uuid_v7().simple()),
                "machineId": machine.machine_id.to_string(),
                "arguments": req.arguments,
            });
            let relay_resp = crate::host_bridge::routes::forward_to_host_machine(
                &state,
                &machine,
                crate::host_bridge::RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/capabilities".to_owned(),
                    headers: std::collections::HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: bytes::Bytes::from(serde_json::to_vec(&cap_payload).unwrap_or_default()),
                    timeout: std::time::Duration::from_secs(60),
                },
            )
            .await?;
            if relay_resp.status >= 400 {
                let err_val: Value =
                    serde_json::from_slice(&relay_resp.body).unwrap_or_else(|_| json!({}));
                let err_code = err_val["error"]["code"]
                    .as_str()
                    .unwrap_or("host_screen_failed")
                    .to_owned();
                let err_msg = err_val["error"]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| String::from_utf8_lossy(&relay_resp.body).into_owned());
                return Err(ApiError::custom(
                    axum::http::StatusCode::from_u16(relay_resp.status)
                        .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                    err_code,
                    err_msg,
                    false,
                ));
            }
            let parsed: Value =
                serde_json::from_slice(&relay_resp.body).unwrap_or_else(|_| json!({}));
            Ok(Json(json!({ "ok": true, "result": parsed })))
        }

        "FindIMessageChats"
        | "ChatItems"
        | "SearchIMessages"
        | "IMessageActivity"
        | "FetchIMessageAttachment"
        | "CheckIMessagePermissions"
        | "FindContacts" => {
            if state.config.is_enterprise() || bot.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_messages_forbidden",
                    "Personal macOS Messages and Contacts tools are disabled in enterprise spaces.",
                ));
            }
            if !is_allowed_imessage_read_origin(effective_origin.as_deref()) {
                return Err(ApiError::forbidden(
                    "imessage_background_forbidden",
                    "Messages and Contacts tools are restricted to interactive user conversations and cannot run from background or automated triggers.",
                ));
            }
            let explicit_mid = req
                .arguments
                .get("machineId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            let machine = crate::host_bridge::messages_send::select_and_authorize_messages_machine(
                &state,
                &bot,
                explicit_mid,
                &req.tool_name,
            )
            .await?;
            let call_id = format!("msg-{}", new_uuid_v7().simple());
            let result = crate::host_bridge::messages_send::forward_messages_capability(
                &state,
                &machine,
                bot.id,
                &req.tool_name,
                call_id,
                req.arguments.clone(),
                std::time::Duration::from_secs(60),
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": result })))
        }

        "SendIMessage" => {
            if state.config.is_enterprise() || bot.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_messages_forbidden",
                    "Personal macOS Messages delivery is disabled in enterprise spaces.",
                ));
            }
            if !is_interactive_imessage_send_origin(effective_origin.as_deref()) {
                return Err(ApiError::forbidden(
                    "imessage_send_origin_forbidden",
                    "SendIMessage is only permitted during interactive user conversations; automated, scheduled, webhook, and wake turns cannot send Messages directly.",
                ));
            }
            let result = crate::host_bridge::messages_send::create_imessage_send(
                &state,
                &bot,
                effective_channel_id,
                req.run_id,
                &req.arguments,
            )
            .await?;
            Ok(Json(json!({ "ok": true, "result": result })))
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

        // --------------------------------------------------------------------
        // Native Outcomes (`CreateOutcome`, `UpdateOutcome`, `QueryOutcomes`/`ListOutcomes`)
        // & Transcript / Sibling Activity (`ReadTranscript`, `ReadAgentActivity`)
        // --------------------------------------------------------------------
        "CreateOutcome" => {
            let kind_str = req
                .arguments
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("scheduled_once");
            let kind: OutcomeKind = kind_str.parse()?;
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_request",
                        "CreateOutcome requires non-empty 'title'",
                    )
                })?
                .to_owned();
            let description = req
                .arguments
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let target_bot_id = req
                .arguments
                .get("botId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .or(Some(bot.id));
            let parse_dt = |key: &str| -> Result<Option<DateTime<Utc>>, ApiError> {
                match req.arguments.get(key).and_then(Value::as_str) {
                    Some(raw) if !raw.trim().is_empty() => DateTime::parse_from_rfc3339(raw.trim())
                        .map(|dt| Some(dt.with_timezone(&Utc)))
                        .map_err(|_| {
                            ApiError::bad_request(
                                "invalid_timestamp",
                                format!("Field '{key}' must be a valid RFC3339 timestamp"),
                            )
                        }),
                    _ => Ok(None),
                }
            };
            let scheduled_at = parse_dt("scheduledAt")?;
            let prepare_at = parse_dt("prepareAt")?;
            let due_at = parse_dt("dueAt")?;
            let prepare_instruction = req
                .arguments
                .get("prepareInstruction")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let urgency = req
                .arguments
                .get("urgency")
                .and_then(Value::as_str)
                .map(str::to_owned);

            validate_create_outcome(&CreateOutcomeValidation {
                kind,
                title: &title,
                description: description.as_deref(),
                bot_id: target_bot_id,
                due_at,
                scheduled_at,
                prepare_at,
                sync_to_memory: None,
                budget: None,
                urgency: urgency.as_deref(),
            })?;

            let now = Utc::now();
            let outcome_id = new_uuid_v7();
            let mut meta = serde_json::Map::new();
            if let Some(d) = &description {
                meta.insert("description".to_owned(), json!(d));
            }
            if let Some(s) = scheduled_at {
                meta.insert("scheduledAt".to_owned(), json!(s));
            }
            if let Some(p) = prepare_at {
                meta.insert("prepareAt".to_owned(), json!(p));
            }
            if let Some(pi) = &prepare_instruction {
                meta.insert("prepareInstruction".to_owned(), json!(pi));
            }
            let raw_tags: Option<Vec<String>> = req
                .arguments
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
            if let Some(raw) = raw_tags {
                let clean_tags = if kind == OutcomeKind::Note {
                    botseat_core::library::validate_and_normalize_custom_tags(&raw)?
                } else {
                    raw
                };
                meta.insert("tags".to_owned(), json!(clean_tags));
            }
            if let Some(sync) = req.arguments.get("syncToMemory").and_then(Value::as_bool)
                && kind == OutcomeKind::Note
            {
                meta.insert("syncToMemory".to_owned(), json!(sync));
            }
            let status = initial_status_for_kind(kind, false).to_owned();
            let outcome = Outcome {
                id: outcome_id,
                owner_id: bot.owner_user_id.clone(),
                owner_user_id: Some(bot.owner_user_id.clone()),
                enterprise_id: None,
                kind,
                status,
                urgency: urgency.unwrap_or_else(|| "normal".to_owned()),
                executor: if target_bot_id.is_some() {
                    "bot".to_owned()
                } else {
                    "human".to_owned()
                },
                lead_bot_id: target_bot_id,
                channel_id: effective_channel_id,
                title,
                summary: description,
                revision: 1,
                current_contract_revision: 0,
                due_at,
                accepted_at: None,
                brief_cache: None,
                metadata: Value::Object(meta),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };

            let mut outcome = outcome;
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
            crate::outcome::memory_sync::sync_note_memory_in_tx(&mut tx, &outcome).await?;
            crate::outcome::memory_sync::sync_note_library_in_tx(&mut tx, &outcome).await?;
            if outcome.kind == OutcomeKind::ScheduledOnce {
                crate::outcome::routes::sync_scheduled_once_work_items_in_tx(
                    &mut tx,
                    &outcome,
                    &bot.owner_user_id,
                )
                .await?;
                outcome.current_contract_revision = 1;
            }
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: botseat_core::event_topics::OUTCOME_CREATED,
                    outcome_id,
                    contract_revision: Some(if outcome.kind == OutcomeKind::ScheduledOnce {
                        1
                    } else {
                        0
                    }),
                    work_item_id: None,
                    run_id: req.run_id,
                    actor_id: &bot.owner_user_id,
                    correlation_id: None,
                    idempotency_key: req.arguments.get("clientRequestId").and_then(Value::as_str),
                    payload: json!({
                        "kind": outcome.kind.as_str(),
                        "status": outcome.status,
                        "title": outcome.title,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "outcome": outcome })))
        }

        "UpdateOutcome" => {
            let outcome_id = req
                .arguments
                .get("outcomeId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_request",
                        "UpdateOutcome requires valid 'outcomeId'",
                    )
                })?;

            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::not_found("outcome_not_found", "Outcome not found"))?;
            if current.owner_id != bot.owner_user_id {
                return Err(ApiError::forbidden(
                    "outcome_forbidden",
                    "Outcome does not belong to this bot's owner",
                ));
            }
            let prev_kind = current.kind;
            if let Some(title) = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                current.title = title.to_owned();
            }
            if let Some(status) = req
                .arguments
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                current.status = status.to_owned();
                if status == "archived" {
                    current.archived_at = Some(Utc::now());
                } else if current.archived_at.is_some() {
                    current.archived_at = None;
                }
            }
            if let Some(tk) = req.arguments.get("targetKind").and_then(Value::as_str) {
                current.kind = tk.parse()?;
            }
            if let Some(due_raw) = req.arguments.get("dueAt").and_then(Value::as_str) {
                let parsed = DateTime::parse_from_rfc3339(due_raw.trim()).map_err(|_| {
                    ApiError::bad_request("invalid_timestamp", "Invalid dueAt timestamp")
                })?;
                current.due_at = Some(parsed.with_timezone(&Utc));
            }
            let raw_tags: Option<Vec<String>> = req
                .arguments
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
            let normalized_tags: Option<Vec<String>> = match raw_tags {
                Some(raw) => Some(if current.kind == OutcomeKind::Note {
                    botseat_core::library::validate_and_normalize_custom_tags(&raw)?
                } else {
                    raw
                }),
                None => None,
            };
            if let Some(meta) = current.metadata.as_object_mut() {
                if let Some(desc) = req.arguments.get("description").and_then(Value::as_str) {
                    meta.insert("description".to_owned(), json!(desc));
                    current.summary = Some(desc.to_owned());
                }
                if let Some(sched) = req.arguments.get("scheduledAt").and_then(Value::as_str) {
                    let parsed = DateTime::parse_from_rfc3339(sched.trim()).map_err(|_| {
                        ApiError::bad_request("invalid_timestamp", "Invalid scheduledAt timestamp")
                    })?;
                    meta.insert("scheduledAt".to_owned(), json!(parsed.with_timezone(&Utc)));
                }
                if let Some(prep) = req.arguments.get("prepareAt").and_then(Value::as_str) {
                    let parsed = DateTime::parse_from_rfc3339(prep.trim()).map_err(|_| {
                        ApiError::bad_request("invalid_timestamp", "Invalid prepareAt timestamp")
                    })?;
                    meta.insert("prepareAt".to_owned(), json!(parsed.with_timezone(&Utc)));
                }
                if let Some(pi) = req
                    .arguments
                    .get("prepareInstruction")
                    .and_then(Value::as_str)
                {
                    meta.insert("prepareInstruction".to_owned(), json!(pi));
                }
                if let Some(ref tags) = normalized_tags {
                    meta.insert("tags".to_owned(), json!(tags));
                }
                if let Some(sync) = req.arguments.get("syncToMemory").and_then(Value::as_bool)
                    && current.kind == OutcomeKind::Note
                {
                    meta.insert("syncToMemory".to_owned(), json!(sync));
                }
            }
            let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &current, None).await?;
            if prev_kind == OutcomeKind::Note && updated.kind != OutcomeKind::Note {
                crate::outcome::memory_sync::retire_note_in_tx(&mut tx, &updated).await?;
            } else {
                crate::outcome::memory_sync::sync_note_memory_in_tx(&mut tx, &updated).await?;
                crate::outcome::memory_sync::sync_note_library_in_tx(&mut tx, &updated).await?;
                if updated.kind == OutcomeKind::Note {
                    if let Some(ref clean_tags) = normalized_tags {
                        sqlx::query(
                            "UPDATE library_entries SET custom_tags = $2, updated_at = now() WHERE owner_id = $1 AND dedupe_key = $3",
                        )
                        .bind(&updated.owner_id)
                        .bind(clean_tags)
                        .bind(format!("note:{}", updated.id))
                        .execute(&mut *tx)
                        .await?;
                    }
                } else if updated.archived_at.is_some()
                    || matches!(updated.status.as_str(), "archived" | "cancelled")
                {
                    crate::outcome::memory_sync::retire_note_in_tx(&mut tx, &updated).await?;
                } else {
                    let snippet = updated
                        .metadata
                        .get("description")
                        .and_then(Value::as_str)
                        .or(updated.summary.as_deref())
                        .map(|s| botseat_core::outcome::truncate_chars(s.trim(), 240));
                    let legacy_tags = normalized_tags
                        .as_ref()
                        .map(|raw| botseat_core::library::validate_and_normalize_custom_tags(raw))
                        .transpose()?;
                    sqlx::query(
                        r#"
                        UPDATE library_entries
                        SET title = $2,
                            search_snippet = $3,
                            custom_tags = COALESCE($4, custom_tags),
                            updated_at = now()
                        WHERE owner_id = $1 AND dedupe_key = $5
                        "#,
                    )
                    .bind(&updated.owner_id)
                    .bind(&updated.title)
                    .bind(&snippet)
                    .bind(legacy_tags)
                    .bind(format!("note:{}", updated.id))
                    .execute(&mut *tx)
                    .await?;
                }
            }
            if updated.kind == OutcomeKind::ScheduledOnce
                || matches!(updated.status.as_str(), "cancelled" | "archived" | "paused")
            {
                crate::outcome::routes::sync_scheduled_once_work_items_in_tx(
                    &mut tx,
                    &updated,
                    &bot.owner_user_id,
                )
                .await?;
            }
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: if req.arguments.get("scheduledAt").is_some()
                        || req.arguments.get("prepareAt").is_some()
                        || req.arguments.get("dueAt").is_some()
                    {
                        botseat_core::event_topics::OUTCOME_SCHEDULE_CHANGED
                    } else {
                        botseat_core::event_topics::OUTCOME_STATUS_CHANGED
                    },
                    outcome_id: updated.id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: req.run_id,
                    actor_id: &bot.owner_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "kind": updated.kind.as_str(),
                        "status": updated.status,
                        "title": updated.title,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();
            Ok(Json(json!({ "ok": true, "outcome": updated })))
        }

        "QueryOutcomes" | "ListOutcomes" => {
            let kinds: Vec<String> = req
                .arguments
                .get("kinds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let statuses: Vec<String> = req
                .arguments
                .get("statuses")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let filter_tags: Vec<String> = req
                .arguments
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let search = req
                .arguments
                .get("search")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty());
            let limit = req
                .arguments
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(20)
                .clamp(1, 100);
            let include_archived = statuses.iter().any(|s| s == "archived");
            let sql_limit = if search.is_none() && filter_tags.is_empty() {
                limit
            } else {
                1000
            };

            let rows = sqlx::query(
                r#"
                SELECT o.id, o.kind, o.status, o.title, o.summary, o.lead_bot_id, o.due_at,
                       o.metadata, o.revision, o.created_at, o.updated_at,
                       le.id AS library_entry_id,
                       le.search_snippet AS library_search_snippet,
                       le.custom_tags AS library_custom_tags
                FROM outcomes o
                LEFT JOIN library_entries le
                  ON le.owner_id = o.owner_id
                 AND le.kind = 'note'
                 AND le.source_kind = 'outcome_note'
                 AND le.dedupe_key = 'note:' || o.id::text
                 AND le.trashed_at IS NULL
                 AND le.archived_at IS NULL
                WHERE o.owner_id = $1
                  AND ($2::boolean OR o.archived_at IS NULL)
                  AND (
                      cardinality($3::text[]) = 0
                      OR o.kind = ANY($3::text[])
                      OR ('note' = ANY($3::text[]) AND le.id IS NOT NULL)
                  )
                  AND (cardinality($4::text[]) = 0 OR o.status = ANY($4::text[]))
                ORDER BY o.updated_at DESC
                LIMIT $5
                "#,
            )
            .bind(&bot.owner_user_id)
            .bind(include_archived)
            .bind(&kinds)
            .bind(&statuses)
            .bind(sql_limit)
            .fetch_all(&state.pool)
            .await?;

            let mut items = Vec::new();
            for r in rows {
                use sqlx::Row as _;
                let kind: String = r.try_get("kind")?;
                let status: String = r.try_get("status")?;
                let title: String = r.try_get("title")?;
                let summary: Option<String> = r.try_get("summary")?;
                let metadata: Value = r.try_get("metadata")?;
                let library_entry_id: Option<Uuid> = r.try_get("library_entry_id")?;
                let library_search_snippet: Option<String> = r.try_get("library_search_snippet")?;
                let library_custom_tags: Option<Vec<String>> = r.try_get("library_custom_tags")?;

                let description = metadata
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| summary.clone())
                    .or_else(|| library_search_snippet.clone());

                let mut merged_tags: Vec<String> = Vec::new();
                let mut seen_tags = std::collections::BTreeSet::new();
                if let Some(arr) = metadata.get("tags").and_then(Value::as_array) {
                    for tag in arr.iter().filter_map(Value::as_str) {
                        let t = tag.trim();
                        if !t.is_empty() && seen_tags.insert(t.to_lowercase()) {
                            merged_tags.push(t.to_owned());
                        }
                    }
                }
                if let Some(lib_tags) = library_custom_tags {
                    for tag in lib_tags {
                        let t = tag.trim();
                        if !t.is_empty() && seen_tags.insert(t.to_lowercase()) {
                            merged_tags.push(t.to_owned());
                        }
                    }
                }

                if !filter_tags.is_empty()
                    && !filter_tags.iter().all(|ft| seen_tags.contains(ft.as_str()))
                {
                    continue;
                }
                if let Some(ref q) = search {
                    let hit = title.to_lowercase().contains(q)
                        || summary
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(q))
                        || description
                            .as_deref()
                            .is_some_and(|d| d.to_lowercase().contains(q))
                        || library_search_snippet
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(q))
                        || merged_tags.iter().any(|t| t.to_lowercase().contains(q));
                    if !hit {
                        continue;
                    }
                }

                let sync_to_memory = if kind == "note" {
                    Some(
                        metadata
                            .get("syncToMemory")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    )
                } else {
                    None
                };

                items.push(json!({
                    "id": r.try_get::<Uuid, _>("id")?,
                    "kind": kind,
                    "status": status,
                    "title": title,
                    "summary": summary,
                    "description": description,
                    "tags": merged_tags,
                    "syncToMemory": sync_to_memory,
                    "libraryEntryId": library_entry_id,
                    "leadBotId": r.try_get::<Option<Uuid>, _>("lead_bot_id")?,
                    "dueAt": r.try_get::<Option<DateTime<Utc>>, _>("due_at")?,
                    "scheduledAt": metadata.get("scheduledAt"),
                    "revision": r.try_get::<i32, _>("revision")?,
                    "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
                    "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
                }));
                if items.len() >= limit as usize {
                    break;
                }
            }
            Ok(Json(json!({
                "ok": true,
                "count": items.len(),
                "outcomes": items,
            })))
        }

        "ReadTranscript" => {
            let scope = req
                .arguments
                .get("in")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("session");
            if scope == "all" {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "ReadTranscript reads one transcript at a time: omit 'in' for this session or pass one UUID.",
                ));
            }
            let limit = req
                .arguments
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(30)
                .clamp(1, 200);
            let before = req.arguments.get("before").and_then(Value::as_i64);

            let chat_repo = Spec005ChatRepo::new(state.pool.clone());
            let target_channel_id = if scope == "session" || scope == "this" {
                effective_channel_id.ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_request",
                        "No active channel for session transcript",
                    )
                })?
            } else if let Ok(uid) = Uuid::parse_str(scope) {
                // Check if `uid` is an owned bot's main DM, a visible channel, or a spawned subagent
                if let Some(other_bot) = bot_repo.get_bot(uid).await?
                    && other_bot.owner_user_id == bot.owner_user_id
                {
                    sqlx::query_scalar::<_, Uuid>(
                        r#"
                        SELECT c.id FROM channels c
                        INNER JOIN channel_members cm ON cm.channel_id = c.id
                        WHERE c.kind = 'bot_dm' AND cm.bot_id = $1
                        ORDER BY c.created_at ASC
                        LIMIT 1
                        "#,
                    )
                    .bind(other_bot.id)
                    .fetch_optional(&state.pool)
                    .await?
                    .ok_or_else(|| {
                        ApiError::not_found("channel_not_found", "Target bot DM channel not found")
                    })?
                } else if chat_repo
                    .verify_channel_owner(uid, &bot.owner_user_id)
                    .await
                    .is_ok()
                {
                    uid
                } else if let Some(sub) = Spec005GroupRepo::new(state.pool.clone())
                    .get_subagent(uid)
                    .await?
                    && sub.parent_bot_id == bot.id
                {
                    let res_text = sub
                        .result
                        .as_ref()
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_owned)
                                .or_else(|| {
                                    v.get("text").and_then(Value::as_str).map(str::to_owned)
                                })
                                .or_else(|| Some(v.to_string()))
                        })
                        .unwrap_or_default();
                    return Ok(Json(json!({
                        "ok": true,
                        "scope": "subagent",
                        "subagentId": sub.id,
                        "status": sub.status,
                        "rows": [{
                            "role": "user",
                            "content": sub.prompt,
                        }, {
                            "role": "assistant",
                            "content": res_text,
                        }],
                        "next_before": Value::Null,
                    })));
                } else {
                    return Err(ApiError::forbidden(
                        "transcript_forbidden",
                        "Target transcript does not exist or is not accessible to this bot",
                    ));
                }
            } else {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "Invalid 'in' scope; expected 'session' or a valid UUID",
                ));
            };

            let mut rows = chat_repo
                .list_history(target_channel_id, before, limit + 1)
                .await?;
            let has_more = rows.len() > limit as usize;
            if has_more {
                // `list_history` returns the latest `limit + 1` rows in `sequence ASC` order.
                // Drop the oldest probe row(s) so the newest `limit` messages are never lost.
                let excess = rows.len() - limit as usize;
                rows.drain(0..excess);
            }
            let page = rows;
            let next_before = if has_more {
                page.first().map(|m| m.sequence)
            } else {
                None
            };
            let observable: Vec<Value> = page
                .into_iter()
                .map(|m| {
                    let mut text: String = if m.content.chars().count() > 2000 {
                        let head: String = m.content.chars().take(1200).collect();
                        let tail: String = m
                            .content
                            .chars()
                            .rev()
                            .take(600)
                            .collect::<String>()
                            .chars()
                            .rev()
                            .collect();
                        format!("{head}\n[...truncated...]\n{tail}")
                    } else {
                        m.content
                    };
                    let secret_receipt = m
                        .metadata
                        .get("secretReceipt")
                        .and_then(Value::as_object)
                        .filter(|r| r.get("stored").and_then(Value::as_bool) == Some(true))
                        .and_then(|r| r.get("name").and_then(Value::as_str))
                        .map(|name| {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&format!(
                                "[Secret submitted: {name} is securely stored and injected as ${name} in sandbox Shell commands]"
                            ));
                            json!({ "name": name, "stored": true })
                        });
                    let user_form_receipt = m
                        .metadata
                        .get("userFormReceipt")
                        .and_then(|raw| {
                            serde_json::from_value::<botseat_core::chat::UserFormReceipt>(
                                raw.clone(),
                            )
                            .ok()
                        })
                        .map(|receipt| {
                            let summary =
                                botseat_core::chat::format_user_form_receipt_summary(&receipt);
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&format!("[User form submitted: {summary}]"));
                            serde_json::to_value(receipt).unwrap_or_else(|_| json!({}))
                        });
                    for note in botseat_core::chat::format_card_status_annotations(&m.metadata) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&note);
                    }
                    let mut row = json!({
                        "id": m.id,
                        "sequence": m.sequence,
                        "senderKind": m.sender_kind.as_str(),
                        "senderBotId": m.sender_bot_id,
                        "content": text,
                        "createdAt": m.created_at,
                    });
                    if let Some(receipt) = secret_receipt
                        && let Some(obj) = row.as_object_mut()
                    {
                        obj.insert("secretReceipt".to_owned(), receipt);
                    }
                    if let Some(receipt) = user_form_receipt
                        && let Some(obj) = row.as_object_mut()
                    {
                        obj.insert("userFormReceipt".to_owned(), receipt);
                    }
                    row
                })
                .collect();
            Ok(Json(json!({
                "ok": true,
                "channelId": target_channel_id,
                "rows": observable,
                "next_before": next_before,
            })))
        }

        "ReadAgentActivity" => {
            let filter_bot_id = req
                .arguments
                .get("botId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let limit = req
                .arguments
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(10)
                .clamp(1, 50);

            let active_bots = BotRepo::new(state.pool.clone())
                .list_active_bots_by_owner(&bot.owner_user_id)
                .await?;
            let chat_repo = Spec005ChatRepo::new(state.pool.clone());
            let mut activities = Vec::new();
            for sibling in active_bots {
                if sibling.id == bot.id {
                    continue;
                }
                if let Some(target_id) = filter_bot_id
                    && sibling.id != target_id
                {
                    continue;
                }
                let Some(dm_id) = sqlx::query_scalar::<_, Uuid>(
                    r#"
                    SELECT c.id FROM channels c
                    INNER JOIN channel_members cm ON cm.channel_id = c.id
                    WHERE c.kind = 'bot_dm' AND cm.bot_id = $1
                    ORDER BY c.created_at ASC
                    LIMIT 1
                    "#,
                )
                .bind(sibling.id)
                .fetch_optional(&state.pool)
                .await?
                else {
                    continue;
                };
                let msgs = chat_repo.list_history(dm_id, None, limit).await?;
                let recent: Vec<Value> = msgs
                    .into_iter()
                    .map(|m| {
                        let excerpt: String = m.content.chars().take(400).collect();
                        json!({
                            "sequence": m.sequence,
                            "senderKind": m.sender_kind.as_str(),
                            "excerpt": excerpt,
                            "createdAt": m.created_at,
                        })
                    })
                    .collect();
                activities.push(json!({
                    "botId": sibling.id,
                    "name": sibling.name,
                    "title": sibling.title,
                    "channelId": dm_id,
                    "recentMessages": recent,
                }));
            }
            Ok(Json(json!({
                "ok": true,
                "bots": activities,
            })))
        }

        // --------------------------------------------------------------------
        // Plugin & MCP Server Management (`Spec 004.2` Phase 4.2)
        // (`GetPluginStats`, `SearchPlugins`, `GetPlugin`, `GetMcpServerStatus`,
        // `InstallPlugin`, `UninstallPlugin`, `AuthenticateMcpServer`, `AddMcpServer`,
        // `RestartMcpServers`)
        // --------------------------------------------------------------------
        "GetPluginStats" => {
            Box::pin(crate::plugins::bot_tools::get_plugin_stats(&state, &bot)).await
        }

        "SearchPlugins" => {
            Box::pin(crate::plugins::bot_tools::search_plugins(
                &state,
                &bot,
                &req.arguments,
            ))
            .await
        }

        "GetPlugin" => {
            Box::pin(crate::plugins::bot_tools::get_plugin(
                &state,
                &bot,
                &req.arguments,
            ))
            .await
        }

        "GetMcpServerStatus" => {
            let server_filter = req
                .arguments
                .get("server_id")
                .or_else(|| req.arguments.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let connections = plugins_repo.list_connections(None).await?;
            let granted_storage_conns: std::collections::BTreeSet<Uuid> = plugins_repo
                .list_storage_bot_grants_for_bot(bot.id)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|g| g.connection_id)
                .collect();

            let mut servers = Vec::new();
            for conn in connections {
                if let Some(owner) = conn.config.get("ownerUserId").and_then(Value::as_str)
                    && owner != bot.owner_user_id
                {
                    continue;
                }
                let is_storage = conn.plugin_key == "storage"
                    || conn.config.get("kind").and_then(Value::as_str) == Some("storage");
                if is_storage && !granted_storage_conns.contains(&conn.id) {
                    continue;
                }
                let id_str = conn.id.to_string();
                let matches_filter = server_filter.is_none_or(|f| {
                    f.eq_ignore_ascii_case(&conn.plugin_key)
                        || f.eq_ignore_ascii_case(&conn.account_label)
                        || f == id_str
                });
                if !matches_filter {
                    continue;
                }
                let catalog_status = match conn.status {
                    PluginConnectionStatus::Ready => "ready",
                    PluginConnectionStatus::NeedsAuth => "needsAuth",
                    PluginConnectionStatus::Disconnected
                    | PluginConnectionStatus::Error
                    | PluginConnectionStatus::Revoked => "error",
                };
                let custom_instructions = conn
                    .config
                    .get("instructions")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                servers.push(json!({
                    "server_id": conn.plugin_key,
                    "connectionId": conn.id,
                    "account": conn.account_label,
                    "status": catalog_status,
                    "dbStatus": conn.status.as_str(),
                    "instructions": custom_instructions,
                    "lastError": conn.last_error,
                    "updatedAt": conn.updated_at,
                }));
            }
            Ok(Json(json!({
                "ok": true,
                "servers": servers,
                "total": servers.len(),
            })))
        }

        "InstallPlugin" => {
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Ok(Json(json!({
                    "ok": false,
                    "result": "refused: InstallPlugin is not allowed during background automation turns",
                })));
            }
            Box::pin(crate::plugins::bot_tools::install_plugin(
                &state,
                &bot,
                &req.arguments,
            ))
            .await
        }

        "UninstallPlugin" => {
            if bot.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_plugin_policy",
                    "Enterprise bots cannot uninstall enterprise-managed plugins",
                ));
            }
            let plugin_id = req
                .arguments
                .get("plugin_id")
                .or_else(|| req.arguments.get("pluginId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("missing_plugin_id", "UninstallPlugin requires plugin_id")
                })?;
            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            crate::plugins::lifecycle::cleanup_persistent_plugin_on_uninstall(
                &state,
                &plugins_repo,
                plugin_id,
            )
            .await;
            let removed = plugins_repo.uninstall_plugin(plugin_id).await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "plugin_id": plugin_id,
                "uninstalled": removed,
            })))
        }

        "AuthenticateMcpServer" => {
            let server_id = req
                .arguments
                .get("server_id")
                .or_else(|| req.arguments.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_server_id",
                        "AuthenticateMcpServer requires server_id",
                    )
                })?;
            let account_label = req
                .arguments
                .get("account_label")
                .or_else(|| req.arguments.get("accountLabel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("default");
            let force_reauth = req
                .arguments
                .get("force_reauth")
                .or_else(|| req.arguments.get("forceReauth"))
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let conns = plugins_repo.list_connections(Some(server_id)).await?;
            let target = conns
                .into_iter()
                .find(|c| c.account_label.eq_ignore_ascii_case(account_label));

            let now = Utc::now();
            let (conn_id, status_str) = match target {
                Some(existing)
                    if !force_reauth && existing.status == PluginConnectionStatus::Ready =>
                {
                    (existing.id, "ready")
                }
                Some(existing) => {
                    plugins_repo
                        .update_connection_state(
                            existing.id,
                            PluginConnectionStatus::NeedsAuth,
                            &existing.config,
                            None,
                            Some("User sign-in required via BotSeat Plugins Settings"),
                        )
                        .await?;
                    (existing.id, "needsAuth")
                }
                None => {
                    let cid = new_uuid_v7();
                    let conn = PluginConnection {
                        id: cid,
                        plugin_key: server_id.to_owned(),
                        account_label: account_label.to_owned(),
                        status: PluginConnectionStatus::NeedsAuth,
                        config: json!({ "requestedByBot": bot.id }),
                        secrets_enc: None,
                        device_link_state: None,
                        poll_lease_owner: None,
                        poll_lease_expires_at: None,
                        last_error: Some(
                            "User sign-in required via BotSeat Plugins Settings".to_owned(),
                        ),
                        created_at: now,
                        updated_at: now,
                    };
                    plugins_repo.insert_connection(&conn).await?;
                    (cid, "needsAuth")
                }
            };
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "server_id": server_id,
                "account_label": account_label,
                "connectionId": conn_id,
                "status": status_str,
                "forceReauth": force_reauth,
                "nextStep": if status_str == "ready" {
                    "Already authenticated and ready."
                } else {
                    "Ask the user to complete sign-in for this server/account in BotSeat Settings -> Plugins."
                },
            })))
        }

        "AddMcpServer" => {
            if bot.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_plugin_policy",
                    "Enterprise bots cannot add unmanaged custom MCP servers",
                ));
            }
            let name = req
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("missing_server_name", "AddMcpServer requires name")
                })?;
            let url = req
                .arguments
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let command = req
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if url.is_some() == command.is_some() {
                return Err(ApiError::bad_request(
                    "invalid_mcp_transport",
                    "AddMcpServer requires exactly one of 'url' (remote HTTP) or 'command' (local stdio)",
                ));
            }
            if command.is_some()
                && (req.arguments.get("auth").is_some() || req.arguments.get("tls").is_some())
            {
                return Err(ApiError::bad_request(
                    "invalid_mcp_transport",
                    "auth and tls options are only valid for remote url MCP servers, not stdio command servers",
                ));
            }

            let plugin_key = format!("mcp:{name}");
            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let now = Utc::now();
            let transport_cfg = json!({
                "transport": if url.is_some() { "http" } else { "stdio" },
                "url": url,
                "command": command,
                "args": req.arguments.get("args").cloned().unwrap_or_else(|| json!([])),
                "tls": req.arguments.get("tls").cloned(),
            });
            let inst = PluginInstallation {
                id: new_uuid_v7(),
                plugin_key: plugin_key.clone(),
                version: "custom".to_owned(),
                source_id: None,
                status: PluginInstallationStatus::Installed,
                manifest: json!({
                    "id": plugin_key,
                    "name": name,
                    "kind": "custom_mcp",
                    "mcp": transport_cfg,
                }),
                install_path: format!("custom-mcp://{name}"),
                sha256: botseat_core::ids::sha256_hex(plugin_key.as_bytes()),
                created_at: now,
                updated_at: now,
            };
            plugins_repo.upsert_installation(&inst).await?;

            let has_oauth = req.arguments.get("auth").is_some();
            let conn_id = new_uuid_v7();
            let conn = PluginConnection {
                id: conn_id,
                plugin_key: plugin_key.clone(),
                account_label: "default".to_owned(),
                status: if has_oauth {
                    PluginConnectionStatus::NeedsAuth
                } else {
                    PluginConnectionStatus::Ready
                },
                config: transport_cfg,
                secrets_enc: None,
                device_link_state: None,
                poll_lease_owner: None,
                poll_lease_expires_at: None,
                last_error: None,
                created_at: now,
                updated_at: now,
            };
            plugins_repo.insert_connection(&conn).await?;

            let mut secrets = serde_json::Map::new();
            if let Some(h) = req.arguments.get("headers").filter(|v| v.is_object()) {
                secrets.insert("headers".to_owned(), h.clone());
            }
            if let Some(e) = req.arguments.get("env").filter(|v| v.is_object()) {
                secrets.insert("env".to_owned(), e.clone());
            }
            if let Some(a) = req.arguments.get("auth").filter(|v| v.is_object()) {
                secrets.insert("auth".to_owned(), a.clone());
            }
            if !secrets.is_empty() {
                plugins_repo
                    .set_connection_secrets(
                        conn_id,
                        &state.config.auth_secret,
                        &Value::Object(secrets),
                    )
                    .await?;
            }
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "server_id": plugin_key,
                "connectionId": conn_id,
                "status": if has_oauth { "needsAuth" } else { "ready" },
            })))
        }

        "RestartMcpServers" => {
            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let conns = plugins_repo.list_connections(None).await?;
            let granted_storage_conns: std::collections::BTreeSet<Uuid> = plugins_repo
                .list_storage_bot_grants_for_bot(bot.id)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|g| g.connection_id)
                .collect();
            let mut restarted = Vec::new();
            for c in &conns {
                if let Some(owner) = c.config.get("ownerUserId").and_then(Value::as_str)
                    && owner != bot.owner_user_id
                {
                    continue;
                }
                let is_storage = c.plugin_key == "storage"
                    || c.config.get("kind").and_then(Value::as_str) == Some("storage");
                if is_storage && !granted_storage_conns.contains(&c.id) {
                    continue;
                }
                restarted.push(json!({
                    "server_id": c.plugin_key,
                    "connectionId": c.id,
                    "account": c.account_label,
                    "status": c.status.as_str(),
                }));
            }
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "restartedCount": restarted.len(),
                "servers": restarted,
            })))
        }

        "UninstallMcpServer" => {
            if bot.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_plugin_policy",
                    "Enterprise bots cannot uninstall custom MCP servers",
                ));
            }
            let server_id = req
                .arguments
                .get("server_id")
                .or_else(|| req.arguments.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_server_id",
                        "UninstallMcpServer requires server_id",
                    )
                })?;

            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let owner_conns = list_owner_mcp_connections(&plugins_repo, &bot).await?;
            let matched_conns = match_mcp_connections_by_server_id(&owner_conns, server_id);

            // Resolve installation either from matched connections or directly from plugin_installations
            let (plugin_key, installation) = if let Some(first) = matched_conns.first() {
                let pkey = first.plugin_key.clone();
                let inst = plugins_repo.get_installation(&pkey).await?;
                (pkey, inst)
            } else if let Some(inst) = plugins_repo.get_installation(server_id).await? {
                (inst.plugin_key.clone(), Some(inst))
            } else if let Some(inst) = plugins_repo
                .get_installation(&format!("mcp:{server_id}"))
                .await?
            {
                (inst.plugin_key.clone(), Some(inst))
            } else {
                return Err(ApiError::not_found(
                    "connection_not_found",
                    format!(
                        "No installed MCP server '{server_id}'. Run GetMcpServerStatus to list every server with its identifier."
                    ),
                ));
            };

            if !is_custom_mcp_server(&plugin_key, installation.as_ref()) {
                return Err(ApiError::conflict(
                    "marketplace_plugin_required",
                    format!(
                        "Server '{plugin_key}' was installed from a plugin rather than AddMcpServer. Removing it would uninstall that whole plugin. Use UninstallPlugin with plugin_id '{plugin_key}' instead."
                    ),
                ));
            }

            let display_name = installation
                .as_ref()
                .and_then(|i| i.manifest.get("name").and_then(Value::as_str))
                .unwrap_or(&plugin_key)
                .to_owned();

            let all_server_conns = plugins_repo.list_connections(Some(&plugin_key)).await?;
            let removed_accounts = all_server_conns.len();
            for conn in &all_server_conns {
                state.plugins.purge_connection_leases(conn.id);
                let _ = plugins_repo
                    .revoke_credential_approvals_for_connection(conn.id, "mcp_server_uninstalled")
                    .await;
                let _ = plugins_repo
                    .cancel_pending_notifications_for_connection(conn.id, "mcp_server_uninstalled")
                    .await;
            }
            crate::plugins::lifecycle::cleanup_persistent_plugin_on_uninstall(
                &state,
                &plugins_repo,
                &plugin_key,
            )
            .await;
            let uninstalled = plugins_repo.uninstall_plugin(&plugin_key).await?;
            state.wakeup.notify();

            Ok(Json(json!({
                "ok": true,
                "server_id": plugin_key,
                "name": display_name,
                "uninstalled": uninstalled,
                "removedAccounts": removed_accounts,
            })))
        }

        "RenameMcpAccount" => {
            let server_id = req
                .arguments
                .get("server_id")
                .or_else(|| req.arguments.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_server_id",
                        "RenameMcpAccount requires server_id",
                    )
                })?;
            let raw_account = req
                .arguments
                .get("account_label")
                .or_else(|| req.arguments.get("accountLabel"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_account_label",
                        "RenameMcpAccount requires account_label",
                    )
                })?;
            let raw_new_label = req
                .arguments
                .get("new_account_label")
                .or_else(|| req.arguments.get("newAccountLabel"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_new_account_label",
                        "RenameMcpAccount requires new_account_label",
                    )
                })?;
            let current_label = normalize_mcp_account_label(raw_account)?;
            let new_label = normalize_mcp_account_label(raw_new_label)?;

            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let owner_conns = list_owner_mcp_connections(&plugins_repo, &bot).await?;
            let target = resolve_single_mcp_account(&owner_conns, server_id, Some(&current_label))?;

            let duplicate = owner_conns.iter().any(|c| {
                c.plugin_key == target.plugin_key
                    && c.id != target.id
                    && normalize_mcp_account_label(&c.account_label)
                        .ok()
                        .as_deref()
                        == Some(new_label.as_str())
            });
            if duplicate {
                return Err(ApiError::conflict(
                    "connection_alias_exists",
                    format!(
                        "Account label '{new_label}' already exists on server '{}'",
                        target.plugin_key
                    ),
                ));
            }

            let previous_label = target.account_label.clone();
            let updated = plugins_repo
                .rename_connection_account(target.id, &new_label)
                .await?
                .unwrap_or(target);
            state.wakeup.notify();

            Ok(Json(json!({
                "ok": true,
                "server_id": updated.plugin_key,
                "connectionId": updated.id,
                "previousAccountLabel": previous_label,
                "accountLabel": updated.account_label,
                "status": updated.status.as_str(),
            })))
        }

        "RemoveMcpAccount" => {
            let server_id = req
                .arguments
                .get("server_id")
                .or_else(|| req.arguments.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_server_id",
                        "RemoveMcpAccount requires server_id",
                    )
                })?;
            let raw_account = req
                .arguments
                .get("account_label")
                .or_else(|| req.arguments.get("accountLabel"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_account_label",
                        "RemoveMcpAccount requires account_label",
                    )
                })?;
            let target_label = normalize_mcp_account_label(raw_account)?;

            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let owner_conns = list_owner_mcp_connections(&plugins_repo, &bot).await?;
            let target = resolve_single_mcp_account(&owner_conns, server_id, Some(&target_label))?;

            let sibling_count = owner_conns
                .iter()
                .filter(|c| c.plugin_key == target.plugin_key)
                .count();

            state.plugins.purge_connection_leases(target.id);
            let _ = plugins_repo
                .revoke_credential_approvals_for_connection(target.id, "account_removed")
                .await;
            let _ = plugins_repo
                .cancel_pending_notifications_for_connection(target.id, "account_removed")
                .await;
            let _ = plugins_repo
                .clear_storage_bot_grants_for_connection(target.id)
                .await;

            if sibling_count <= 1 {
                // Keep the server slot intact while signing out and resetting the sole account.
                let mut clean_cfg = target.config.as_object().cloned().unwrap_or_default();
                for secret_key in ["values", "env", "headers", "clientSecret", "autoAlias"] {
                    clean_cfg.remove(secret_key);
                }
                sqlx::query(
                    r#"
                    UPDATE plugin_connections
                    SET account_label = 'default',
                        status = 'needs_auth',
                        config = $2,
                        secrets_enc = NULL,
                        device_link_state = NULL,
                        last_error = 'Authentication has not been configured.',
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(target.id)
                .bind(Value::Object(clean_cfg))
                .execute(&state.pool)
                .await?;
                state.wakeup.notify();
                return Ok(Json(json!({
                    "ok": true,
                    "server_id": target.plugin_key,
                    "connectionId": target.id,
                    "accountLabel": target.account_label,
                    "removed": true,
                    "reset": true,
                    "status": "needsAuth",
                })));
            }

            plugins_repo.delete_connection(target.id).await?;
            state.wakeup.notify();
            Ok(Json(json!({
                "ok": true,
                "server_id": target.plugin_key,
                "connectionId": target.id,
                "accountLabel": target.account_label,
                "removed": true,
                "reset": false,
            })))
        }

        "SetMcpInstructions" => {
            let server_id = req
                .arguments
                .get("server_id")
                .or_else(|| req.arguments.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_server_id",
                        "SetMcpInstructions requires server_id",
                    )
                })?;
            let raw_instructions = req
                .arguments
                .get("instructions")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_instructions",
                        "SetMcpInstructions requires string 'instructions' (pass empty string to clear)",
                    )
                })?;
            let trimmed_instructions = raw_instructions.trim();
            if trimmed_instructions.chars().count() > 4000 {
                return Err(ApiError::bad_request(
                    "instructions_too_long",
                    "MCP server instructions must be at most 4000 characters",
                ));
            }
            let account_filter = req
                .arguments
                .get("account_label")
                .or_else(|| req.arguments.get("accountLabel"))
                .and_then(Value::as_str)
                .map(normalize_mcp_account_label)
                .transpose()?;

            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let owner_conns = list_owner_mcp_connections(&plugins_repo, &bot).await?;
            let mut targets = match_mcp_connections_by_server_id(&owner_conns, server_id);
            if let Some(ref acct) = account_filter {
                targets.retain(|c| {
                    normalize_mcp_account_label(&c.account_label)
                        .ok()
                        .as_deref()
                        == Some(acct.as_str())
                });
            }
            if targets.is_empty() {
                return Err(ApiError::not_found(
                    "connection_not_found",
                    format!(
                        "No installed MCP server '{server_id}'. Run GetMcpServerStatus to list every server with its identifier."
                    ),
                ));
            }

            let cleared = trimmed_instructions.is_empty();
            let mut updated_ids = Vec::with_capacity(targets.len());
            let resolved_server_id = targets[0].plugin_key.clone();
            for conn in targets {
                let mut cfg = conn.config.as_object().cloned().unwrap_or_default();
                if cleared {
                    cfg.remove("instructions");
                } else {
                    cfg.insert("instructions".to_owned(), json!(trimmed_instructions));
                }
                plugins_repo
                    .update_connection_state(
                        conn.id,
                        conn.status,
                        &Value::Object(cfg),
                        None,
                        conn.last_error.as_deref(),
                    )
                    .await?;
                updated_ids.push(conn.id);
            }
            state.wakeup.notify();

            Ok(Json(json!({
                "ok": true,
                "server_id": resolved_server_id,
                "updatedCount": updated_ids.len(),
                "connectionIds": updated_ids,
                "instructions": if cleared { Value::Null } else { json!(trimmed_instructions) },
                "cleared": cleared,
                "note": "Custom instructions saved. They will appear in GetMcpServerStatus immediately and take effect in the tool catalog on the next compaction epoch to preserve prompt cache stability.",
            })))
        }

        "UploadFile" => {
            let research_readonly = effective_is_subagent
                && effective_subagent_type
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("research_readonly"));
            let out = super::connector_transfer::execute_upload_file_internal(
                &state,
                &bot,
                &req.arguments,
                research_readonly,
            )
            .await?;
            Ok(Json(out))
        }

        "DownloadFile" => {
            let research_readonly = effective_is_subagent
                && effective_subagent_type
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("research_readonly"));
            let out = super::connector_transfer::execute_download_file_internal(
                &state,
                &bot,
                &req.arguments,
                research_readonly,
            )
            .await?;
            Ok(Json(out))
        }

        "DraftExternalMessage" => {
            if matches!(
                effective_origin.as_deref(),
                Some("routine" | "automation" | "curation" | "voice_digest_silent")
            ) {
                return Err(ApiError::forbidden(
                    "draft_background_forbidden",
                    "Background routines cannot post DraftExternalMessage cards directly; call WakeParent instead.",
                ));
            }
            let platform = req
                .arguments
                .get("platform")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if platform != "email" {
                return Err(ApiError::bad_request(
                    "unsupported_draft_platform",
                    format!(
                        "DraftExternalMessage currently supports platform 'email', got '{platform}'"
                    ),
                ));
            }
            let body = req
                .arguments
                .get("body")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("invalid_draft", "DraftExternalMessage requires body")
                })?
                .to_owned();
            let subject = req
                .arguments
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let to: Vec<String> = req
                .arguments
                .get("to")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if to.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_draft_recipients",
                    "DraftExternalMessage requires at least one recipient in 'to'",
                ));
            }
            let cc: Vec<String> = req
                .arguments
                .get("cc")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let provider_id = req
                .arguments
                .get("providerIdentifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let plugins_repo = Spec010PluginRepo::new(state.pool.clone());
            let email_conns = plugins_repo.list_connections(Some("email")).await?;
            let requested_from = req
                .arguments
                .get("from")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());

            let matched_conn = email_conns
                .into_iter()
                .filter(|c| c.status == PluginConnectionStatus::Ready)
                .filter(
                    |c| match c.config.get("ownerUserId").and_then(Value::as_str) {
                        Some(owner) if !owner.is_empty() => owner == bot.owner_user_id,
                        _ => bot.space_type != SpaceType::Enterprise,
                    },
                )
                .find(|c| {
                    if let Some(pid) = provider_id {
                        if c.id.to_string() == pid
                            || c.account_label.eq_ignore_ascii_case(pid)
                            || c.plugin_key.eq_ignore_ascii_case(pid)
                        {
                            return true;
                        }
                        if let Some(addr) = c
                            .config
                            .get("values")
                            .and_then(|v| v.get("EMAIL_ADDRESS"))
                            .and_then(Value::as_str)
                            && addr.eq_ignore_ascii_case(pid)
                        {
                            return true;
                        }
                        return false;
                    }
                    if let Some(ref f) = requested_from {
                        return c
                            .config
                            .get("values")
                            .and_then(|v| v.get("EMAIL_ADDRESS"))
                            .and_then(Value::as_str)
                            .is_some_and(|a| a.eq_ignore_ascii_case(f));
                    }
                    true
                })
                .ok_or_else(|| {
                    ApiError::conflict(
                        "draft_unavailable",
                        "No ready email connection matches providerIdentifier / from",
                    )
                })?;

            let from = requested_from.unwrap_or_else(|| {
                matched_conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("EMAIL_ADDRESS"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
            });

            let draft_auth = crate::auth::AuthContext {
                user_id: bot.owner_user_id.clone(),
                username: None,
                session_id: None,
                source: botseat_core::enums::SessionSource::Local,
                is_owner: true,
                explicit_bearer: false,
                enterprise_id: state.config.space_env.enterprise_id.clone(),
                space_type: bot.space_type,
                policy_state: botseat_core::enums::SpacePolicyState::Active,
                actor_ownership_epoch: Some(bot.ownership_epoch),
                client_type: None,
            };
            let draft_req = crate::plugins::drafts_and_bitwarden::CreateExternalDraftRequest {
                connection_id: matched_conn.id,
                bot_id: bot.id,
                channel_id: req.channel_id,
                from,
                to,
                cc,
                subject,
                body,
                html: req
                    .arguments
                    .get("htmlBody")
                    .or_else(|| req.arguments.get("html"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                reply_to_message_id: req
                    .arguments
                    .get("replyToMessageId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                forward_message_id: req
                    .arguments
                    .get("forwardMessageId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                attachments: req
                    .arguments
                    .get("attachments")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                wait_for_review: req
                    .arguments
                    .get("waitForReview")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                source_call_id: req
                    .arguments
                    .get("sourceCallId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            let out = crate::plugins::drafts_and_bitwarden::create_external_draft_core(
                &state,
                &draft_auth,
                draft_req,
            )
            .await?;
            state.wakeup.notify();
            Ok(Json(out))
        }

        // --------------------------------------------------------------------
        // Saved Credential Providers (Bitwarden / Vaultwarden & 1Password, `Spec 010.4`)
        // (`GetCredentialProviderStatus`, `ListCredentials`,
        //  `RequestCredentialReadApproval`, `ReadCredential`)
        // --------------------------------------------------------------------
        "GetCredentialProviderStatus" => {
            if effective_is_subagent
                && normalize_subagent_type(effective_subagent_type.as_deref())
                    != botseat_core::subagent::SubagentType::ComputerUse
            {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Credential status queries are available only to the user-facing agent or computerUse subagent",
                ));
            }
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Background automation runs cannot query credential providers",
                ));
            }
            let cred_auth = crate::auth::AuthContext {
                user_id: bot.owner_user_id.clone(),
                username: None,
                session_id: None,
                source: botseat_core::enums::SessionSource::Local,
                is_owner: true,
                explicit_bearer: false,
                enterprise_id: state.config.space_env.enterprise_id.clone(),
                space_type: bot.space_type,
                policy_state: botseat_core::enums::SpacePolicyState::Active,
                actor_ownership_epoch: Some(bot.ownership_epoch),
                client_type: None,
            };
            let out = crate::plugins::drafts_and_bitwarden::credential_provider_status_core(
                &state, &cred_auth,
            )
            .await?;
            Ok(Json(out))
        }

        "ListCredentials" => {
            if effective_is_subagent
                && normalize_subagent_type(effective_subagent_type.as_deref())
                    != botseat_core::subagent::SubagentType::ComputerUse
            {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Credential listings are available only to the user-facing agent or computerUse subagent",
                ));
            }
            let cred_auth = crate::auth::AuthContext {
                user_id: bot.owner_user_id.clone(),
                username: None,
                session_id: None,
                source: botseat_core::enums::SessionSource::Local,
                is_owner: true,
                explicit_bearer: false,
                enterprise_id: state.config.space_env.enterprise_id.clone(),
                space_type: bot.space_type,
                policy_state: botseat_core::enums::SpacePolicyState::Active,
                actor_ownership_epoch: Some(bot.ownership_epoch),
                client_type: None,
            };
            let site = req
                .arguments
                .get("site")
                .or_else(|| req.arguments.get("hostname"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let query = req
                .arguments
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let provider = req
                .arguments
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if is_background_automation_origin(effective_origin.as_deref()) {
                if effective_origin.as_deref() == Some("routine") {
                    let out = crate::plugins::drafts_and_bitwarden::list_routine_granted_credentials_core(
                        &state, &cred_auth, bot.id, site, query, provider,
                    )
                    .await?;
                    return Ok(Json(out));
                }
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Background automation runs cannot list saved credentials",
                ));
            }
            let out = crate::plugins::drafts_and_bitwarden::list_credentials_core_for_bot(
                &state,
                &cred_auth,
                Some(bot.id),
                site,
                query,
                provider,
            )
            .await?;
            Ok(Json(out))
        }

        "RequestRoutineWebhookSecret" => boxed_arm(async {
            if effective_is_subagent {
                return Err(ApiError::forbidden(
                    "webhook_secret_tool_forbidden",
                    "RequestRoutineWebhookSecret is only available to the user-facing bot, not subagents",
                ));
            }
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Err(ApiError::forbidden(
                    "webhook_secret_tool_forbidden",
                    "Background automation runs cannot request interactive webhook secret approvals",
                ));
            }
            let target_raw = req
                .arguments
                .get("routineId")
                .or_else(|| req.arguments.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_routine_id",
                        "RequestRoutineWebhookSecret requires 'routineId'",
                    )
                })?;

            let r_repo = Spec005RoutineRepo::new(state.pool.clone());
            let routine = if let Ok(uid) = Uuid::parse_str(target_raw) {
                let Some(r) = r_repo.get_routine(uid).await? else {
                    return Err(ApiError::not_found(
                        "routine_not_found",
                        format!("Routine '{uid}' not found"),
                    ));
                };
                if r.bot_id != Some(bot.id) && r.executor_bot_id != Some(bot.id) {
                    return Err(ApiError::forbidden(
                        "routine_forbidden",
                        "Routine does not belong to this bot",
                    ));
                }
                r
            } else {
                let matches = r_repo.find_bot_routines_by_slug(bot.id, target_raw).await?;
                match matches.len() {
                    0 => {
                        return Err(ApiError::not_found(
                            "routine_not_found",
                            format!("Routine '{target_raw}' not found for this bot"),
                        ));
                    }
                    1 => matches.into_iter().next().unwrap(),
                    _ => {
                        return Err(ApiError::conflict(
                            "slug_ambiguous",
                            format!(
                                "Multiple routines share slug '{target_raw}'; specify the exact routine UUID"
                            ),
                        ));
                    }
                }
            };

            let wh = match r_repo.get_webhook_for_routine(routine.id).await? {
                Some(w) => w,
                None if crate::spec005::routines::trigger_contains_webhook(&routine.trigger_config) => {
                    crate::spec005::routines::ensure_routine_generic_webhook(
                        &state,
                        &bot.owner_user_id,
                        &routine,
                    )
                    .await?
                }
                None => {
                    return Err(ApiError::conflict(
                        "routine_webhook_not_found",
                        "This routine does not have a webhook trigger configured yet. Add a webhook trigger first via UpdateRoutine.",
                    ));
                }
            };

            let base_url =
                crate::settings::webhooks::resolve_public_webhook_base_url(&state).await?;
            let callback_url = format!("{base_url}/api/v0/automation-hooks/{}", wh.id);

            // Mode 2: Consume an approved single-use request and return the secret
            if let Some(approval_id_str) = req
                .arguments
                .get("approvalId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let approval_id = Uuid::parse_str(approval_id_str).map_err(|_| {
                    ApiError::bad_request("invalid_approval_id", "Invalid approvalId UUID")
                })?;
                let consumed = r_repo
                    .consume_routine_webhook_secret_approval(
                        approval_id,
                        &bot.owner_user_id,
                        bot.id,
                        routine.id,
                    )
                    .await?;
                let Some(approval) = consumed else {
                    return Err(ApiError::forbidden(
                        "webhook_secret_approval_required",
                        "Approval request is missing, denied, expired, not yet approved, or already consumed. Ask the owner via a new approval card only if requested.",
                    ));
                };

                let now = Utc::now();
                if let Some(msg_id) = approval.message_id {
                    let _ = sqlx::query(
                        r#"
                        UPDATE channel_messages
                        SET metadata = COALESCE(metadata, '{}'::jsonb) || $2::jsonb,
                            updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(msg_id)
                    .bind(json!({
                        "cardState": "consumed",
                        "consumedAt": now.to_rfc3339(),
                    }))
                    .execute(&state.pool)
                    .await;
                    if let Some(ch_id) = approval.channel_id {
                        crate::plugins::drafts_and_bitwarden::emit_card_state_event(
                            &state.pool,
                            ch_id,
                            msg_id,
                            "consumed",
                        )
                        .await;
                    }
                }

                let bearer_token = Spec005RoutineRepo::decrypt_webhook_secret(
                    &state.config.auth_secret,
                    &wh,
                )?
                .ok_or_else(|| {
                    ApiError::conflict(
                        "webhook_secret_unavailable",
                        "Webhook secret is unavailable; rotate the webhook secret in routine settings and retry.",
                    )
                })?;

                state.wakeup.notify();
                return Ok(Json(json!({
                    "ok": true,
                    "consumed": true,
                    "approvalId": approval.id,
                    "routineId": routine.id,
                    "routineName": routine.name,
                    "webhookId": wh.id,
                    "sourceKind": wh.source_kind,
                    "callbackUrl": callback_url,
                    "legacyCallbackUrl": format!("{base_url}/api/automation-hooks/{}", wh.id),
                    "bearerToken": bearer_token,
                    "authorizationHeader": format!("Bearer {bearer_token}"),
                    "note": "Single-use webhook secret retrieved for configuration. Never echo the raw bearer token in ordinary chat replies.",
                })));
            }

            // Mode 1: Create single-use approval request + post interactive card to owner channel
            let reason = req
                .arguments
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_reason",
                        "RequestRoutineWebhookSecret requires a non-empty 'reason' when requesting approval",
                    )
                })?
                .chars()
                .take(500)
                .collect::<String>();

            let target_channel_id =
                crate::plugins::drafts_and_bitwarden::resolve_owner_bot_dm_channel(
                    &state,
                    bot.id,
                    effective_channel_id,
                )
                .await?;
            let now = Utc::now();
            let expires_at = now + chrono::Duration::minutes(15);
            let approval_id = new_uuid_v7();
            let msg_id = new_uuid_v7();
            let card_meta = json!({
                "type": "routine-webhook-secret",
                "cardType": "routine-webhook-secret",
                "cardState": "pending",
                "approvalId": approval_id,
                "ownerUserId": bot.owner_user_id,
                "botId": bot.id,
                "routineId": routine.id,
                "routineName": routine.name,
                "webhookId": wh.id,
                "sourceKind": wh.source_kind,
                "callbackUrl": callback_url,
                "reason": reason,
                "grantMode": "once",
                "expiresAt": expires_at.to_rfc3339(),
            });
            let content = format!(
                "Approval requested to access webhook secret for routine '{}' ({})",
                routine.name, reason
            );
            sqlx::query(
                r#"
                INSERT INTO channel_messages (
                    id, channel_id, sender_kind, sender_bot_id, conversation_source,
                    content, message_status, metadata, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, 'channel', $5, $6, $7, $8, $8)
                "#,
            )
            .bind(msg_id)
            .bind(target_channel_id)
            .bind(botseat_core::enums::MessageSenderKind::Agent.as_str())
            .bind(bot.id)
            .bind(&content)
            .bind(botseat_core::enums::MessageStatus::Completed.as_str())
            .bind(&card_meta)
            .bind(now)
            .execute(&state.pool)
            .await?;

            let _ = botseat_db::EventLogRepo::new(state.pool.clone())
                .append(&botseat_core::models::NewEvent {
                    topic: botseat_core::event_topics::MESSAGE_ACCEPTED.to_owned(),
                    entity_id: Some(target_channel_id.to_string()),
                    payload: json!({
                        "channelId": target_channel_id,
                        "messageId": msg_id,
                        "senderKind": botseat_core::enums::MessageSenderKind::Agent.as_str(),
                        "senderBotId": bot.id,
                        "cardType": "routine-webhook-secret",
                        "approvalId": approval_id,
                    }),
                })
                .await;

            let p_repo = Spec010PluginRepo::new(state.pool.clone());
            let approval = botseat_core::models::ApprovalRequest {
                id: approval_id,
                kind: botseat_core::enums::ApprovalKind::RoutineWebhookSecret,
                owner_user_id: bot.owner_user_id.clone(),
                bot_id: Some(bot.id),
                run_id: req.run_id,
                channel_id: Some(target_channel_id),
                message_id: Some(msg_id),
                source_call_id: None,
                status: botseat_core::enums::ApprovalStatus::ApprovalPending,
                policy_version: Some(1),
                read_lease_digest: None,
                request_payload: json!({
                    "routineId": routine.id.to_string(),
                    "routineName": routine.name,
                    "webhookId": wh.id.to_string(),
                    "callbackUrl": callback_url,
                    "reason": reason,
                    "originChannelId": target_channel_id.to_string(),
                }),
                decision_payload: None,
                expires_at: Some(expires_at),
                decided_at: None,
                consumed_at: None,
                created_at: now,
                updated_at: now,
            };
            p_repo.insert_approval(&approval).await?;
            state.wakeup.notify();

            Ok(Json(json!({
                "ok": true,
                "status": "approval_pending",
                "approvalId": approval.id,
                "messageId": msg_id,
                "channelId": target_channel_id,
                "routineId": routine.id,
                "routineName": routine.name,
                "webhookId": wh.id,
                "callbackUrl": callback_url,
                "expiresAt": expires_at,
                "note": "An interactive approval card has been sent to the owner. Wait for the user to approve before calling RequestRoutineWebhookSecret again with approvalId.",
            })))
        })
        .await,
        "RequestCredentialReadApproval" => {
            if effective_is_subagent
                && normalize_subagent_type(effective_subagent_type.as_deref())
                    != botseat_core::subagent::SubagentType::ComputerUse
            {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Credential approval requests are available only to the user-facing agent or computerUse subagent",
                ));
            }
            if is_background_automation_origin(effective_origin.as_deref()) {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Background automation runs cannot request interactive credential approvals",
                ));
            }
            let conn_id_str = req
                .arguments
                .get("connectionId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_connection_id",
                        "RequestCredentialReadApproval requires 'connectionId'",
                    )
                })?;
            let connection_id = Uuid::parse_str(conn_id_str).map_err(|_| {
                ApiError::bad_request("invalid_connection_id", "Invalid connectionId UUID")
            })?;
            let item_id = req
                .arguments
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_item_id",
                        "RequestCredentialReadApproval requires 'itemId'",
                    )
                })?
                .to_owned();
            let item_title = req
                .arguments
                .get("itemTitle")
                .or_else(|| req.arguments.get("title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_item_title",
                        "RequestCredentialReadApproval requires 'itemTitle'",
                    )
                })?
                .to_owned();
            let target_hostname = req
                .arguments
                .get("targetHostname")
                .or_else(|| req.arguments.get("hostname"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_target_hostname",
                        "RequestCredentialReadApproval requires 'targetHostname'",
                    )
                })?
                .to_owned();
            let fields: Vec<String> = req
                .arguments
                .get("fields")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let cred_auth = crate::auth::AuthContext {
                user_id: bot.owner_user_id.clone(),
                username: None,
                session_id: None,
                source: botseat_core::enums::SessionSource::Local,
                is_owner: true,
                explicit_bearer: false,
                enterprise_id: state.config.space_env.enterprise_id.clone(),
                space_type: bot.space_type,
                policy_state: botseat_core::enums::SpacePolicyState::Active,
                actor_ownership_epoch: Some(bot.ownership_epoch),
                client_type: None,
            };
            let body = crate::plugins::drafts_and_bitwarden::BitwardenApprovalRequestBody {
                connection_id,
                item_id,
                vault_id: req
                    .arguments
                    .get("vaultId")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
                item_title,
                target_hostname,
                fields,
                task_scope_id: req
                    .arguments
                    .get("taskScopeId")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default(),
                bot_id: Some(bot.id),
                run_id: req.run_id,
                channel_id: effective_channel_id,
                source_call_id: req
                    .arguments
                    .get("sourceCallId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                ttl_seconds: req.arguments.get("ttlSeconds").and_then(Value::as_i64),
            };
            let out = crate::plugins::drafts_and_bitwarden::request_credential_approval_core(
                &state, &cred_auth, body,
            )
            .await?;
            Ok(Json(out))
        }

        "ReadCredential" => {
            if effective_is_subagent
                && normalize_subagent_type(effective_subagent_type.as_deref())
                    != botseat_core::subagent::SubagentType::ComputerUse
            {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Credential reads are available only to the user-facing agent or computerUse subagent",
                ));
            }
            let is_bg = is_background_automation_origin(effective_origin.as_deref());
            let is_routine_bg = is_bg && effective_origin.as_deref() == Some("routine");
            if is_bg && !is_routine_bg {
                return Err(ApiError::forbidden(
                    "credential_tool_forbidden",
                    "Background automation runs cannot read credentials",
                ));
            }
            if is_routine_bg {
                let has_grants = botseat_db::Spec010PluginRepo::new(state.pool.clone())
                    .has_active_routine_credential_grants(&bot.owner_user_id, bot.id)
                    .await?;
                if !has_grants {
                    return Err(ApiError::forbidden(
                        "credential_tool_forbidden",
                        "Background automation runs cannot read credentials without pre-authorized routine grants",
                    ));
                }
            }
            let conn_id_str = req
                .arguments
                .get("connectionId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_connection_id",
                        "ReadCredential requires 'connectionId'",
                    )
                })?;
            let connection_id = Uuid::parse_str(conn_id_str).map_err(|_| {
                ApiError::bad_request("invalid_connection_id", "Invalid connectionId UUID")
            })?;
            let item_id = req
                .arguments
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request("missing_item_id", "ReadCredential requires 'itemId'")
                })?
                .to_owned();
            let approval_id = req
                .arguments
                .get("approvalId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Uuid::parse_str)
                .transpose()
                .map_err(|_| {
                    ApiError::bad_request("invalid_approval_id", "Invalid approvalId UUID")
                })?;
            let field = req
                .arguments
                .get("field")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let fields: Vec<String> = req
                .arguments
                .get("fields")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let cred_auth = crate::auth::AuthContext {
                user_id: bot.owner_user_id.clone(),
                username: None,
                session_id: None,
                source: botseat_core::enums::SessionSource::Local,
                is_owner: true,
                explicit_bearer: false,
                enterprise_id: state.config.space_env.enterprise_id.clone(),
                space_type: bot.space_type,
                policy_state: botseat_core::enums::SpacePolicyState::Active,
                actor_ownership_epoch: Some(bot.ownership_epoch),
                client_type: None,
            };
            let body = crate::plugins::drafts_and_bitwarden::BitwardenReadRequest {
                connection_id,
                item_id,
                vault_id: req
                    .arguments
                    .get("vaultId")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
                field,
                fields,
                approval_id,
                task_scope_id: req
                    .arguments
                    .get("taskScopeId")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default(),
                read_lease_digest: String::new(),
                target_hostname: req
                    .arguments
                    .get("targetHostname")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
                bot_id: Some(bot.id),
                // Interactive approvals are typically requested in Turn 1 (run_1) and consumed
                // after owner approval in Turn 2 (run_2); scope is enforced by owner_user_id,
                // bot_id, connection_id, item_id, approval_id/task_scope_id, TTL, and single-use.
                run_id: None,
            };
            if is_routine_bg {
                let out =
                    crate::plugins::drafts_and_bitwarden::read_credential_via_routine_grant_core(
                        &state, &cred_auth, bot.id, body, req.run_id,
                    )
                    .await?;
                return Ok(Json(out));
            }
            // Internal authenticated worker calls first verify a single-use PG17 approval (if one
            // exists), and if no fresh single-use approval is available, seamlessly fall back to an
            // active short-term or permanent `allow_in_chat` grant for this exact bot/item/host/fields.
            let body_for_grant = crate::plugins::drafts_and_bitwarden::BitwardenReadRequest {
                connection_id: body.connection_id,
                item_id: body.item_id.clone(),
                vault_id: body.vault_id.clone(),
                field: body.field.clone(),
                fields: body.fields.clone(),
                approval_id: None,
                task_scope_id: String::new(),
                read_lease_digest: String::new(),
                target_hostname: body.target_hostname.clone(),
                bot_id: body.bot_id,
                run_id: body.run_id,
            };
            let out = match crate::plugins::drafts_and_bitwarden::read_credential_core(
                &state, &cred_auth, body, false, false, req.run_id,
            )
            .await
            {
                Ok(v) => v,
                Err(err) => {
                    let err_code = match &err {
                        ApiError::Core(c) => c.code(),
                        ApiError::Custom { code, .. } => code.as_str(),
                        ApiError::RangeNotSatisfiable { .. } => "",
                    };
                    let is_approval_err = matches!(
                        err_code,
                        "bitwarden_approval_required" | "bitwarden_approval_expired"
                    );
                    if is_approval_err {
                        crate::plugins::drafts_and_bitwarden::read_credential_via_grant_core(
                            &state,
                            &cred_auth,
                            bot.id,
                            body_for_grant,
                            req.run_id,
                            false,
                        )
                        .await
                        .map_err(|_| err)?
                    } else {
                        return Err(err);
                    }
                }
            };
            Ok(Json(out))
        }

        // --------------------------------------------------------------------
        // Enterprise Hub-Governed Templates & Skills (`Spec 011` / `Spec 004.2`)
        // (`SearchEnterpriseTemplates`, `GetEnterpriseTemplate`,
        //  `InstallEnterpriseTemplate`, `InstallEnterpriseSkill`, `InvokeEnterpriseTemplate`)
        // --------------------------------------------------------------------
        "SearchEnterpriseTemplates" => {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_templates_disabled",
                    "Enterprise templates are only available in enterprise spaces",
                ));
            }
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .clone()
                .unwrap_or_else(|| "enterprise".to_owned());
            let query = req
                .arguments
                .get("query")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_lowercase())
                .unwrap_or_default();
            let raw_kind = req
                .arguments
                .get("templateKind")
                .or_else(|| req.arguments.get("kind"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty() && s != "all");
            let normalized_kind = raw_kind.as_deref().map(|k| match k {
                "enterprise_bot" | "role_bot" | "bot_role" | "role" => "bot_role",
                "outcome_workflow" | "workflow" => "outcome_workflow",
                other => other,
            });
            let include_skills = req
                .arguments
                .get("includeSkills")
                .and_then(Value::as_bool)
                .unwrap_or(true);

            let catalog = state
                .enterprise
                .hub_client
                .get_collab_json(
                    &state.config,
                    &bot.owner_user_id,
                    "/api/v1/templates/catalog",
                )
                .await?;
            let items = catalog
                .get("templates")
                .or_else(|| catalog.get("items"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            let assets_repo = botseat_db::Spec011AssetsRepo::new(state.pool.clone());
            let prov_assets = assets_repo
                .list_assets(
                    &ent_id,
                    Some(&bot.owner_user_id),
                    Some(botseat_core::enums::EnterpriseAssetKind::TemplateProvenance),
                )
                .await
                .unwrap_or_default();
            let installed_skills = assets_repo
                .list_assets(
                    &ent_id,
                    Some(&bot.owner_user_id),
                    Some(botseat_core::enums::EnterpriseAssetKind::EnterpriseSkill),
                )
                .await
                .unwrap_or_default();
            let active_bots = botseat_db::BotRepo::new(state.pool.clone())
                .list_active_bots_by_owner(&bot.owner_user_id)
                .await
                .unwrap_or_default();

            let filtered_templates: Vec<Value> = items
                .into_iter()
                .filter(|item| {
                    if let Some(kf) = normalized_kind {
                        let item_k = item
                            .get("kind")
                            .or_else(|| item.get("templateKind"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let item_norm = match item_k {
                            "enterprise_bot" | "role_bot" | "bot_role" => "bot_role",
                            other => other,
                        };
                        if item_norm != kf {
                            return false;
                        }
                    }
                    if query.is_empty() {
                        return true;
                    }
                    item.to_string().to_lowercase().contains(&query)
                })
                .map(|item| {
                    let tid = item
                        .get("templateId")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let applied_prefix = format!("template:{tid}:");
                    let applied_to_current_bot = installed_skills.iter().any(|sk| {
                        sk.bot_id == Some(bot.id)
                            && sk.policy_status == "active"
                            && sk.asset_key.starts_with(&applied_prefix)
                    });
                    let instantiated_bots: Vec<Value> = prov_assets
                        .iter()
                        .filter(|p| {
                            p.entity_type.as_deref() == Some("bot") && p.asset_key == tid
                        })
                        .filter_map(|p| {
                            let bid = p.bot_id?;
                            let matched_bot = active_bots.iter().find(|b| {
                                b.id == bid
                                    && b.status == BotStatus::Active
                                    && b.enterprise_lifecycle == EnterpriseLifecycle::Active
                            })?;
                            Some(json!({
                                "botId": matched_bot.id,
                                "name": matched_bot.name,
                                "templateVersion": p.asset_version,
                                "policyStatus": p.policy_status,
                            }))
                        })
                        .collect();

                    let mut out = item.clone();
                    if let Some(obj) = out.as_object_mut() {
                        obj.insert(
                            "appliedToCurrentBot".to_owned(),
                            json!(applied_to_current_bot),
                        );
                        obj.insert("instantiatedBots".to_owned(), json!(instantiated_bots));
                    }
                    out
                })
                .collect();

            let skills_list: Vec<Value> = if include_skills {
                let raw_skills = state
                    .enterprise
                    .hub_client
                    .get_collab_json(
                        &state.config,
                        &bot.owner_user_id,
                        "/api/v1/templates/assets?kind=skill",
                    )
                    .await
                    .ok()
                    .and_then(|v| {
                        v.get("items")
                            .or_else(|| v.get("assets"))
                            .or_else(|| v.get("skills"))
                            .and_then(Value::as_array)
                            .cloned()
                    })
                    .unwrap_or_default();
                raw_skills
                    .into_iter()
                    .filter(|sk| {
                        query.is_empty() || sk.to_string().to_lowercase().contains(&query)
                    })
                    .map(|sk| {
                        let aid = sk
                            .get("assetId")
                            .or_else(|| sk.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let active_inst = installed_skills.iter().find(|inst| {
                            inst.asset_key == aid
                                && inst.policy_status == "active"
                                && (inst.bot_id.is_none() || inst.bot_id == Some(bot.id))
                        });
                        let mut out = sk.clone();
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert("installed".to_owned(), json!(active_inst.is_some()));
                            obj.insert(
                                "installedScope".to_owned(),
                                json!(active_inst.and_then(|i| i.entity_type.clone())),
                            );
                            obj.insert(
                                "savedSkillSlug".to_owned(),
                                json!(active_inst.and_then(|i| {
                                    i.metadata
                                        .get("slug")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                })),
                            );
                        }
                        out
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let template_count = filtered_templates.len();
            let skill_count = skills_list.len();
            let hint = if template_count == 0 && skill_count == 0 {
                if query.is_empty() {
                    "No published enterprise templates or approved enterprise skills are currently available in Hub for this account.".to_owned()
                } else {
                    format!("No published enterprise templates or skills matched \"{query}\". Retry with no query to browse the full approved catalog.")
                }
            } else {
                "Use GetEnterpriseTemplate(templateId) for full details, InstallEnterpriseTemplate or InstallEnterpriseSkill to install, or InvokeEnterpriseTemplate to execute immediately.".to_owned()
            };

            Ok(Json(json!({
                "ok": true,
                "enterpriseId": ent_id,
                "query": if query.is_empty() { Value::Null } else { json!(query) },
                "templateCount": template_count,
                "skillCount": skill_count,
                "total": template_count,
                "templates": filtered_templates,
                "skills": skills_list,
                "hint": hint,
            })))
        }

        "GetEnterpriseTemplate" => {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_templates_disabled",
                    "Enterprise templates are only available in enterprise spaces",
                ));
            }
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .clone()
                .unwrap_or_else(|| "enterprise".to_owned());
            let template_id = req
                .arguments
                .get("templateId")
                .or_else(|| req.arguments.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_template_id",
                        "GetEnterpriseTemplate requires 'templateId'",
                    )
                })?;
            let tpl = state
                .enterprise
                .hub_client
                .get_collab_json(
                    &state.config,
                    &bot.owner_user_id,
                    &format!("/api/v1/templates/catalog/{template_id}"),
                )
                .await?;

            let assets_repo = botseat_db::Spec011AssetsRepo::new(state.pool.clone());
            let current_mounts = assets_repo
                .list_assets(
                    &ent_id,
                    Some(&bot.owner_user_id),
                    Some(botseat_core::enums::EnterpriseAssetKind::KnowledgeMount),
                )
                .await
                .unwrap_or_default();
            let prov_assets = assets_repo
                .list_assets(
                    &ent_id,
                    Some(&bot.owner_user_id),
                    Some(botseat_core::enums::EnterpriseAssetKind::TemplateProvenance),
                )
                .await
                .unwrap_or_default();
            let active_bots = botseat_db::BotRepo::new(state.pool.clone())
                .list_active_bots_by_owner(&bot.owner_user_id)
                .await
                .unwrap_or_default();

            let instantiated_bots: Vec<Value> = prov_assets
                .iter()
                .filter(|p| p.entity_type.as_deref() == Some("bot") && p.asset_key == template_id)
                .filter_map(|p| {
                    let bid = p.bot_id?;
                    let b = active_bots.iter().find(|b| {
                        b.id == bid
                            && b.status == BotStatus::Active
                            && b.enterprise_lifecycle == EnterpriseLifecycle::Active
                    })?;
                    Some(json!({
                        "botId": b.id,
                        "name": b.name,
                        "templateVersion": p.asset_version,
                        "policyStatus": p.policy_status,
                    }))
                })
                .collect();

            let knowledge_files: Vec<Value> = tpl
                .get("knowledgeFiles")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|kf| {
                            let fid = kf.get("fileId").and_then(Value::as_str).unwrap_or("");
                            let mounted = current_mounts.iter().any(|m| {
                                m.bot_id == Some(bot.id)
                                    && m.asset_key == fid
                                    && m.policy_status == "active"
                            });
                            let mut out = kf.clone();
                            if let Some(obj) = out.as_object_mut() {
                                obj.insert("mountedOnCurrentBot".to_owned(), json!(mounted));
                            }
                            out
                        })
                        .collect()
                })
                .unwrap_or_default();

            let layer = tpl
                .get("professionalCapabilityLayer")
                .or_else(|| tpl.get("payload"))
                .unwrap_or(&tpl);
            Ok(Json(json!({
                "ok": true,
                "templateId": tpl.get("templateId").or_else(|| tpl.get("id")).cloned().unwrap_or_else(|| json!(template_id)),
                "templateKind": tpl.get("kind").cloned().unwrap_or_else(|| json!("bot_role")),
                "title": tpl.get("title").or_else(|| tpl.get("name")).cloned().unwrap_or_else(|| json!(template_id)),
                "summary": tpl.get("description").cloned().unwrap_or_else(|| json!("")),
                "version": tpl.get("version").cloned().unwrap_or_else(|| json!("1.0.0")),
                "instructions": crate::enterprise::template_routes::extract_template_instructions(&tpl),
                "skills": layer.get("skills").cloned().unwrap_or_else(|| json!([])),
                "skillRefs": layer.get("skillRefs").cloned().unwrap_or_else(|| json!([])),
                "workflowNodes": layer.get("workflowNodes").or_else(|| layer.get("tasks")).cloned().unwrap_or_else(|| json!([])),
                "acceptanceCriteria": layer.get("acceptanceCriteria").cloned().unwrap_or_else(|| json!([])),
                "requiredPlugins": tpl.get("requiredPlugins").cloned().unwrap_or_else(|| json!([])),
                "knowledgeFiles": knowledge_files,
                "instantiatedBots": instantiated_bots,
                "template": tpl,
            })))
        }

        "InstallEnterpriseTemplate" => {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_templates_disabled",
                    "Enterprise templates are only available in enterprise spaces",
                ));
            }
            if req.is_subagent
                || matches!(
                    req.run_origin.as_deref(),
                    Some("routine" | "background" | "scheduled")
                )
            {
                return Err(ApiError::forbidden(
                    "enterprise_template_install_forbidden",
                    "InstallEnterpriseTemplate can only be invoked from an interactive user-facing conversation",
                ));
            }
            let template_id = req
                .arguments
                .get("templateId")
                .or_else(|| req.arguments.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_template_id",
                        "InstallEnterpriseTemplate requires 'templateId'",
                    )
                })?;
            let requested_version = req
                .arguments
                .get("templateVersion")
                .or_else(|| req.arguments.get("version"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mode = req
                .arguments
                .get("mode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("apply_to_self");
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .clone()
                .unwrap_or_else(|| "enterprise".to_owned());

            if mode == "create_bot" {
                let tpl = state
                    .enterprise
                    .hub_client
                    .get_collab_json(
                        &state.config,
                        &bot.owner_user_id,
                        &format!("/api/v1/templates/catalog/{template_id}"),
                    )
                    .await?;
                let kind = tpl.get("kind").and_then(Value::as_str).unwrap_or("bot_role");
                if kind == "outcome_workflow" {
                    return Ok(Json(json!({
                        "ok": true,
                        "installed": false,
                        "mode": "create_bot",
                        "requiresUserReauthorization": true,
                        "templateId": template_id,
                        "templateVersion": tpl.get("version").cloned().unwrap_or_else(|| json!("1.0.0")),
                        "templateKind": kind,
                        "title": tpl.get("title").or_else(|| tpl.get("name")).cloned().unwrap_or_else(|| json!(template_id)),
                        "guidance": "This is an enterprise Outcome workflow template. Launching a formal governed Outcome requires explicit employee reauthorization in the desktop Enterprise Templates panel. To reuse its skills and knowledge files on yourself immediately, call InstallEnterpriseTemplate with mode=\"apply_to_self\".",
                    })));
                }
                let bot_name = req
                    .arguments
                    .get("botName")
                    .or_else(|| req.arguments.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let imported = crate::enterprise::template_routes::import_bot_template_inner(
                    &state,
                    &ent_id,
                    &bot.owner_user_id,
                    template_id,
                    requested_version,
                    bot_name,
                    &[],
                )
                .await?;
                let mut out = imported;
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("ok".to_owned(), json!(true));
                    obj.insert("installed".to_owned(), json!(true));
                    obj.insert("mode".to_owned(), json!("create_bot"));
                    obj.insert(
                        "botId".to_owned(),
                        obj.get("bot")
                            .and_then(|b| b.get("id"))
                            .cloned()
                            .unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "botName".to_owned(),
                        obj.get("bot")
                            .and_then(|b| b.get("name"))
                            .cloned()
                            .unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "nextStep".to_owned(),
                        json!("A new enterprise role bot has been created and registered with Hub. You can collaborate with it via SendToAgent using its botId, or let the user open it in the sidebar."),
                    );
                }
                Ok(Json(out))
            } else {
                let applied = crate::enterprise::template_routes::apply_template_to_bot_inner(
                    &state,
                    &ent_id,
                    &bot.owner_user_id,
                    bot.id,
                    template_id,
                    requested_version,
                )
                .await?;
                let mut out = applied;
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("ok".to_owned(), json!(true));
                    obj.insert("installed".to_owned(), json!(true));
                    obj.insert("mode".to_owned(), json!("apply_to_self"));
                    obj.insert(
                        "nextStep".to_owned(),
                        json!("Installed enterprise skills and read-only knowledge files are ready immediately on disk. Call InvokeEnterpriseTemplate or follow the installed SKILL.md / knowledge files directly."),
                    );
                }
                Ok(Json(out))
            }
        }

        "InstallEnterpriseSkill" => {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_skills_disabled",
                    "Enterprise skills are only available in enterprise spaces",
                ));
            }
            if req.is_subagent
                || matches!(
                    req.run_origin.as_deref(),
                    Some("routine" | "background" | "scheduled")
                )
            {
                return Err(ApiError::forbidden(
                    "enterprise_template_install_forbidden",
                    "InstallEnterpriseSkill can only be invoked from an interactive user-facing conversation",
                ));
            }
            let asset_id = req
                .arguments
                .get("assetId")
                .or_else(|| req.arguments.get("skillId"))
                .or_else(|| req.arguments.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_skill_id",
                        "InstallEnterpriseSkill requires 'assetId'",
                    )
                })?;
            let scope_type = req
                .arguments
                .get("scopeType")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("bot");
            let target_bot_id = if scope_type.eq_ignore_ascii_case("workspace") {
                None
            } else {
                Some(bot.id)
            };
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .clone()
                .unwrap_or_else(|| "enterprise".to_owned());

            let (saved, disk_path, skill_content) =
                crate::enterprise::template_routes::install_enterprise_skill_inner(
                    &state,
                    &ent_id,
                    &bot.owner_user_id,
                    asset_id,
                    target_bot_id,
                    None,
                )
                .await?;
            Ok(Json(json!({
                "ok": true,
                "installed": true,
                "skill": saved,
                "installation": saved,
                "enterpriseSkillId": asset_id,
                "skillFilePath": disk_path.to_string_lossy(),
                "skillContent": skill_content,
                "nextStep": "This enterprise skill is installed and active immediately. Follow skillContent (or Read skillFilePath) to execute the user's request now.",
            })))
        }

        "InvokeEnterpriseTemplate" => {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_templates_disabled",
                    "Enterprise templates are only available in enterprise spaces",
                ));
            }
            let template_id = req
                .arguments
                .get("templateId")
                .or_else(|| req.arguments.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_template_id",
                        "InvokeEnterpriseTemplate requires 'templateId'",
                    )
                })?;
            let task_text = req
                .arguments
                .get("task")
                .or_else(|| req.arguments.get("input"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let mode = req
                .arguments
                .get("mode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("inline");
            let include_knowledge = req
                .arguments
                .get("includeKnowledgeContent")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .clone()
                .unwrap_or_else(|| "enterprise".to_owned());

            // 1. Fetch catalog definition and resolve version accurately
            let tpl = state
                .enterprise
                .hub_client
                .get_collab_json(
                    &state.config,
                    &bot.owner_user_id,
                    &format!("/api/v1/templates/catalog/{template_id}"),
                )
                .await?;
            let resolved_version = req
                .arguments
                .get("templateVersion")
                .or_else(|| req.arguments.get("version"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("latest"))
                .map(str::to_owned)
                .or_else(|| tpl.get("version").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| "1.0.0".to_owned());

            // 2. Live Hub compliance check (Fail-Closed)
            let check = state
                .enterprise
                .hub_client
                .post_collab_json(
                    &state.config,
                    &bot.owner_user_id,
                    &format!(
                        "/api/v1/templates/{template_id}/versions/{resolved_version}/instantiation-check"
                    ),
                    &json!({
                        "enterpriseId": ent_id,
                        "memberId": bot.owner_user_id,
                        "kind": tpl.get("kind").and_then(Value::as_str).unwrap_or("bot_role"),
                    }),
                    None,
                )
                .await?;
            if check.get("allowed").and_then(Value::as_bool) == Some(false) {
                return Err(ApiError::forbidden(
                    "enterprise_template_blocked",
                    check
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("Enterprise Hub blocked template invocation"),
                ));
            }

            let title = tpl
                .get("title")
                .or_else(|| tpl.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(template_id);

            if mode == "delegate_bot" {
                let target_bot_arg = req
                    .arguments
                    .get("targetBotId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let assets_repo = botseat_db::Spec011AssetsRepo::new(state.pool.clone());
                let provs = assets_repo
                    .list_assets(
                        &ent_id,
                        Some(&bot.owner_user_id),
                        Some(botseat_core::enums::EnterpriseAssetKind::TemplateProvenance),
                    )
                    .await
                    .unwrap_or_default();
                let active_bots = botseat_db::BotRepo::new(state.pool.clone())
                    .list_active_bots_by_owner(&bot.owner_user_id)
                    .await
                    .unwrap_or_default();
                let candidates: Vec<Value> = provs
                    .iter()
                    .filter(|p| {
                        p.entity_type.as_deref() == Some("bot")
                            && p.asset_key == template_id
                            && p.policy_status == "active"
                    })
                    .filter_map(|p| {
                        let bid = p.bot_id?;
                        let b = active_bots.iter().find(|b| {
                            b.id == bid
                                && b.status == BotStatus::Active
                                && b.enterprise_lifecycle == EnterpriseLifecycle::Active
                        })?;
                        Some(json!({
                            "botId": b.id,
                            "name": b.name,
                            "templateVersion": p.asset_version,
                            "policyStatus": p.policy_status,
                        }))
                    })
                    .collect();

                let chosen = if let Some(tid_str) = target_bot_arg {
                    candidates
                        .iter()
                        .find(|c| c.get("botId").and_then(Value::as_str) == Some(tid_str))
                        .cloned()
                } else {
                    candidates.first().cloned()
                };

                if let Some(target_bot) = chosen {
                    let bname = target_bot
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Enterprise Bot");
                    let bid = target_bot
                        .get("botId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    return Ok(Json(json!({
                        "ok": true,
                        "invoked": true,
                        "mode": "delegate_bot",
                        "templateId": template_id,
                        "templateVersion": resolved_version,
                        "title": title,
                        "task": task_text,
                        "targetBot": target_bot,
                        "suggestedTool": "SendToAgent",
                        "guidance": format!("Send the task to bot \"{bname}\" (botId: {bid}) via SendToAgent."),
                    })));
                }

                return Ok(Json(json!({
                    "ok": true,
                    "invoked": false,
                    "mode": "delegate_bot",
                    "templateId": template_id,
                    "templateVersion": resolved_version,
                    "title": title,
                    "task": task_text,
                    "candidateBots": candidates,
                    "guidance": "No active enterprise bot has been instantiated from this template yet. Call InvokeEnterpriseTemplate with mode=\"inline\" to execute directly right now, or call InstallEnterpriseTemplate with mode=\"create_bot\" first.",
                })));
            }

            // mode == "inline": mount read-only standardized knowledge files & return bounded previews
            let mounts_spec =
                crate::enterprise::template_routes::collect_knowledge_mounts_from_template(
                    &tpl,
                    &[],
                );
            let mounted = crate::enterprise::template_routes::download_and_mount_knowledge_files(
                &state,
                &ent_id,
                &bot.owner_user_id,
                "bot",
                &bot.id.to_string(),
                Some(bot.id),
                template_id,
                &mounts_spec,
            )
            .await?;

            const MAX_PER_FILE: usize = 12_288;
            const MAX_TOTAL: usize = 36_864;
            let mut remaining = MAX_TOTAL;
            let mut kf_views = Vec::with_capacity(mounted.len());
            for m in &mounted {
                let abs_path = m
                    .metadata
                    .get("absolutePath")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let mut preview: Option<String> = None;
                let mut truncated = false;
                if include_knowledge
                    && remaining > 0
                    && let Some(ref p) = abs_path
                    && let Ok(raw_text) = std::fs::read_to_string(p)
                {
                    let limit = MAX_PER_FILE.min(remaining);
                    if raw_text.len() > limit {
                        let mut cut = limit;
                        while cut > 0 && !raw_text.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        preview = Some(raw_text[..cut].to_owned());
                        truncated = true;
                        remaining = remaining.saturating_sub(cut);
                    } else {
                        remaining = remaining.saturating_sub(raw_text.len());
                        preview = Some(raw_text);
                    }
                }
                kf_views.push(json!({
                    "fileId": m.asset_key,
                    "originalFilename": m.metadata.get("originalFilename").cloned().unwrap_or(Value::Null),
                    "normalizedFilename": m.metadata.get("normalizedFilename").cloned().unwrap_or(Value::Null),
                    "normalizedFormat": m.metadata.get("normalizedFormat").cloned().unwrap_or(Value::Null),
                    "localPath": abs_path,
                    "truncated": truncated,
                    "contentPreview": preview,
                }));
            }

            let layer = tpl
                .get("professionalCapabilityLayer")
                .or_else(|| tpl.get("payload"))
                .unwrap_or(&tpl);
            Ok(Json(json!({
                "ok": true,
                "invoked": true,
                "mode": "inline",
                "templateId": template_id,
                "templateVersion": resolved_version,
                "title": title,
                "summary": tpl.get("description").cloned().unwrap_or_else(|| json!("")),
                "task": task_text,
                "instructions": crate::enterprise::template_routes::extract_template_instructions(&tpl),
                "skills": layer.get("skills").cloned().unwrap_or_else(|| json!([])),
                "skillRefs": layer.get("skillRefs").cloned().unwrap_or_else(|| json!([])),
                "workflowNodes": layer.get("workflowNodes").or_else(|| layer.get("tasks")).cloned().unwrap_or_else(|| json!([])),
                "acceptanceCriteria": layer.get("acceptanceCriteria").cloned().unwrap_or_else(|| json!([])),
                "requiredPlugins": tpl.get("requiredPlugins").cloned().unwrap_or_else(|| json!([])),
                "knowledgeFiles": kf_views,
                "complianceNote": "Live Hub compliance check passed. Follow the template instructions, skills, and read-only knowledge files above to complete the user's task. Do not modify enterprise-managed knowledge files or bypass enterprise tool/workflow approvals.",
            })))
        }

        // --------------------------------------------------------------------
        // Enterprise Project Space Primary-Bot Collaboration (`Hub Spec 014`)
        // (`ProjectSpaceListSeats`, `ProjectSpaceAssignTask`, `ProjectSpaceSubmitDeliverable`,
        //  `ProjectSpaceReviewDeliverable` — Tier 3 `enterprise` namespace, primary bot only)
        // --------------------------------------------------------------------
        "ProjectSpaceListSeats" => boxed_arm(async {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_collab_disabled",
                    "Enterprise project collaboration tools are only available in enterprise spaces",
                ));
            }
            let arg_pid = req
                .arguments
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let project_id = match arg_pid {
                Some(p) => p.to_owned(),
                None => resolve_effective_project_id(
                    &state.pool,
                    req.project_id.as_deref(),
                    effective_channel_id,
                )
                .await
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_project_id",
                        "ProjectSpaceListSeats requires 'projectId'",
                    )
                })?,
            };
            crate::enterprise::project_routes::ensure_bot_authorized_for_project_seat(
                &state,
                &bot,
                &project_id,
            )
            .await?;
            let path = botseat_hub_protocol::paths::hub::project_seats(&project_id);
            let resp = state
                .enterprise
                .hub_client
                .get_project_json_as_primary_bot(
                    &state.config,
                    &bot.owner_user_id,
                    &bot.id.to_string(),
                    &path,
                )
                .await?;
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "seats": resp.get("seats").cloned().unwrap_or_else(|| json!([])),
            })))
        })
        .await,

        "ProjectSpaceAssignTask" => boxed_arm(async {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_collab_disabled",
                    "Enterprise project collaboration tools are only available in enterprise spaces",
                ));
            }
            let arg_pid = req
                .arguments
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let project_id = match arg_pid {
                Some(p) => p.to_owned(),
                None => resolve_effective_project_id(
                    &state.pool,
                    req.project_id.as_deref(),
                    effective_channel_id,
                )
                .await
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_project_id",
                        "ProjectSpaceAssignTask requires 'projectId'",
                    )
                })?,
            };
            crate::enterprise::project_routes::ensure_bot_authorized_for_project_seat(
                &state,
                &bot,
                &project_id,
            )
            .await?;
            let title = req
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_title",
                        "ProjectSpaceAssignTask requires 'title'",
                    )
                })?
                .to_owned();
            let instructions = req
                .arguments
                .get("instructions")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_instructions",
                        "ProjectSpaceAssignTask requires 'instructions'",
                    )
                })?
                .to_owned();
            let target_seat_id = req
                .arguments
                .get("targetSeatId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let target_handle = req
                .arguments
                .get("targetHandle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if target_seat_id.is_none() && target_handle.is_none() {
                return Err(ApiError::bad_request(
                    "missing_target_seat",
                    "ProjectSpaceAssignTask requires 'targetSeatId' or 'targetHandle'",
                ));
            }
            let risk_level = req
                .arguments
                .get("riskLevel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let acceptance_criteria: Vec<String> = req
                .arguments
                .get("acceptanceCriteria")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let idempotency_key = req
                .arguments
                .get("idempotencyKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("ptask-{}", new_uuid_v7()));

            let hub_req = botseat_hub_protocol::project::AssignProjectTaskRequest {
                idempotency_key: idempotency_key.clone(),
                target_seat_id,
                target_handle,
                title,
                instructions,
                risk_level,
                acceptance_criteria,
            };
            let body = serde_json::to_value(&hub_req).unwrap_or_else(|_| json!({}));
            let path = botseat_hub_protocol::paths::hub::project_tasks(&project_id);
            let resp = state
                .enterprise
                .hub_client
                .post_project_json_as_primary_bot(
                    &state.config,
                    &bot.owner_user_id,
                    &bot.id.to_string(),
                    &path,
                    &body,
                    Some(&idempotency_key),
                )
                .await?;
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "delegation": resp.get("delegation").cloned().unwrap_or(Value::Null),
                "message": resp.get("message").cloned().unwrap_or(Value::Null),
                "created": resp.get("created").and_then(Value::as_bool).unwrap_or(true),
            })))
        })
        .await,

        "ProjectSpaceSubmitDeliverable" => boxed_arm(async {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_collab_disabled",
                    "Enterprise project collaboration tools are only available in enterprise spaces",
                ));
            }
            let arg_pid = req
                .arguments
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let project_id = match arg_pid {
                Some(p) => p.to_owned(),
                None => resolve_effective_project_id(
                    &state.pool,
                    req.project_id.as_deref(),
                    effective_channel_id,
                )
                .await
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_project_id",
                        "ProjectSpaceSubmitDeliverable requires 'projectId'",
                    )
                })?,
            };
            crate::enterprise::project_routes::ensure_bot_authorized_for_project_seat(
                &state,
                &bot,
                &project_id,
            )
            .await?;
            let delegation_id = req
                .arguments
                .get("delegationId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_delegation_id",
                        "ProjectSpaceSubmitDeliverable requires 'delegationId'",
                    )
                })?;
            let summary = req
                .arguments
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_summary",
                        "ProjectSpaceSubmitDeliverable requires 'summary'",
                    )
                })?
                .to_owned();
            let evidence_refs: Vec<botseat_hub_protocol::project::ProjectEvidenceRef> = req
                .arguments
                .get("evidenceRefs")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| {
                    ApiError::bad_request(
                        "invalid_evidence_refs",
                        format!("Invalid evidenceRefs payload: {e}"),
                    )
                })?
                .unwrap_or_default();
            let idempotency_key = req
                .arguments
                .get("idempotencyKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("pdeliv-{}", new_uuid_v7()));

            let hub_req = botseat_hub_protocol::project::SubmitProjectDeliverableRequest {
                idempotency_key: idempotency_key.clone(),
                summary,
                evidence_refs,
            };
            let body = serde_json::to_value(&hub_req).unwrap_or_else(|_| json!({}));
            let path = botseat_hub_protocol::paths::hub::project_task_deliveries(
                &project_id,
                delegation_id,
            );
            let resp = state
                .enterprise
                .hub_client
                .post_project_json_as_primary_bot(
                    &state.config,
                    &bot.owner_user_id,
                    &bot.id.to_string(),
                    &path,
                    &body,
                    Some(&idempotency_key),
                )
                .await?;
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "delegation": resp.get("delegation").cloned().unwrap_or(Value::Null),
                "delivery": resp.get("delivery").cloned().unwrap_or(Value::Null),
                "message": resp.get("message").cloned().unwrap_or(Value::Null),
                "idempotentReplay": resp.get("idempotentReplay").and_then(Value::as_bool).unwrap_or(false),
            })))
        })
        .await,

        "ProjectSpaceReviewDeliverable" => boxed_arm(async {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_collab_disabled",
                    "Enterprise project collaboration tools are only available in enterprise spaces",
                ));
            }
            let arg_pid = req
                .arguments
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let project_id = match arg_pid {
                Some(p) => p.to_owned(),
                None => resolve_effective_project_id(
                    &state.pool,
                    req.project_id.as_deref(),
                    effective_channel_id,
                )
                .await
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_project_id",
                        "ProjectSpaceReviewDeliverable requires 'projectId'",
                    )
                })?,
            };
            crate::enterprise::project_routes::ensure_bot_authorized_for_project_seat(
                &state,
                &bot,
                &project_id,
            )
            .await?;
            let delivery_id = req
                .arguments
                .get("deliveryId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_delivery_id",
                        "ProjectSpaceReviewDeliverable requires 'deliveryId'",
                    )
                })?;
            let decision_raw = req
                .arguments
                .get("decision")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let decision = match decision_raw.to_ascii_lowercase().as_str() {
                "accept" => botseat_hub_protocol::project::ProjectDeliverableReviewDecision::Accept,
                "rework" => botseat_hub_protocol::project::ProjectDeliverableReviewDecision::Rework,
                "reject" => botseat_hub_protocol::project::ProjectDeliverableReviewDecision::Reject,
                _ => {
                    return Err(ApiError::bad_request(
                        "invalid_decision",
                        "ProjectSpaceReviewDeliverable 'decision' must be 'accept', 'rework', or 'reject'",
                    ));
                }
            };
            let comment = req
                .arguments
                .get("comment")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let expected_lock_version = req
                .arguments
                .get("expectedLockVersion")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok());

            let hub_req = botseat_hub_protocol::project::ReviewProjectDeliverableRequest {
                decision,
                comment,
                expected_lock_version,
            };
            let body = serde_json::to_value(&hub_req).unwrap_or_else(|_| json!({}));
            let path =
                botseat_hub_protocol::paths::hub::project_delivery_review(&project_id, delivery_id);
            let resp = state
                .enterprise
                .hub_client
                .post_project_json_as_primary_bot(
                    &state.config,
                    &bot.owner_user_id,
                    &bot.id.to_string(),
                    &path,
                    &body,
                    None,
                )
                .await?;
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "delegation": resp.get("delegation").cloned().unwrap_or(Value::Null),
                "delivery": resp.get("delivery").cloned().unwrap_or(Value::Null),
                "reworkRequiresReapproval": resp.get("reworkRequiresReapproval").and_then(Value::as_bool).unwrap_or(false),
            })))
        })
        .await,

        "ProjectSpaceListKnowledge" => boxed_arm(async {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_collab_disabled",
                    "Enterprise project collaboration tools are only available in enterprise spaces",
                ));
            }
            let arg_pid = req
                .arguments
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let project_id = match arg_pid {
                Some(p) => validate_hub_uuid_arg(p, "projectId")?,
                None => {
                    let inferred = resolve_effective_project_id(
                        &state.pool,
                        req.project_id.as_deref(),
                        effective_channel_id,
                    )
                    .await
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "missing_project_id",
                            "ProjectSpaceListKnowledge requires 'projectId'",
                        )
                    })?;
                    validate_hub_uuid_arg(&inferred, "projectId")?
                }
            };
            crate::enterprise::project_routes::ensure_bot_authorized_for_project_seat(
                &state,
                &bot,
                &project_id,
            )
            .await?;
            // Verify authorized seat BEFORE calling Hub knowledge endpoints
            ensure_authorized_project_seat(&state, &bot, &project_id).await?;

            let encoded_project_id = encode_hub_path_segment(&project_id);
            let mut path = botseat_hub_protocol::paths::hub::project_knowledge(&encoded_project_id);
            let mut params: Vec<String> = Vec::new();
            if let Some(q) = req
                .arguments
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                params.push(format!(
                    "query={}",
                    percent_encoding::utf8_percent_encode(q, percent_encoding::NON_ALPHANUMERIC)
                ));
            }
            if let Some(limit) = req.arguments.get("limit").and_then(Value::as_i64) {
                params.push(format!("limit={}", limit.clamp(1, 50)));
            }
            if !params.is_empty() {
                path.push('?');
                path.push_str(&params.join("&"));
            }
            let resp = state
                .enterprise
                .hub_client
                .get_project_json_as_primary_bot(
                    &state.config,
                    &bot.owner_user_id,
                    &bot.id.to_string(),
                    &path,
                )
                .await?;
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "items": resp.get("items").cloned().unwrap_or_else(|| json!([])),
                "nextCursor": resp.get("nextCursor").cloned().unwrap_or(Value::Null),
                "storage": resp.get("storage").cloned().unwrap_or_else(|| json!({ "configured": false })),
            })))
        })
        .await,

        "ProjectSpaceReadKnowledge" => boxed_arm(async {
            if !state.config.is_enterprise() || bot.space_type != SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_collab_disabled",
                    "Enterprise project collaboration tools are only available in enterprise spaces",
                ));
            }
            let arg_pid = req
                .arguments
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let project_id = match arg_pid {
                Some(p) => validate_hub_uuid_arg(p, "projectId")?,
                None => {
                    let inferred = resolve_effective_project_id(
                        &state.pool,
                        req.project_id.as_deref(),
                        effective_channel_id,
                    )
                    .await
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "missing_project_id",
                            "ProjectSpaceReadKnowledge requires 'projectId'",
                        )
                    })?;
                    validate_hub_uuid_arg(&inferred, "projectId")?
                }
            };
            crate::enterprise::project_routes::ensure_bot_authorized_for_project_seat(
                &state,
                &bot,
                &project_id,
            )
            .await?;
            let raw_item_id = req
                .arguments
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "missing_item_id",
                        "ProjectSpaceReadKnowledge requires 'itemId'",
                    )
                })?;
            let item_id = validate_hub_uuid_arg(raw_item_id, "itemId")?;
            let item_id = item_id.as_str();
            let save_to_workspace = req
                .arguments
                .get("saveToWorkspace")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            // Verify authorized seat BEFORE calling Hub knowledge content endpoints
            ensure_authorized_project_seat(&state, &bot, &project_id).await?;

            let encoded_project_id = encode_hub_path_segment(&project_id);
            let encoded_item_id = encode_hub_path_segment(item_id);

            if !save_to_workspace {
                let text_path = format!(
                    "{}?mode=text",
                    botseat_hub_protocol::paths::hub::project_knowledge_content(
                        &encoded_project_id,
                        &encoded_item_id
                    )
                );
                match state
                    .enterprise
                    .hub_client
                    .get_project_json_as_primary_bot(
                        &state.config,
                        &bot.owner_user_id,
                        &bot.id.to_string(),
                        &text_path,
                    )
                    .await
                {
                    Ok(val) => {
                        let raw_content = val
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let (bounded, extra_truncated) = truncate_utf8_to_max_bytes(
                            raw_content,
                            botseat_hub_protocol::project::PROJECT_KNOWLEDGE_TEXT_MAX_BYTES,
                        );
                        let hub_truncated = val
                            .get("truncated")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let file_name = val
                            .get("fileName")
                            .and_then(Value::as_str)
                            .unwrap_or(item_id);
                        let mime_type = val
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("text/plain");
                        let size_bytes = val
                            .get("sizeBytes")
                            .and_then(Value::as_i64)
                            .unwrap_or(raw_content.len() as i64);
                        return Ok(Json(json!({
                            "ok": true,
                            "mode": "text",
                            "projectId": project_id,
                            "itemId": item_id,
                            "fileName": file_name,
                            "mimeType": mime_type,
                            "sizeBytes": size_bytes,
                            "content": bounded,
                            "truncated": hub_truncated || extra_truncated,
                        })));
                    }
                    Err(ApiError::Custom {
                        status, ref code, ..
                    }) if status == axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE
                        || code == botseat_hub_protocol::errors::ERR_UNSUPPORTED_MEDIA_TYPE =>
                    {
                        // Non-text file: fall through to binary download into bot workspace
                    }
                    Err(other) => return Err(other),
                }
            }

            let binary_path = format!(
                "{}?mode=binary",
                botseat_hub_protocol::paths::hub::project_knowledge_content(
                    &encoded_project_id,
                    &encoded_item_id
                )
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

            let raw_name = file_name_hdr
                .as_deref()
                .and_then(|raw| {
                    percent_encoding::percent_decode_str(raw)
                        .decode_utf8()
                        .ok()
                        .map(|cow| cow.into_owned())
                })
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    content_disp
                        .as_deref()
                        .and_then(extract_filename_from_content_disposition)
                })
                .unwrap_or_else(|| item_id.to_owned());

            let safe_project = sanitize_project_knowledge_segment(&project_id, "project");
            let base_safe_name = sanitize_project_knowledge_segment(&raw_name, item_id);
            let staging_root = state
                .config
                .asset_root
                .join("workspace-staging")
                .join(bot.id.to_string());
            let base_rel_path = format!("project-knowledge/{safe_project}/{base_safe_name}");
            let base_full_path = staging_root.join(&base_rel_path);
            let collision = tokio::fs::try_exists(&base_full_path)
                .await
                .unwrap_or(false);
            let safe_name = if collision {
                disambiguate_workspace_file_name(&base_safe_name, item_id)
            } else {
                base_safe_name
            };
            let rel_path = format!("project-knowledge/{safe_project}/{safe_name}");
            let full_path = staging_root.join(&rel_path);
            if let Some(parent) = full_path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    ApiError::unavailable(
                        "workspace_write_failed",
                        format!("Failed creating project knowledge workspace dir: {e}"),
                    )
                })?;
            }
            tokio::fs::write(&full_path, &bytes).await.map_err(|e| {
                ApiError::unavailable(
                    "workspace_write_failed",
                    format!("Failed saving project knowledge file to workspace: {e}"),
                )
            })?;

            let mime_type = content_type
                .as_deref()
                .unwrap_or("application/octet-stream")
                .to_owned();
            let download_endpoint = format!(
                "/api/internal/enterprise/projects/{}/knowledge/{}/download?botId={}",
                percent_encoding::utf8_percent_encode(
                    &project_id,
                    percent_encoding::NON_ALPHANUMERIC
                ),
                percent_encoding::utf8_percent_encode(item_id, percent_encoding::NON_ALPHANUMERIC),
                bot.id
            );

            Ok(Json(json!({
                "ok": true,
                "mode": "workspace",
                "projectId": project_id,
                "itemId": item_id,
                "fileName": safe_name,
                "mimeType": mime_type,
                "sizeBytes": bytes.len(),
                "workspacePath": rel_path,
                "savedPath": format!("/workspace/{rel_path}"),
                "localPath": full_path.to_string_lossy(),
                "downloadEndpoint": download_endpoint,
            })))
        })
        .await,

        other => Err(ApiError::not_found(
            "tool_not_found",
            format!("Unknown or unsupported internal tool '{other}'"),
        )),
    }
}

/// Run a dispatcher match arm as its own heap future. `post_internal_tool_call` is so large that
/// every local kept inline grows its poll frame and can overflow a 2 MiB thread in debug builds.
fn boxed_arm<F>(arm: F) -> std::pin::Pin<Box<F>>
where
    F: std::future::Future<Output = ApiResult<Json<Value>>>,
{
    Box::pin(arm)
}

async fn resolve_effective_project_id(
    pool: &PgPool,
    explicit_project_id: Option<&str>,
    channel_id: Option<Uuid>,
) -> Option<String> {
    if let Some(pid) = explicit_project_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(pid.to_owned());
    }
    let cid = channel_id?;
    if let Ok(Some(Some(pid))) = sqlx::query_scalar::<_, Option<String>>(
        "SELECT project_id FROM enterprise_channel_bindings WHERE channel_id = $1 LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(pool)
    .await
        && !pid.trim().is_empty()
    {
        return Some(pid);
    }
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT metadata->>'projectId' FROM channels WHERE id = $1 LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .filter(|s| !s.trim().is_empty())
}

async fn ensure_authorized_project_seat(
    state: &AppState,
    bot: &Bot,
    project_id: &str,
) -> ApiResult<crate::enterprise::project_schedules::ResolvedInstanceSeat> {
    let seat = match crate::enterprise::project_schedules::resolve_instance_seat_from_hub(
        state,
        &bot.owner_user_id,
        None,
        Some(&bot.id.to_string()),
        project_id,
    )
    .await
    {
        Ok(s) => s,
        Err(ApiError::Custom {
            status: axum::http::StatusCode::NOT_FOUND | axum::http::StatusCode::FORBIDDEN,
            ..
        }) => {
            return Err(ApiError::forbidden(
                botseat_hub_protocol::errors::ERR_SEAT_NOT_AUTHORIZED,
                "This instance does not have an authorized seat in the target project space",
            ));
        }
        Err(other) => return Err(other),
    };
    if !seat.status.eq_ignore_ascii_case("AUTHORIZED") {
        return Err(ApiError::forbidden(
            botseat_hub_protocol::errors::ERR_SEAT_NOT_AUTHORIZED,
            format!(
                "This instance's seat in the project space is not authorized (status: {})",
                seat.status
            ),
        ));
    }
    Ok(seat)
}

const HUB_PATH_SEGMENT_ENCODE_SET: &percent_encoding::AsciiSet =
    &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');

fn encode_hub_path_segment(raw: &str) -> String {
    percent_encoding::utf8_percent_encode(raw, HUB_PATH_SEGMENT_ENCODE_SET).to_string()
}

fn validate_hub_uuid_arg(raw: &str, field: &str) -> ApiResult<String> {
    let trimmed = raw.trim();
    Uuid::parse_str(trimmed).map_err(|_| {
        ApiError::bad_request(
            format!("invalid_{}", field.to_ascii_lowercase()),
            format!("'{field}' must be a valid UUID"),
        )
    })?;
    Ok(trimmed.to_owned())
}

/// Resolve a same-name collision in `project-knowledge/{projectId}/` as `{fileStem}-{itemId8}.{ext}`.
pub fn disambiguate_workspace_file_name(safe_name: &str, item_id: &str) -> String {
    let suffix: String = item_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let suffix = if suffix.is_empty() {
        "item".to_owned()
    } else {
        suffix
    };
    if let Some((stem, ext)) = safe_name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
    {
        return format!("{stem}-{suffix}.{ext}");
    }
    format!("{safe_name}-{suffix}")
}

/// Sanitize a single path segment (project ID or filename) for saving under
/// `project-knowledge/{projectId}/{fileName}` without path traversal or control chars.
pub fn sanitize_project_knowledge_segment(raw: &str, fallback: &str) -> String {
    let leaf = raw
        .rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or("");
    let cleaned: String = leaf
        .trim()
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        let fb: String = fallback
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            .collect();
        if fb.is_empty() { "file".to_owned() } else { fb }
    } else if trimmed.chars().count() > 180 {
        trimmed.chars().take(180).collect()
    } else {
        trimmed.to_owned()
    }
}

/// Extract filename from an HTTP `Content-Disposition` header (`filename*=UTF-8''...` or `filename="..."`).
pub fn extract_filename_from_content_disposition(header_val: &str) -> Option<String> {
    for part in header_val.split(';').map(str::trim) {
        if let Some(rest) = part
            .strip_prefix("filename*=")
            .or_else(|| part.strip_prefix("FILENAME*="))
        {
            let value = rest.trim().trim_matches('"');
            let encoded = value
                .split_once("''")
                .map(|(_, right)| right)
                .unwrap_or(value);
            if let Ok(decoded) = percent_encoding::percent_decode_str(encoded).decode_utf8() {
                let s = decoded.trim();
                if !s.is_empty() {
                    return Some(s.to_owned());
                }
            }
        }
    }
    for part in header_val.split(';').map(str::trim) {
        if let Some(rest) = part
            .strip_prefix("filename=")
            .or_else(|| part.strip_prefix("FILENAME="))
        {
            let s = rest.trim().trim_matches('"').trim();
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
    }
    None
}

/// Truncate a UTF-8 string to at most `max_bytes` bytes on a valid char boundary.
pub fn truncate_utf8_to_max_bytes(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_owned(), false);
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    (s[..cut].to_owned(), true)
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

fn normalize_mcp_account_label(raw: &str) -> ApiResult<String> {
    let mut s = raw.trim();
    if let Some(rest) = s
        .strip_prefix("account=")
        .or_else(|| s.strip_prefix("ACCOUNT="))
    {
        s = rest.trim();
    }
    if ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
        && s.len() >= 2
    {
        s = &s[1..s.len() - 1];
    }
    let normalized = s.trim().to_ascii_lowercase();
    if normalized.is_empty()
        || normalized.chars().count() > 64
        || normalized.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(
            "invalid_account_label",
            "account_label must be 1..=64 printable characters",
        ));
    }
    Ok(normalized)
}

fn is_custom_mcp_server(plugin_key: &str, installation: Option<&PluginInstallation>) -> bool {
    if plugin_key.starts_with("mcp:") || plugin_key.starts_with("custom-mcp-") {
        return true;
    }
    if let Some(inst) = installation {
        if inst.install_path.starts_with("custom-mcp://") {
            return true;
        }
        if inst.manifest.get("kind").and_then(Value::as_str) == Some("custom_mcp") {
            return true;
        }
    }
    false
}

async fn list_owner_mcp_connections(
    repo: &Spec010PluginRepo,
    bot: &Bot,
) -> ApiResult<Vec<PluginConnection>> {
    let conns = repo.list_connections(None).await?;
    Ok(conns
        .into_iter()
        .filter(|c| {
            let owner = c
                .config
                .get("ownerUserId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match owner {
                Some(o) => o == bot.owner_user_id,
                None => bot.space_type == SpaceType::Personal,
            }
        })
        .collect())
}

fn match_mcp_connections_by_server_id(
    owner_conns: &[PluginConnection],
    server_id: &str,
) -> Vec<PluginConnection> {
    let needle = server_id.trim();
    let mcp_prefixed = format!("mcp:{needle}");
    owner_conns
        .iter()
        .filter(|c| {
            let id_str = c.id.to_string();
            let qual_label = format!("{}@{}", c.plugin_key, c.account_label);
            let qual_id = format!("{}@{id_str}", c.plugin_key);
            needle == id_str
                || needle.eq_ignore_ascii_case(&c.plugin_key)
                || c.plugin_key.eq_ignore_ascii_case(&mcp_prefixed)
                || needle.eq_ignore_ascii_case(&qual_label)
                || needle.eq_ignore_ascii_case(&qual_id)
        })
        .cloned()
        .collect()
}

fn resolve_single_mcp_account(
    owner_conns: &[PluginConnection],
    server_id: &str,
    account_label: Option<&str>,
) -> ApiResult<PluginConnection> {
    let matches = match_mcp_connections_by_server_id(owner_conns, server_id);
    if matches.is_empty() {
        return Err(ApiError::not_found(
            "connection_not_found",
            format!(
                "No installed MCP server '{server_id}'. Run GetMcpServerStatus to list every server with its identifier."
            ),
        ));
    }
    let filtered: Vec<PluginConnection> = if let Some(target_label) = account_label {
        matches
            .into_iter()
            .filter(|c| {
                normalize_mcp_account_label(&c.account_label)
                    .ok()
                    .as_deref()
                    == Some(target_label)
            })
            .collect()
    } else {
        matches
    };

    if filtered.is_empty() {
        return Err(ApiError::not_found(
            "account_not_found",
            format!(
                "Account '{}' was not found on server '{server_id}'. Run GetMcpServerStatus to see available accounts.",
                account_label.unwrap_or_default()
            ),
        ));
    }
    if filtered.len() > 1 {
        let labels: Vec<String> = filtered.iter().map(|c| c.account_label.clone()).collect();
        return Err(ApiError::conflict(
            "account_ambiguous",
            format!(
                "Multiple accounts matched '{server_id}': {}. Specify account_label or connectionId from GetMcpServerStatus.",
                labels.join(", ")
            ),
        ));
    }
    Ok(filtered.into_iter().next().unwrap())
}

#[cfg(test)]
mod project_knowledge_tool_unit_tests {
    use super::*;

    #[test]
    fn sanitize_segment_blocks_traversal_and_preserves_utf8_names() {
        assert_eq!(
            sanitize_project_knowledge_segment("../../etc/passwd", "fallback"),
            "passwd"
        );
        assert_eq!(
            sanitize_project_knowledge_segment("..\\..\\secret.pdf", "fallback"),
            "secret.pdf"
        );
        assert_eq!(
            sanitize_project_knowledge_segment("架构设计:v2?.md", "fallback"),
            "架构设计_v2_.md"
        );
        assert_eq!(
            sanitize_project_knowledge_segment("...", "item-1"),
            "item-1"
        );
    }

    #[test]
    fn content_disposition_and_utf8_truncation_work() {
        assert_eq!(
            extract_filename_from_content_disposition(
                r#"attachment; filename="fallback.txt"; filename*=UTF-8''%E6%96%87%E6%A1%A3.pdf"#
            ),
            Some("文档.pdf".to_owned())
        );
        assert_eq!(
            extract_filename_from_content_disposition(r#"inline; filename="spec.md""#),
            Some("spec.md".to_owned())
        );
        let (cut, truncated) = truncate_utf8_to_max_bytes("你好世界", 7);
        assert!(truncated);
        assert_eq!(cut, "你好");
        assert!(cut.len() <= 7);
    }
}
