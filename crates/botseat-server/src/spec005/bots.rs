//! HTTP handlers for `FP-026` (Bots & Templates), `FP-027` (Identity, Memory, Snapshots, Curation),
//! and `FP-029` (Shared, Bot-Private, and Plugin Read-Only Skills).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::SpacePolicyGuard;
use botseat_core::bot::{
    IdentityWriteDecision, IdentityWriteInput, MAX_AVATAR_BYTES, default_robot_look,
    evaluate_identity_write, parse_and_validate_recipe, resolve_owner_bot_look,
    sanitize_recipe_for_enterprise, sniff_avatar_image,
};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, JobQueueName, MemoryScope, MemoryTier, MemoryVisibility,
    SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, EnqueueJob};
use botseat_db::{
    AddMemoryInput, BotRepo, JobQueueRepo, Spec005BotRepo, Spec005ChatRepo, Spec005MemoryRepo,
    Spec005SkillRepo, UpdateBotParams,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Creator context for a bot created by another bot (`CreateAgent`): the private briefing has
/// already been posted to the agent DM `agent_channel_id`, and the new bot must acknowledge it
/// there before greeting its owner.
pub(crate) struct BotIntroductionSource {
    pub creator_bot_id: Uuid,
    pub creator_name: String,
    pub agent_channel_id: Uuid,
    pub briefing: String,
}

/// Enqueue the proactive introduction of a freshly created bot so it opens its home DM itself
/// instead of waiting for the owner's first message. Without `source` the bot greets directly;
/// with `source` it first replies to its creator, then greets (see worker `introduction`).
pub(crate) async fn enqueue_bot_introduction(
    state: &AppState,
    bot_id: Uuid,
    dm_channel_id: Uuid,
    source: Option<BotIntroductionSource>,
) -> ApiResult<()> {
    let job = match source {
        None => {
            let mut job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "bot_greeting",
                    "botId": bot_id,
                    "channelId": dm_channel_id,
                }),
            );
            job.dedupe_key = Some(format!("bot-greeting:{bot_id}"));
            job
        }
        Some(src) => {
            let mut job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "bot_a2a_reply",
                    "botId": bot_id,
                    "channelId": src.agent_channel_id,
                    "replyToBotId": src.creator_bot_id,
                    "creatorName": src.creator_name,
                    "briefing": src.briefing,
                    "greetChannelId": dm_channel_id,
                }),
            );
            job.dedupe_key = Some(format!("bot-intro-reply:{bot_id}"));
            job
        }
    };
    let _ = JobQueueRepo::new(state.pool.clone())
        .enqueue_deduped(&job)
        .await?;
    state.wakeup.notify();
    Ok(())
}

