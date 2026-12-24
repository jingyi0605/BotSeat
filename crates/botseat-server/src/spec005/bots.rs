//! HTTP handlers for `FP-026` (Bots & Templates), `FP-027` (Identity, Memory, Snapshots, Curation),
//! and `FP-029` (Shared, Bot-Private, and Plugin Read-Only Skills).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::SpacePolicyGuard;
use botseat_core::bot::{
    IdentityWriteDecision, IdentityWriteInput, MAX_AVATAR_BYTES, bot_avatar_url_from_preferences,
    default_robot_look, evaluate_identity_write, parse_and_validate_recipe, resolve_owner_bot_look,
    sanitize_recipe_for_enterprise, sniff_avatar_image,
};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, JobQueueName, MemoryScope, MemoryTier, MemoryVisibility,
    SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::memory::{
    DREAM_JOURNAL_LIMIT, DreamApplyMode, PRE_CURATION_SNAPSHOT_RETENTION_DAYS,
};
use botseat_core::models::{Bot, EnqueueJob};
use botseat_db::{
    AddMemoryInput, BotRepo, DreamReviewDecision, JobQueueRepo, Spec005BotRepo,
    Spec005CalendarRepo, Spec005ChatRepo, Spec005DreamRepo, Spec005MemoryRepo, Spec005SkillRepo,
    UpdateBotParams,
};
use chrono::{Duration, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use uuid::Uuid;

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

pub(crate) fn extract_bot_model_selection(inference_config: Option<&Value>) -> Value {
    let Some(cfg) = inference_config else {
        return Value::Null;
    };
    if let Some(model_obj) = cfg.get("model").filter(|v| v.is_object()) {
        return model_obj.clone();
    }
    if let (Some(pid), Some(mid)) = (
        cfg.get("providerId").and_then(Value::as_str),
        cfg.get("modelId").and_then(Value::as_str),
    ) {
        let mut obj = json!({
            "providerId": pid,
            "modelId": mid,
        });
        if let Some(r) = cfg.get("reasoning").and_then(Value::as_str)
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("reasoning".to_owned(), json!(r));
        }
        return obj;
    }
    Value::Null
}

pub(crate) struct PersonalInferenceContext {
    pub global_model: Value,
    pub connected_provider_ids: std::collections::HashSet<String>,
}

impl PersonalInferenceContext {
    pub(crate) async fn load(pool: &sqlx::PgPool) -> Self {
        let settings_repo = botseat_db::IdentityRepo::new(pool.clone());
        let global_raw = settings_repo
            .get_setting(botseat_core::enums::SettingsNamespace::Inference)
            .await
            .ok()
            .flatten()
            .map(|s| s.value);
        let global_model = extract_bot_model_selection(global_raw.as_ref());

        let provider_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM inference_providers WHERE enabled = true AND (credentials_enc IS NOT NULL OR auth_kind = 'none')",
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        Self {
            global_model,
            connected_provider_ids: provider_ids.into_iter().collect(),
        }
    }

    pub(crate) fn apply_to_bot_object(
        &self,
        obj: &mut serde_json::Map<String, Value>,
        bot_model: &Value,
    ) {
        let (effective_model, fallback) = if let (Some(pid), Some(mid)) = (
            bot_model.get("providerId").and_then(Value::as_str),
            bot_model.get("modelId").and_then(Value::as_str),
        ) {
            if !self.connected_provider_ids.is_empty() && !self.connected_provider_ids.contains(pid)
            {
                (
                    self.global_model.clone(),
                    Some(json!({
                        "reason": "provider_disconnected",
                        "configuredProviderId": pid,
                        "configuredModelId": mid,
                    })),
                )
            } else {
                (bot_model.clone(), None)
            }
        } else {
            (self.global_model.clone(), None)
        };

        obj.insert("effectiveModel".to_owned(), effective_model);
        obj.insert(
            "inferenceFallback".to_owned(),
            fallback.unwrap_or(Value::Null),
        );
    }
}

