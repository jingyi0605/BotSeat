//! Task settings HTTP routes (`GET/PATCH /api/server-settings/tasks`, `Spec 005.3`).
//!
//! Matches `OutcomeGo/apps/server/src/routes/settings.ts` and `settings-service.ts` JSON shape,
//! model/provider verification, and enterprise model-managed sanitization 1:1.

use axum::Json;
use axum::extract::State;
use botseat_core::enums::SpaceType;
use botseat_core::inference::{
    validate_compaction_threshold_percent, validate_context_window_limit, validate_reasoning_level,
};
use botseat_core::model_governance::WorkspaceModelGuard;
use botseat_core::subagent::{ExecutorProfile, parse_task_configuration};
use botseat_db::{InferenceProviderRepo, TaskSettingsRepo};
use botseat_messaging::DiscoveredModel;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Verify one personal-space `ExecutorProfile` against the configured `inference_providers`
/// catalog before persisting any change (`Spec 005.3` Req 2.2).
async fn verify_executor_profile(
    provider_repo: &InferenceProviderRepo,
    profile: &ExecutorProfile,
) -> ApiResult<()> {
    let provider = provider_repo
        .get(&profile.provider_id)
        .await?
        .ok_or_else(|| {
            ApiError::bad_request(
                "provider_not_connected",
                format!(
                    "Executor profile '{}' references unconnected provider '{}'",
                    profile.name, profile.provider_id
                ),
            )
        })?;
    if !provider.enabled || (provider.credentials_enc.is_none() && provider.auth_kind != "none") {
        return Err(ApiError::bad_request(
            "provider_not_connected",
            format!(
                "Executor profile '{}' provider '{}' has no active credentials",
                profile.name, profile.provider_id
            ),
        ));
    }

    let models: Vec<DiscoveredModel> =
        serde_json::from_value(provider.models_json.clone()).unwrap_or_default();
    let matched_model = if models.is_empty() {
        None
    } else {
        let found = models.iter().find(|m| m.id == profile.model_id);
        if found.is_none() {
            return Err(ApiError::bad_request(
                "model_not_in_catalog",
                format!(
                    "Executor profile '{}' model '{}' not found in provider '{}' catalog",
                    profile.name, profile.model_id, profile.provider_id
                ),
            ));
        }
        found
    };

    if let Some(m) = matched_model {
        let _ = validate_reasoning_level(profile.reasoning, &m.reasoning_levels, &m.id)?;
    }

    if let Some(limit) = profile.context_window_limit {
        let _ = validate_context_window_limit(limit, matched_model.and_then(|m| m.context_window))?;
    }

    if let Some(pct) = profile.compaction_threshold_percent {
        let _ = validate_compaction_threshold_percent(pct)?;
    }

    Ok(())
}

/// `GET /api/server-settings/tasks` (and `/api/v0/server-settings/tasks`).
pub async fn get_task_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let repo = TaskSettingsRepo::new(state.pool.clone());
    let stored = repo.get_task_configuration().await?;
    let view = WorkspaceModelGuard::sanitize_task_configuration_view(
        state.config.space_env.space_type,
        &stored,
    );
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({ "executorProfiles": [] })),
    ))
}

/// `PATCH /api/server-settings/tasks` (and `/api/v0/server-settings/tasks`).
pub async fn patch_task_settings(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let space_type = state.config.space_env.space_type;

    // 1. Enterprise write guard: reject executorProfiles / defaultExecutorProfile writes with 403.
    WorkspaceModelGuard::assert_task_settings_writable(space_type, &body)?;

    // 2. Strict contract parsing & schema/regex/uniqueness validation.
    let parsed = parse_task_configuration(&body)?;

    // 3. In personal space, verify every profile's provider/model/reasoning BEFORE saving.
    let to_save = if space_type == SpaceType::Enterprise {
        WorkspaceModelGuard::sanitize_task_configuration_view(space_type, &parsed)
    } else {
        let provider_repo = InferenceProviderRepo::new(state.pool.clone());
        for profile in &parsed.executor_profiles {
            verify_executor_profile(&provider_repo, profile).await?;
        }
        parsed
    };

    // 4. Atomically persist to `system_settings(namespace = 'tasks')` and notify workers/SSE.
    let repo = TaskSettingsRepo::new(state.pool.clone());
    let saved = repo.save_task_configuration(&to_save).await?;
    state.wakeup.notify();

    let view =
        WorkspaceModelGuard::sanitize_task_configuration_view(space_type, &saved.configuration);
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({ "executorProfiles": [] })),
    ))
}