/// Enforce single-owner exclusivity, ownership epoch, and active enterprise lifecycle
/// with sanitized `bot.ownership.denied` security audit logging.
pub async fn load_owned_bot(state: &AppState, auth: &AuthContext, bot_id: Uuid) -> ApiResult<Bot> {
    let repo = Spec005BotRepo::new(state.pool.clone());
    let bot = repo
        .get_bot(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    crate::enterprise::enforce_bot_ownership_with_audit(&state.pool, auth, &bot, "bot_access")
        .await?;
    Ok(bot)
}

// ----------------------------------------------------------------------------
// Bot Lifecycle (`FP-026`)
// ----------------------------------------------------------------------------

pub async fn list_bots(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = BotRepo::new(state.pool.clone());
    let bots = repo.list_active_bots_by_owner(&auth.user_id).await?;
    let active_count = bots.len();
    Ok(Json(json!({ "bots": bots, "activeCount": active_count })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBotRequest {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub voice: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub environment_mode: Option<String>,
    pub default_working_directory: Option<String>,
    pub model: Option<Value>,
    pub inference_config: Option<Value>,
    pub template_recipe: Option<Value>,
}

pub async fn create_bot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateBotRequest>,
) -> ApiResult<Response> {
    if req.name.trim().is_empty() || req.name.trim().chars().count() > 120 {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Bot name must be 1..=120 characters",
        ));
    }

    // Enterprise space strictly forbids custom model configuration (`403 enterprise_model_managed_by_hub`)
    if req.model.is_some() || req.inference_config.is_some() {
        SpacePolicyGuard::check_model_config_write(&auth.space_context())?;
    }

    let cleaned_recipe = if let Some(ref raw_recipe) = req.template_recipe {
        let parsed = parse_and_validate_recipe(raw_recipe, auth.space_type)?;
        Some(serde_json::to_value(parsed).unwrap_or_else(|_| json!({})))
    } else {
        None
    };

    let inference_config = req
        .inference_config
        .or_else(|| req.model.map(|m| json!({ "model": m })));

    let trimmed_name = req.name.trim();
    let (resolved_icon, resolved_color) = resolve_owner_bot_look(trimmed_name, req.icon, req.color);

    let now = Utc::now();
    let bot = Bot {
        id: new_uuid_v7(),
        owner_user_id: auth.user_id.clone(),
        name: trimmed_name.to_owned(),
        title: req.title,
        description: req.description,
        instructions: req.instructions.unwrap_or_default(),
        voice: req.voice,
        icon: Some(resolved_icon),
        color: Some(resolved_color),
        named_by: Some("owner".to_owned()),
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: auth.space_type,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: req.environment_mode.unwrap_or_else(|| "box".to_owned()),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: req.default_working_directory,
        inference_config,
        drafting_policy: json!({}),
        template_recipe: cleaned_recipe,
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };

    let (created, dm_channel_id, hub_registered) =
        crate::enterprise::create_and_register_enterprise_bot(&state, &bot).await?;

    enqueue_bot_introduction(&state, created.id, dm_channel_id, None).await?;

    let mut bot_json = serde_json::to_value(&created).unwrap_or_else(|_| json!({}));
    botseat_core::model_governance::WorkspaceModelGuard::sanitize_bot_view_for_space(
        &mut bot_json,
        state.config.is_enterprise(),
    );

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "bot": bot_json,
            "dmChannelId": dm_channel_id,
            "hubRegistered": hub_registered,
        })),
    )
        .into_response())
}