pub(crate) fn serialize_bot_view_with_ctx(
    bot: &Bot,
    is_enterprise: bool,
    inference_ctx: Option<&PersonalInferenceContext>,
) -> Value {
    let mut val = serde_json::to_value(bot).unwrap_or_else(|_| json!({}));
    let avatar_url = bot_avatar_url_from_preferences(bot.id, &bot.preferences);
    let image_generation_enabled = bot
        .preferences
        .get("imageGenerationEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let notifications_enabled = bot.notify_level != "off";
    if let Some(obj) = val.as_object_mut() {
        obj.insert("isPrimary".to_owned(), json!(bot.is_primary));
        obj.insert("spaceType".to_owned(), json!(bot.space_type.as_str()));
        obj.insert(
            "enterpriseLifecycle".to_owned(),
            json!(bot.enterprise_lifecycle.as_str()),
        );
        obj.insert("ownershipEpoch".to_owned(), json!(bot.ownership_epoch));
        obj.insert("notifyLevel".to_owned(), json!(bot.notify_level));
        obj.insert("updatedAt".to_owned(), json!(bot.updated_at));
        obj.insert("hasAvatar".to_owned(), json!(avatar_url.is_some()));
        obj.insert("avatarUrl".to_owned(), json!(avatar_url));
        obj.insert("targetComputerId".to_owned(), json!(bot.target_computer_id));
        obj.insert(
            "assignedComputerId".to_owned(),
            json!(bot.target_computer_id),
        );
        obj.insert(
            "imageGenerationEnabled".to_owned(),
            json!(image_generation_enabled),
        );
        obj.insert(
            "notificationsEnabled".to_owned(),
            json!(notifications_enabled),
        );
        if is_enterprise {
            obj.insert("voice".to_owned(), Value::Null);
        } else {
            let bot_model = extract_bot_model_selection(bot.inference_config.as_ref());
            obj.insert("model".to_owned(), bot_model.clone());
            if let Some(ctx) = inference_ctx {
                ctx.apply_to_bot_object(obj, &bot_model);
            }
        }
    }
    botseat_core::model_governance::WorkspaceModelGuard::sanitize_bot_view_for_space(
        &mut val,
        is_enterprise,
    );
    val
}

async fn serialize_bot_view_for_state(state: &AppState, bot: &Bot, is_enterprise: bool) -> Value {
    if is_enterprise {
        serialize_bot_view_with_ctx(bot, true, None)
    } else {
        let ctx = PersonalInferenceContext::load(&state.pool).await;
        serialize_bot_view_with_ctx(bot, false, Some(&ctx))
    }
}

async fn compute_next_curation_run_at(
    cal_repo: &Spec005CalendarRepo,
    owner_tz: &str,
    schedule_time: Option<&str>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    let hhmm = schedule_time.unwrap_or("03:00");
    let (h, m) = hhmm
        .split_once(':')
        .and_then(|(hs, ms)| Some((hs.parse::<u32>().ok()?, ms.parse::<u32>().ok()?)))
        .filter(|&(h, m)| h < 24 && m < 60)
        .unwrap_or((3, 0));

    let now_local = cal_repo
        .utc_to_local_naive(chrono::Utc::now(), owner_tz)
        .await
        .ok()?;
    let time = chrono::NaiveTime::from_hms_opt(h, m, 0)?;
    let today_candidate = now_local.date().and_time(time);
    let next_local = if today_candidate > now_local {
        today_candidate
    } else {
        (now_local.date() + chrono::Duration::days(1)).and_time(time)
    };
    cal_repo.local_naive_to_utc(next_local, owner_tz).await.ok()
}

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
    let bot_view = serialize_bot_view_for_state(&state, &bot, state.config.is_enterprise()).await;
    Ok(Json(json!({
        "bot": bot_view,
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
    pub identity_recognition: Option<String>,
    pub voice: Option<Option<String>>,
    pub icon: Option<Option<String>>,
    pub color: Option<Option<String>>,
    pub environment_mode: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub target_computer_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub assigned_computer_id: Option<Option<Uuid>>,
    pub default_working_directory: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub model: Option<Option<Value>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub inference_config: Option<Option<Value>>,
    pub image_generation_enabled: Option<bool>,
    pub notifications_enabled: Option<bool>,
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

    // If owner edits instructions/identityRecognition directly, route through `setIdentity` so revision history stays complete
    let incoming_identity = req
        .identity_recognition
        .as_deref()
        .or(req.instructions.as_deref());
    if let Some(new_instructions) = incoming_identity {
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
        Some(ic)
    } else if let Some(m_opt) = req.model {
        match m_opt {
            None | Some(Value::Null) => Some(None),
            Some(m) => {
                let mut base = existing
                    .inference_config
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                if let Some(obj) = m.as_object() {
                    if let Some(pid) = obj.get("providerId") {
                        base.insert("providerId".to_owned(), pid.clone());
                    }
                    if let Some(mid) = obj.get("modelId") {
                        base.insert("modelId".to_owned(), mid.clone());
                    }
                    if let Some(reasoning) = obj.get("reasoning") {
                        base.insert("reasoning".to_owned(), reasoning.clone());
                    }
                }
                base.insert("model".to_owned(), m);
                Some(Some(Value::Object(base)))
            }
        }
    } else {
        None
    };

    let target_computer_id = req.target_computer_id.or(req.assigned_computer_id);

    let notify_level = req.notify_level.or_else(|| {
        req.notifications_enabled.map(|enabled| {
            if enabled {
                "every_message".to_owned()
            } else {
                "off".to_owned()
            }
        })
    });

    // Preserve existing preferences when toggling imageGenerationEnabled or writing partial preferences
    let preferences = match (req.preferences, req.image_generation_enabled) {
        (Some(mut pref_val), Some(img_enabled)) => {
            if let Some(obj) = pref_val.as_object_mut() {
                obj.insert("imageGenerationEnabled".to_owned(), json!(img_enabled));
            }
            Some(pref_val)
        }
        (Some(pref_val), None) => Some(pref_val),
        (None, Some(img_enabled)) => {
            // Re-read preferences in case set_identity just updated instructionsUpdatePending
            let latest_prefs = Spec005BotRepo::new(state.pool.clone())
                .get_bot(bot_id)
                .await?
                .map(|b| b.preferences)
                .unwrap_or_else(|| existing.preferences.clone());
            let mut obj = latest_prefs.as_object().cloned().unwrap_or_default();
            obj.insert("imageGenerationEnabled".to_owned(), json!(img_enabled));
            Some(Value::Object(obj))
        }
        (None, None) => None,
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
                target_computer_id,
                default_working_directory: req.default_working_directory,
                inference_config,
                notify_level,
                preferences,
            },
        )
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;

    state.wakeup.notify();
    let bot_view =
        serialize_bot_view_for_state(&state, &updated, state.config.is_enterprise()).await;
    Ok(Json(json!({ "bot": bot_view })))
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
    let bot_view = match updated.as_ref() {
        Some(b) => Some(
            serialize_bot_view_for_state(&state, b, auth.space_type == SpaceType::Enterprise).await,
        ),
        None => None,
    };
    Ok(Json(json!({
        "ok": true,
        "sha256": stored.sha256,
        "mimeType": mime_type,
        "bot": bot_view,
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
    let bot_view = match updated.as_ref() {
        Some(b) => Some(
            serialize_bot_view_for_state(&state, b, auth.space_type == SpaceType::Enterprise).await,
        ),
        None => None,
    };
    Ok(Json(json!({
        "ok": true,
        "cleared": true,
        "bot": bot_view,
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
                reason: Some("Imported from template".to_owned()),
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
    let updated_bot = match bot_repo.get_bot(bot_id).await? {
        Some(b) => {
            Some(serialize_bot_view_for_state(&state, &b, state.config.is_enterprise()).await)
        }
        None => None,
    };
    state.wakeup.notify();
    Ok(Json(json!({ "revision": restored, "bot": updated_bot })))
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
    let limit = q.limit.unwrap_or(1_000).clamp(1, 1_000);
    let facts = repo
        .list_bot_memories(bot_id, q.include_history, limit, q.offset.unwrap_or(0))
        .await?;
    let total = repo.count_bot_memories(bot_id, q.include_history).await?;
    let rev_scope = format!("agent:{bot_id}");
    let revision = repo.get_memory_revision(&rev_scope).await?;
    Ok(Json(json!({
        "memories": facts,
        "revision": revision,
        "total": total,
        "limit": limit,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMemoryRequest {
    pub fact: String,
    pub tier: Option<String>,
    pub visibility_class: Option<String>,
    pub logical_id: Option<String>,
    pub importance: Option<f32>,
    pub reason: Option<String>,
}

pub async fn add_bot_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<AddMemoryRequest>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    if req.fact.trim().chars().count() > 500 {
        return Err(ApiError::bad_request(
            "invalid_memory_fact",
            "Memory fact must be at most 500 characters",
        ));
    }
    if let Some(ref reason) = req.reason
        && reason.trim().chars().count() > 200
    {
        return Err(ApiError::bad_request(
            "invalid_memory_reason",
            "Memory change reason must be at most 200 characters",
        ));
    }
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
            reason: req.reason,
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
    pub reason: Option<String>,
}

pub async fn patch_bot_memory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, memory_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<PatchMemoryRequest>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    if req.fact.trim().chars().count() > 500 {
        return Err(ApiError::bad_request(
            "invalid_memory_fact",
            "Memory fact must be at most 500 characters",
        ));
    }
    if let Some(ref reason) = req.reason
        && reason.trim().chars().count() > 200
    {
        return Err(ApiError::bad_request(
            "invalid_memory_reason",
            "Memory change reason must be at most 200 characters",
        ));
    }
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
            req.reason.as_deref(),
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

fn serialize_snapshot_with_expiry(snap: &botseat_core::models::MemorySnapshot) -> Value {
    let mut val = serde_json::to_value(snap).unwrap_or_else(|_| json!({}));
    let expires_at = if snap.kind == "pre_curation" {
        Some(snap.created_at + Duration::days(PRE_CURATION_SNAPSHOT_RETENTION_DAYS))
    } else {
        None
    };
    if let Some(obj) = val.as_object_mut() {
        obj.insert("expiresAt".to_owned(), json!(expires_at));
    }
    val
}

fn serialize_curation_with_tz(
    curation: &botseat_core::models::MemoryCuration,
    time_zone: &str,
) -> Value {
    let mut val = serde_json::to_value(curation).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("botId".to_owned(), json!(curation.bot_id));
        obj.insert("scheduleTime".to_owned(), json!(curation.schedule_time));
        obj.insert("time".to_owned(), json!(curation.schedule_time));
        obj.insert("timeZone".to_owned(), json!(time_zone));
        obj.insert("nextRunAt".to_owned(), json!(curation.next_run_at));
        obj.insert("activeRunId".to_owned(), json!(curation.active_run_id));
        obj.insert("lastRunAt".to_owned(), json!(curation.last_run_at));
        obj.insert("lastStatus".to_owned(), json!(curation.last_status));
        obj.insert(
            "lastSkipReason".to_owned(),
            json!(curation.last_skip_reason),
        );
        obj.insert("lastError".to_owned(), json!(curation.last_error));
        obj.insert("applyMode".to_owned(), json!(curation.apply_mode));
        obj.insert(
            "pendingReviewRunId".to_owned(),
            json!(curation.pending_review_run_id),
        );
    }
    val
}

/// Curation/dream settings plus the latest dream journal entry for the dream card.
async fn curation_view_with_last_dream(
    state: &AppState,
    curation: &botseat_core::models::MemoryCuration,
    time_zone: &str,
) -> ApiResult<Value> {
    let mut view = serialize_curation_with_tz(curation, time_zone);
    let last = Spec005DreamRepo::new(state.pool.clone())
        .list_dreams(curation.bot_id, 1)
        .await?;
    if let Some(obj) = view.as_object_mut() {
        obj.insert(
            "lastDream".to_owned(),
            last.first().map(|d| d.to_view()).unwrap_or(Value::Null),
        );
    }
    Ok(view)
}

pub async fn list_memory_snapshots(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let snapshots: Vec<Value> = repo
        .list_memory_snapshots(bot_id)
        .await?
        .iter()
        .map(serialize_snapshot_with_expiry)
        .collect();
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
        "snapshot": serialize_snapshot_with_expiry(&snapshot),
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
    Ok(Json(json!({
        "snapshot": serialize_snapshot_with_expiry(&new_snapshot),
    })))
}

pub async fn get_memory_curation(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let tz = cal_repo.effective_owner_time_zone().await?;
    let mut curation = repo.get_or_default_curation(bot_id).await?;
    if curation.enabled
        && curation.next_run_at.is_none()
        && let Some(next_run) =
            compute_next_curation_run_at(&cal_repo, &tz, curation.schedule_time.as_deref()).await
    {
        curation = repo
            .update_curation_config(bot_id, None, None, Some(next_run))
            .await?;
    }
    Ok(Json(json!({
        "curation": curation_view_with_last_dream(&state, &curation, &tz).await?,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchCurationRequest {
    pub enabled: Option<bool>,
    #[serde(alias = "time")]
    pub schedule_time: Option<String>,
    /// Dream apply mode: `auto` or `review` (`Spec 005.2`).
    pub apply_mode: Option<String>,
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
    let apply_mode = match req.apply_mode.as_deref() {
        Some(raw) => Some(DreamApplyMode::parse(raw).ok_or_else(|| {
            ApiError::bad_request("invalid_apply_mode", "applyMode must be 'auto' or 'review'")
        })?),
        None => None,
    };
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let tz = cal_repo.effective_owner_time_zone().await?;
    if let Some(mode) = apply_mode {
        Spec005DreamRepo::new(state.pool.clone())
            .set_apply_mode(bot_id, mode)
            .await?;
    }
    let updated = if req.enabled.is_some() || req.schedule_time.is_some() {
        let current = repo.get_or_default_curation(bot_id).await?;
        let effective_enabled = req.enabled.unwrap_or(current.enabled);
        let effective_time = req
            .schedule_time
            .as_deref()
            .or(current.schedule_time.as_deref());
        let next_run_at = if effective_enabled {
            compute_next_curation_run_at(&cal_repo, &tz, effective_time).await
        } else {
            None
        };
        let cfg = repo
            .update_curation_config(
                bot_id,
                req.enabled,
                req.schedule_time.as_deref(),
                next_run_at,
            )
            .await?;
        state.wakeup.notify();
        cfg
    } else {
        repo.get_or_default_curation(bot_id).await?
    };
    Ok(Json(json!({
        "curation": curation_view_with_last_dream(&state, &updated, &tz).await?,
    })))
}

pub async fn run_memory_curation_now(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005MemoryRepo::new(state.pool.clone());
    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let tz = cal_repo.effective_owner_time_zone().await?;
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

    let eligibility = Spec005DreamRepo::new(state.pool.clone())
        .check_dream_eligibility(bot_id)
        .await?;
    let active_count = eligibility.active_count;
    if let Some(reason) = eligibility.skip_reason() {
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
        let latest = repo.get_or_default_curation(bot_id).await?;
        state.wakeup.notify();
        return Ok((
            StatusCode::OK,
            Json(json!({
                "runId": run_id,
                "status": "skipped",
                "skipReason": reason,
                "curation": curation_view_with_last_dream(&state, &latest, &tz).await?,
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
    let latest = repo.get_or_default_curation(bot_id).await?;
    state.wakeup.notify();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "runId": run_id,
            "status": "deferred",
            "queued": true,
            "activeFactCount": active_count,
            "curation": curation_view_with_last_dream(&state, &latest, &tz).await?,
        })),
    )
        .into_response())
}

// ----------------------------------------------------------------------------
// Dream Journal & Review (`Spec 005.2`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ListDreamsQuery {
    pub limit: Option<i64>,
}

pub async fn list_dreams(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<ListDreamsQuery>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let dreams: Vec<Value> = Spec005DreamRepo::new(state.pool.clone())
        .list_dreams(bot_id, q.limit.unwrap_or(DREAM_JOURNAL_LIMIT))
        .await?
        .iter()
        .map(|d| d.to_view())
        .collect();
    Ok(Json(json!({ "dreams": dreams })))
}

pub async fn get_dream(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, run_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let dream = Spec005DreamRepo::new(state.pool.clone())
        .get_dream(bot_id, run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("dream_not_found", "Dream not found"))?;
    Ok(Json(json!({ "dream": dream.to_view() })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDreamRequest {
    pub decision: String,
    pub operation_ids: Option<Vec<String>>,
}

pub async fn review_dream(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, run_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<ReviewDreamRequest>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let decision = match req.decision.as_str() {
        "apply" => DreamReviewDecision::Apply,
        "discard" => DreamReviewDecision::Discard,
        _ => {
            return Err(ApiError::bad_request(
                "invalid_dream_decision",
                "decision must be 'apply' or 'discard'",
            ));
        }
    };
    let dream = Spec005DreamRepo::new(state.pool.clone())
        .resolve_dream_review(
            bot_id,
            run_id,
            decision,
            req.operation_ids.as_deref(),
            &auth.user_id,
        )
        .await?;
    let tz = Spec005CalendarRepo::new(state.pool.clone())
        .effective_owner_time_zone()
        .await?;
    let curation = Spec005MemoryRepo::new(state.pool.clone())
        .get_or_default_curation(bot_id)
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "dream": dream.to_view(),
        "curation": curation_view_with_last_dream(&state, &curation, &tz).await?,
    })))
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
