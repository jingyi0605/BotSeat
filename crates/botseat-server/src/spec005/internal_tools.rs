//! Unified internal Agent tool dispatcher (`POST /api/internal/tools/call`) covering Spec 005 tools
//! with strict server-side permission boundaries, curation guardrails, place reference resolution
//! (with 3-second short retry), coordinated group tool stratification, and subagent isolation.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use botseat_core::SpacePolicyGuard;
use botseat_core::bot::{
    IdentityWriteDecision, IdentityWriteInput, evaluate_identity_write, parse_and_validate_recipe,
};
use botseat_core::chat::{
    SilentReplyResult, UserFormSpec, presentation_fallback_text, resolve_and_validate_presentation,
    sanitize_silent_reply_text, validate_user_form_remap, validate_user_form_spec,
};
use botseat_core::enums::{
    BotTodoStatus, ChannelKind, GroupMode, GroupTaskStatus, MemoryScope, MemoryTier,
    MemoryVisibility, SpaceType,
};
use botseat_core::group::{
    DelegationAssignmentInput, GroupGoalReviewDecision, GroupGoalStatus, GroupTaskAction,
    is_coordinator_only_tool, requires_group_task_claim,
};
use botseat_core::memory::{
    CurationActionDecision, MemoryCurationGuardState, check_memory_scope_access,
    validate_retire_reason,
};
use botseat_core::subagent::{
    build_parent_tool_reminder, normalize_subagent_type, parent_only_tools_for,
};
use botseat_db::{
    AddMemoryInput, RuntimeRepo, Spec005BotRepo, Spec005ChatRepo, Spec005GroupRepo,
    Spec005MemoryRepo, Spec005RoutineRepo, Spec005SkillRepo, UpdateBotParams, UpdateRoutineInput,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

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
    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let bot = bot_repo
        .get_bot(req.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    // P1-1: When `runId` is supplied, resolve authoritative run & subagent context from PG17
    // and reject any request that tampers with botId, origin, channelId, isSubagent, or subagentType.
    let (effective_origin, effective_channel_id, effective_is_subagent, effective_subagent_type) =
        if let Some(rid) = req.run_id {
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
                && normalize_subagent_type(Some(auth_st))
                    != normalize_subagent_type(Some(claimed_st))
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
            )
        } else {
            (
                req.run_origin.clone(),
                req.channel_id,
                req.is_subagent,
                req.subagent_type.clone(),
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
            match action {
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
                _ => {
                    let fact_text = req
                        .arguments
                        .get("fact")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let tier: MemoryTier = req
                        .arguments
                        .get("tier")
                        .and_then(Value::as_str)
                        .unwrap_or("profile")
                        .parse()?;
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
            if retract {
                let snap = state
                    .spec005
                    .reply_preview
                    .retract(cid, Some(&format!("text:{assistant_id}")));
                return Ok(Json(json!({ "ok": true, "preview": snap })));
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
                            let _ = state.spec005.reply_preview.retract(cid, client_id);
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
                            let _ = state.spec005.reply_preview.retract(cid, client_id);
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

        other => Err(ApiError::not_found(
            "tool_not_found",
            format!("Unknown or unsupported internal tool '{other}'"),
        )),
    }
}