pub async fn get_bot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005BotRepo::new(state.pool.clone());
    let dm_channel_id = repo.find_primary_dm_channel(bot_id).await?;
    let todos = repo.list_bot_todos(bot_id).await?;
    Ok(Json(json!({
        "bot": bot,
        "dmChannelId": dm_channel_id,
        "todos": todos,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchBotRequest {
    pub name: Option<String>,
    pub title: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub instructions: Option<String>,
    pub voice: Option<Option<String>>,
    pub icon: Option<Option<String>>,
    pub color: Option<Option<String>>,
    pub environment_mode: Option<String>,
    pub default_working_directory: Option<Option<String>>,
    pub model: Option<Value>,
    pub inference_config: Option<Value>,
    pub notify_level: Option<String>,
    pub preferences: Option<Value>,
}

pub async fn patch_bot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<PatchBotRequest>,
) -> ApiResult<Json<Value>> {
    let existing = load_owned_bot(&state, &auth, bot_id).await?;

    // Enterprise space strictly rejects model overrides with `403 enterprise_model_managed_by_hub`
    if req.model.is_some() || req.inference_config.is_some() {
        SpacePolicyGuard::check_model_config_write(&auth.space_context())?;
    }

    // If owner edits instructions directly, route through `setIdentity` so revision history stays complete
    if let Some(ref new_instructions) = req.instructions {
        let decision = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: true,
            run_origin: None,
            channel_kind: None,
            is_subagent: false,
            current_identity: &existing.instructions,
            identity: Some(new_instructions),
            identity_append: None,
        });
        match decision {
            IdentityWriteDecision::Allowed {
                new_content,
                changed,
            } => {
                if changed {
                    let bot_repo = Spec005BotRepo::new(state.pool.clone());
                    let dm_id = bot_repo.find_primary_dm_channel(bot_id).await?;
                    let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
                    let _ = mem_repo
                        .set_identity(
                            bot_id,
                            &new_content,
                            "owner",
                            None,
                            None,
                            Some(&auth.user_id),
                            dm_id,
                        )
                        .await?;
                }
            }
            IdentityWriteDecision::Refused(reason) => {
                return Err(ApiError::bad_request("invalid_identity", reason));
            }
        }
    }

    let inference_config = if let Some(ic) = req.inference_config {
        Some(Some(ic))
    } else if let Some(m) = req.model {
        let mut base = existing
            .inference_config
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        base.insert("model".to_owned(), m);
        Some(Some(Value::Object(base)))
    } else {
        None
    };

    // Preserve existing visual identity if a legacy bot without a stored `icon` is renamed
    // without explicitly specifying a new icon.
    let (effective_icon, effective_color) = if req.icon.is_none()
        && existing
            .icon
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        let (locked_icon, locked_color) = default_robot_look(&existing.name);
        let eff_color = if req.color.is_some() {
            req.color
        } else if existing
            .color
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            Some(Some(locked_color))
        } else {
            None
        };
        (Some(Some(locked_icon)), eff_color)
    } else {
        (req.icon, req.color)
    };

    let repo = Spec005BotRepo::new(state.pool.clone());
    let updated = repo
        .update_bot(
            bot_id,
            &UpdateBotParams {
                name: req.name,
                title: req.title,
                description: req.description,
                instructions: None, // already persisted via set_identity if provided
                voice: req.voice,
                icon: effective_icon,
                color: effective_color,
                environment_mode: req.environment_mode,
                default_working_directory: req.default_working_directory,
                inference_config,
                notify_level: req.notify_level,
                preferences: req.preferences,
            },
        )
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    state.wakeup.notify();
    Ok(Json(json!({ "bot": updated })))
}

