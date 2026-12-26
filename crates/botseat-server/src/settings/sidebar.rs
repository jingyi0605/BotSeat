//! Root settings view (`GET /api/v0/settings`), sidebar preferences
//! (`PATCH /api/v0/settings/sidebar`), and active agent (`GET`/`PATCH /api/v0/active-agent`),
//! backed by `system_settings` (`namespace = 'sidebar'`).

use axum::Json;
use axum::extract::{Extension, State};
use botseat_core::enums::SettingsNamespace;
use botseat_core::model_governance::WorkspaceModelGuard;
use botseat_db::IdentityRepo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::settings::features::{default_feature_settings, sanitize_feature_settings_for_space};
use crate::settings::sidebar_layout;
use crate::state::AppState;

async fn build_root_settings_view(state: &AppState, user_id: &str) -> ApiResult<Value> {
    let repo = IdentityRepo::new(state.pool.clone());
    let sidebar_val = repo
        .get_setting(SettingsNamespace::Sidebar)
        .await?
        .map(|s| s.value)
        .unwrap_or_else(|| json!({}));

    let active_agent_id = sidebar_val
        .get("activeAgentId")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut features = default_feature_settings();
    if let Some(f) = repo.get_setting(SettingsNamespace::Features).await?
        && let Some(obj) = f.value.as_object()
    {
        for (k, v) in obj {
            features.insert(k.clone(), v.clone());
        }
    }

    let is_enterprise = state.config.is_enterprise();
    let mut sidebar_val = sidebar_val;
    WorkspaceModelGuard::sanitize_bot_view_for_space(&mut sidebar_val, is_enterprise);
    let prefs = super::preferences::load(state, user_id).await?;
    features.insert(
        "streamBotReplies".into(),
        json!(prefs["streamBotReplies"].as_bool().unwrap_or(true)),
    );
    let features_view = sanitize_feature_settings_for_space(features, is_enterprise);

    let mut root = json!({
        "sidebar": sidebar_val,
        "activeAgentId": active_agent_id,
        "features": features_view,
        "notifications": {
            "enabled": prefs["desktopEnabled"].as_bool().unwrap_or(true),
            "onlyWhenUnfocused": prefs["onlyWhenUnfocused"].as_bool().unwrap_or(true),
        },
        "modelSettingsHidden": is_enterprise,
    });

    if !is_enterprise {
        let inference_val = repo
            .get_setting(SettingsNamespace::Inference)
            .await?
            .map(|s| s.value)
            .unwrap_or(Value::Null);
        root["inference"] = inference_val;
    }

    Ok(root)
}

/// `GET /api/v0/settings`
pub async fn get_root_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    Ok(Json(build_root_settings_view(&state, &auth.user_id).await?))
}

/// `GET /api/v0/settings/sidebar` — the caller's versioned sidebar layout (pins + sections).
pub async fn get_sidebar_layout(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let layout = sidebar_layout::load_layout(&state.pool, &auth.user_id).await?;
    Ok(Json(layout.to_json()))
}

/// `PATCH /api/v0/settings/sidebar` — rejects non-object / JSON arrays with `400 invalid_sidebar_preferences`.
///
/// A body carrying `baseRevision` is a versioned layout write (see [`sidebar_layout`]) and returns
/// the saved layout; any other object is merged into the legacy `sidebar` namespace.
pub async fn patch_sidebar_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if body.is_object() && sidebar_layout::is_layout_write(&body) {
        let saved = sidebar_layout::write_layout(&state.pool, &auth.user_id, &body).await?;
        return Ok(Json(saved.to_json()));
    }
    let patch_obj = body.as_object().ok_or_else(|| {
        ApiError::bad_request(
            "invalid_sidebar_preferences",
            "Sidebar preferences must be a non-array JSON object",
        )
    })?;

    let repo = IdentityRepo::new(state.pool.clone());
    let mut map = repo
        .get_setting(SettingsNamespace::Sidebar)
        .await?
        .and_then(|s| s.value.as_object().cloned())
        .unwrap_or_default();

    for (k, v) in patch_obj {
        map.insert(k.clone(), v.clone());
    }

    let _ = repo
        .upsert_setting(SettingsNamespace::Sidebar, &Value::Object(map))
        .await?;

    Ok(Json(build_root_settings_view(&state, &auth.user_id).await?))
}

/// `GET /api/v0/active-agent`
pub async fn get_active_agent(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let active_agent_id = repo
        .get_setting(SettingsNamespace::Sidebar)
        .await?
        .and_then(|s| {
            s.value
                .get("activeAgentId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    Ok(Json(json!({ "activeAgentId": active_agent_id })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchActiveAgentRequest {
    pub active_agent_id: String,
}

/// `PATCH /api/v0/active-agent`
pub async fn patch_active_agent(
    State(state): State<AppState>,
    Json(req): Json<PatchActiveAgentRequest>,
) -> ApiResult<Json<Value>> {
    let id = req.active_agent_id.trim();
    if id.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "activeAgentId must not be empty",
        ));
    }

    let repo = IdentityRepo::new(state.pool.clone());
    let mut map = repo
        .get_setting(SettingsNamespace::Sidebar)
        .await?
        .and_then(|s| s.value.as_object().cloned())
        .unwrap_or_default();

    map.insert("activeAgentId".to_owned(), Value::String(id.to_owned()));
    let _ = repo
        .upsert_setting(SettingsNamespace::Sidebar, &Value::Object(map))
        .await?;

    Ok(Json(json!({ "activeAgentId": id })))
}