pub async fn archive_bot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    if bot.is_primary {
        return Err(ApiError::forbidden(
            "primary_bot_cannot_be_deleted",
            "The primary bot cannot be archived or deleted",
        ));
    }
    let repo = Spec005BotRepo::new(state.pool.clone());
    let archived = repo
        .archive_bot(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    state.wakeup.notify();
    Ok(Json(json!({ "bot": archived })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteBotConfirm {
    pub confirm: Option<bool>,
}

pub async fn delete_bot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Query(query): Query<DeleteBotConfirm>,
    body: Option<Json<DeleteBotConfirm>>,
) -> ApiResult<Json<Value>> {
    let confirmed = query.confirm.unwrap_or(false)
        || body.as_ref().and_then(|Json(b)| b.confirm).unwrap_or(false);
    if !confirmed {
        return Err(ApiError::bad_request(
            "delete_confirmation_required",
            "Deleting a bot requires explicit second confirmation (confirm=true)",
        ));
    }

    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    if bot.is_primary {
        return Err(ApiError::forbidden(
            "primary_bot_cannot_be_deleted",
            "The primary bot cannot be deleted",
        ));
    }
    let repo = Spec005BotRepo::new(state.pool.clone());
    let Some(outcome) = repo.delete_bot(bot_id).await? else {
        return Err(ApiError::not_found("bot_not_found", "Bot not found"));
    };
    state.wakeup.notify();
    Ok(Json(json!({
        "ok": true,
        "botId": outcome.bot_id,
        "archivedLibraryFiles": outcome.archived_library_files,
        "archivePurgeAt": outcome.archive_purge_at,
    })))
}

pub async fn clear_bot_history(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _bot = load_owned_bot(&state, &auth, bot_id).await?;
    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let Some(channel_id) = bot_repo.find_primary_dm_channel(bot_id).await? else {
        return Ok(Json(json!({
            "ok": true,
            "botId": bot_id,
            "channelId": Value::Null,
            "deletedMessages": 0,
            "cancelledRuns": 0,
            "resetContextSessions": 0,
        })));
    };

    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let Some(outcome) = chat_repo
        .clear_channel_history(channel_id, Some(bot_id))
        .await?
    else {
        return Ok(Json(json!({
            "ok": true,
            "botId": bot_id,
            "channelId": Value::Null,
            "deletedMessages": 0,
            "cancelledRuns": 0,
            "resetContextSessions": 0,
        })));
    };

    // Immediately retract any active streaming preview in this channel.
    let _ = state
        .spec005
        .reply_preview
        .retract(channel_id, bot_id, None, Some("channel_cleared"));

    // Best-effort remote cancellation for active runs and nested subagents so an offline
    // sandbox never blocks clearing conversation history.
    let cancelled_run_ids: Vec<Uuid> = outcome.cancelled_runs.iter().map(|r| r.run_id).collect();
    for cancelled in &outcome.cancelled_runs {
        if !cancelled.was_running {
            continue;
        }
        if let Some(url) = crate::stop::resolve_computer_base_url(
            &state,
            cancelled.target_computer_id,
            cancelled.bot_id,
        )
        .await
        {
            let cancel_outcome = state.computer.cancel_turn(&url, cancelled.run_id).await;
            let _ = state
                .computer
                .stop_background_shells(&url, cancelled.bot_id, &[cancelled.run_id])
                .await;
            if !matches!(
                cancel_outcome,
                crate::computer_client::TurnCancelOutcome::TransportError(_)
            ) {
                let _ = crate::stop::clear_run_cancel_pending(&state.pool, cancelled.run_id).await;
            }
        } else {
            let _ = crate::stop::clear_run_cancel_pending(&state.pool, cancelled.run_id).await;
        }
    }
    if !cancelled_run_ids.is_empty() {
        let _ = crate::stop::stop_subagents_recursive(&state, &cancelled_run_ids).await;
    }

    state.wakeup.notify();

    Ok(Json(json!({
        "ok": true,
        "botId": bot_id,
        "channelId": outcome.channel_id,
        "deletedMessages": outcome.deleted_messages,
        "cancelledRuns": outcome.cancelled_runs.len(),
        "resetContextSessions": outcome.reset_context_sessions,
    })))
}

pub async fn retry_bot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005BotRepo::new(state.pool.clone());
    let (bot, job_id) = repo
        .retry_bot_provisioning(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    state.wakeup.notify();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "jobId": job_id,
            "bot": bot,
        })),
    )
        .into_response())
}

pub async fn get_bot_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let sha = bot
        .preferences
        .get("avatarAssetSha256")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::not_found("avatar_not_found", "Bot avatar not found"))?;
    let path = state.assets.blob_path(sha);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("avatar_not_found", "Bot avatar blob missing"))?;
    let mime = bot
        .preferences
        .get("avatarMimeType")
        .and_then(Value::as_str)
        .unwrap_or("image/png");

    let mut resp = (StatusCode::OK, bytes).into_response();
    let headers = resp.headers_mut();
    if let Ok(ct) = HeaderValue::from_str(mime) {
        headers.insert(header::CONTENT_TYPE, ct);
    }
    // Mandatory safe avatar headers (`Spec 005` §1.5)
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(resp)
}

pub async fn put_bot_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    if body.is_empty() || body.len() > MAX_AVATAR_BYTES {
        return Err(ApiError::bad_request(
            "invalid_avatar",
            "Avatar must be between 1 byte and 5 MiB",
        ));
    }
    let (mime_type, ext) = sniff_avatar_image(&body)
        .map(|f| (f.mime_type(), f.extension()))
        .unwrap_or(("image/png", "png"));
    let filename = format!("bot-avatar.{ext}");
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(body)]);
    let stored = state
        .assets
        .store_stream(&state.pool, stream, mime_type, Some(&filename))
        .await?;

    let mut prefs = bot.preferences.as_object().cloned().unwrap_or_default();
    prefs.insert("avatarAssetSha256".to_owned(), json!(stored.sha256));
    prefs.insert("avatarMimeType".to_owned(), json!(mime_type));

    let repo = Spec005BotRepo::new(state.pool.clone());
    let updated = repo
        .update_bot(
            bot_id,
            &UpdateBotParams {
                preferences: Some(Value::Object(prefs)),
                ..Default::default()
            },
        )
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "ok": true,
        "sha256": stored.sha256,
        "mimeType": mime_type,
        "bot": updated,
    })))
}

pub async fn delete_bot_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let mut prefs = bot.preferences.as_object().cloned().unwrap_or_default();
    prefs.remove("avatarAssetSha256");
    prefs.remove("avatarMimeType");

    let repo = Spec005BotRepo::new(state.pool.clone());
    let updated = repo
        .update_bot(
            bot_id,
            &UpdateBotParams {
                preferences: Some(Value::Object(prefs)),
                ..Default::default()
            },
        )
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "ok": true,
        "cleared": true,
        "bot": updated,
    })))
}

pub async fn get_bot_transcript(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005BotRepo::new(state.pool.clone());
    let items = repo.get_bot_transcript(bot_id, 100).await?;
    Ok(Json(json!({ "botId": bot_id, "items": items })))
}

// ----------------------------------------------------------------------------
// Bot Template Sharing & Installation Cards (`FP-026`)
// ----------------------------------------------------------------------------

pub async fn get_message_bot_template_recipe(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = chat_repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = chat_repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let raw_recipe = msg
        .metadata
        .get("botTemplateRecipe")
        .or_else(|| msg.metadata.get("recipe"))
        .ok_or_else(|| {
            ApiError::not_found(
                "bot_template_not_found",
                "Message does not contain a bot template recipe",
            )
        })?;
    let sanitized = if auth.space_type == SpaceType::Enterprise {
        sanitize_recipe_for_enterprise(raw_recipe)
    } else {
        raw_recipe.clone()
    };
    let validated = parse_and_validate_recipe(&sanitized, auth.space_type)?;
    Ok(Json(json!({ "recipe": validated })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallBotTemplateRequest {
    pub name_override: Option<String>,
    pub recipe: Option<Value>,
}

pub async fn install_bot_template_from_message(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(message_id): Path<Uuid>,
    body: Option<Json<InstallBotTemplateRequest>>,
) -> ApiResult<Response> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let msg = chat_repo
        .get_message(message_id)
        .await?
        .ok_or_else(|| ApiError::not_found("message_not_found", "Message not found"))?;
    let _ = chat_repo
        .verify_channel_access(msg.channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;

    let req = body.map(|b| b.0);
    let raw_recipe = req
        .as_ref()
        .and_then(|r| r.recipe.as_ref())
        .or_else(|| msg.metadata.get("botTemplateRecipe"))
        .or_else(|| msg.metadata.get("recipe"))
        .ok_or_else(|| {
            ApiError::not_found(
                "bot_template_not_found",
                "No bot template recipe found on message",
            )
        })?;

    let recipe = parse_and_validate_recipe(raw_recipe, auth.space_type)?;
    let bot_name = req
        .as_ref()
        .and_then(|r| r.name_override.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&recipe.profile.name)
        .to_owned();

    let now = Utc::now();
    let bot_id = new_uuid_v7();
    let recipe_val = serde_json::to_value(&recipe).unwrap_or_else(|_| json!({}));
    let bot = Bot {
        id: bot_id,
        owner_user_id: auth.user_id.clone(),
        name: bot_name,
        title: None,
        description: Some(recipe.profile.description.clone()),
        instructions: recipe.profile.description.clone(),
        voice: None,
        icon: recipe.profile.avatar_shape.clone(),
        color: recipe.profile.avatar_color.clone(),
        named_by: Some("template".to_owned()),
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: auth.space_type,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "box".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: Some(recipe_val),
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };

    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let (created, dm_channel_id) = bot_repo.create_bot_with_dm(&bot).await?;

    // Seed template memory facts (`profile`/`log` only, already filtered)
    let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
    for mem in &recipe.memory {
        let tier = match mem.kind.as_deref() {
            Some("log") => MemoryTier::Log,
            _ => MemoryTier::Profile,
        };
        let _ = mem_repo
            .add_memory_fact(&AddMemoryInput {
                bot_id: Some(created.id),
                owner_user_id: auth.user_id.clone(),
                scope: MemoryScope::Agent,
                tier,
                visibility_class: MemoryVisibility::BusinessApproved,
                fact: mem.content.clone(),
                logical_id: None,
                importance: 0.6,
                origin: "template".to_owned(),
                source: "template".to_owned(),
                run_id: None,
                actor_user_id: Some(auth.user_id.clone()),
                ownership_epoch: created.ownership_epoch,
            })
            .await?;
    }

    // Seed template skills into bot private skills
    let skill_repo = Spec005SkillRepo::new(state.pool.clone());
    for skill in &recipe.skills {
        let _ = skill_repo
            .create_skill(
                Some(created.id),
                &skill.name,
                &skill.name,
                skill.description.as_deref(),
                &json!({ "source": "bot_template" }),
                &skill.content,
                None,
            )
            .await;
    }

    enqueue_bot_introduction(&state, created.id, dm_channel_id, None).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "bot": created,
            "dmChannelId": dm_channel_id,
            "installedRecipe": recipe,
        })),
    )
        .into_response())
}

// ----------------------------------------------------------------------------
// Bot Identity Revisions (`FP-027`)
// ----------------------------------------------------------------------------

pub async fn list_identity_revisions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let revisions = repo.list_identity_revisions(bot_id).await?;
    Ok(Json(json!({ "revisions": revisions })))
}

pub async fn get_identity_revision(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, rev_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let rev = repo
        .get_identity_revision(bot_id, rev_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("identity_revision_not_found", "Identity revision not found")
        })?;
    Ok(Json(json!({ "revision": rev })))
}

pub async fn restore_identity_revision(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, rev_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let mem_repo = Spec005MemoryRepo::new(state.pool.clone());
    let target = mem_repo
        .get_identity_revision(bot_id, rev_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("identity_revision_not_found", "Identity revision not found")
        })?;
    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let dm_id = bot_repo.find_primary_dm_channel(bot_id).await?;

    let restored = mem_repo
        .set_identity(
            bot_id,
            &target.content,
            "owner",
            None,
            Some(target.id),
            Some(&auth.user_id),
            dm_id,
        )
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({ "revision": restored })))
}

// ----------------------------------------------------------------------------
// Bot Memories, Snapshots & Daily Curation (`FP-027`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListMemoriesQuery {
    #[serde(default)]
    pub include_history: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

pub async fn list_bot_memories(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<ListMemoriesQuery>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let facts = repo
        .list_bot_memories(
            bot_id,
            q.include_history,
            q.limit.unwrap_or(1_000),
            q.offset.unwrap_or(0),
        )
        .await?;
    let rev_scope = format!("agent:{bot_id}");
    let revision = repo.get_memory_revision(&rev_scope).await?;
    Ok(Json(json!({ "memories": facts, "revision": revision })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMemoryRequest {
    pub fact: String,
    pub tier: Option<String>,
    pub visibility_class: Option<String>,
    pub logical_id: Option<String>,
    pub importance: Option<f32>,
}

pub async fn add_bot_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<AddMemoryRequest>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let tier: MemoryTier = req
        .tier
        .as_deref()
        .unwrap_or("profile")
        .parse()
        .map_err(ApiError::from)?;
    let visibility: MemoryVisibility = req
        .visibility_class
        .as_deref()
        .unwrap_or("personal_private")
        .parse()
        .map_err(ApiError::from)?;

    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let (fact, duplicate, snapshot_id) = repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: auth.user_id.clone(),
            scope: MemoryScope::Agent,
            tier,
            visibility_class: visibility,
            fact: req.fact,
            logical_id: req.logical_id,
            importance: req.importance.unwrap_or(0.5),
            origin: "owner".to_owned(),
            source: "owner".to_owned(),
            run_id: None,
            actor_user_id: Some(auth.user_id.clone()),
            ownership_epoch: bot.ownership_epoch,
        })
        .await?;
    state.wakeup.notify();

    let status = if duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(json!({
            "memory": fact,
            "duplicate": duplicate,
            "snapshotId": snapshot_id,
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchMemoryRequest {
    pub fact: String,
    pub tier: Option<String>,
    pub expected_fact_hash: Option<String>,
}

pub async fn patch_bot_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, memory_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<PatchMemoryRequest>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let tier = match req.tier.as_deref() {
        Some(t) => Some(t.parse::<MemoryTier>()?),
        None => None,
    };
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let (replaced, snapshot_id) = repo
        .update_memory_fact(
            bot_id,
            memory_id,
            &req.fact,
            tier,
            req.expected_fact_hash.as_deref(),
            "owner",
            None,
            Some(&auth.user_id),
        )
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "memory": replaced,
        "snapshotId": snapshot_id,
    })))
}

pub async fn delete_bot_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, memory_id)): Path<(Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let erased = repo
        .forget_memory_fact(bot_id, &memory_id, "owner", None, Some(&auth.user_id))
        .await?;
    if erased.is_none() {
        return Err(ApiError::not_found(
            "memory_fact_not_found",
            "Memory fact not found",
        ));
    }
    state.wakeup.notify();
    Ok(Json(json!({ "ok": true, "erasedLogicalId": erased })))
}

pub async fn clear_bot_memories(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let (deleted_count, revision) = repo.clear_all_bot_memories(bot_id, &auth.user_id).await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "ok": true,
        "deletedFacts": deleted_count,
        "revision": revision,
    })))
}

pub async fn list_memory_snapshots(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let snapshots = repo.list_memory_snapshots(bot_id).await?;
    Ok(Json(json!({ "snapshots": snapshots })))
}

pub async fn get_memory_snapshot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, snapshot_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let snapshot = repo
        .get_memory_snapshot(bot_id, snapshot_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("memory_snapshot_not_found", "Memory snapshot not found")
        })?;
    // Return snapshot alongside ALL current active facts for exact `(logical_id, tier)` diffing (`Spec 005` §2.5)
    let current_facts = repo.list_bot_memories(bot_id, false, 1_000, 0).await?;
    Ok(Json(json!({
        "snapshot": snapshot,
        "currentActiveFacts": current_facts,
    })))
}

pub async fn restore_memory_snapshot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, snapshot_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let new_snapshot = repo
        .restore_memory_snapshot(bot_id, &auth.user_id, snapshot_id, &auth.user_id)
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({ "snapshot": new_snapshot })))
}

pub async fn get_memory_curation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let curation = repo.get_or_default_curation(bot_id).await?;
    Ok(Json(json!({ "curation": curation })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchCurationRequest {
    pub enabled: Option<bool>,
    pub schedule_time: Option<String>,
}

pub async fn patch_memory_curation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<PatchCurationRequest>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    if let Some(ref st) = req.schedule_time {
        let valid = st.len() == 5
            && st.as_bytes()[2] == b':'
            && st[0..2].parse::<u32>().is_ok_and(|h| h < 24)
            && st[3..5].parse::<u32>().is_ok_and(|m| m < 60);
        if !valid {
            return Err(ApiError::bad_request(
                "invalid_schedule_time",
                "scheduleTime must be formatted as HH:MM (00:00..23:59)",
            ));
        }
    }
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let updated = repo
        .update_curation_config(bot_id, req.enabled, req.schedule_time.as_deref(), None)
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({ "curation": updated })))
}

pub async fn run_memory_curation_now(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let run_id = new_uuid_v7();
    let lease_owner = format!("manual-api:{run_id}");
    let Some(_) = repo
        .claim_curation_lease(bot_id, &lease_owner, 120, run_id)
        .await?
    else {
        return Err(ApiError::conflict(
            "memory_curation_in_progress",
            "Memory curation is already running for this bot",
        ));
    };

    let (active_count, has_external_changes) = repo.check_curation_eligibility(bot_id).await?;
    if active_count == 0 || !has_external_changes {
        let reason = if active_count == 0 {
            "no_active_facts"
        } else {
            "no_changes_since_last_curation"
        };
        let _ = repo
            .finish_curation_run(
                bot_id,
                &lease_owner,
                run_id,
                "skipped",
                Some(reason),
                None,
                None,
            )
            .await?;
        state.wakeup.notify();
        return Ok((
            StatusCode::OK,
            Json(json!({
                "runId": run_id,
                "status": "skipped",
                "skipReason": reason,
            })),
        )
            .into_response());
    }

    // Do NOT fabricate completion or advance `last_run_at` before a `BotRunExecutor` runs (`P0-1`):
    // release the lease as `deferred` and enqueue a durable `BotWake` (`kind = "memory_curation"`) job.
    let mut tx = state.pool.begin().await?;
    let mut wake_job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "memory_curation",
            "botId": bot_id,
            "requestedRunId": run_id,
        }),
    );
    wake_job.dedupe_key = Some(format!("memory-curation:{bot_id}"));
    let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
    tx.commit().await?;

    let _ = repo
        .release_curation_lease_deferred(bot_id, &lease_owner, "queued_for_curation_executor")
        .await?;
    state.wakeup.notify();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "runId": run_id,
            "status": "deferred",
            "queued": true,
            "activeFactCount": active_count,
        })),
    )
        .into_response())
}

// ----------------------------------------------------------------------------
// Shared, Bot-Private & Plugin Read-Only Skills (`FP-029`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSkillsQuery {
    pub bot_id: Option<Uuid>,
}

pub async fn list_plugin_skills(
    State(state): State<AppState>,
    Query(q): Query<ListSkillsQuery>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005SkillRepo::new(state.pool.clone());
    let skills = repo.list_skills(q.bot_id).await?;
    Ok(Json(json!({ "skills": skills })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSkillRequest {
    pub bot_id: Option<Uuid>,
    pub slug: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub frontmatter: Option<Value>,
    pub body: String,
}

pub async fn create_plugin_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateSkillRequest>,
) -> ApiResult<Response> {
    if let Some(bid) = req.bot_id {
        let _ = load_owned_bot(&state, &auth, bid).await?;
    }
    let slug = req.slug.as_deref().unwrap_or(&req.name);
    let fm = req.frontmatter.unwrap_or_else(|| json!({}));
    let repo = Spec005SkillRepo::new(state.pool.clone());
    let skill = repo
        .create_skill(
            req.bot_id,
            slug,
            &req.name,
            req.description.as_deref(),
            &fm,
            &req.body,
            None,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(json!({ "skill": skill }))).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSkillRequest {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub frontmatter: Option<Value>,
    pub body: Option<String>,
}

pub async fn update_plugin_skill(
    State(state): State<AppState>,
    Path(skill_id): Path<Uuid>,
    Json(req): Json<UpdateSkillRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005SkillRepo::new(state.pool.clone());
    let desc_ref = req.description.as_ref().map(|o| o.as_deref());
    let updated = repo
        .update_skill(
            skill_id,
            req.name.as_deref(),
            desc_ref,
            req.frontmatter.as_ref(),
            req.body.as_deref(),
        )
        .await?
        .ok_or_else(|| ApiError::not_found("skill_not_found", "Skill not found"))?;
    Ok(Json(json!({ "skill": updated })))
}

pub async fn delete_plugin_skill(
    State(state): State<AppState>,
    Path(skill_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005SkillRepo::new(state.pool.clone());
    let deleted = repo.delete_custom_skill(skill_id).await?;
    if !deleted {
        return Err(ApiError::not_found("skill_not_found", "Skill not found"));
    }
    Ok(Json(json!({ "ok": true, "id": skill_id })))
}
