//! `GET` / `PATCH /api/v0/feature-settings` backed by `system_settings` (`namespace = 'features'`).
//! In enterprise spaces, model override fields are redacted on read and rejected with
//! `403 enterprise_model_managed_by_hub` on write.

use axum::Json;
use axum::extract::{Extension, State};
use botseat_core::SpacePolicyGuard;
use botseat_core::enums::SettingsNamespace;
use botseat_db::IdentityRepo;
use serde_json::{Map, Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_ENVIRONMENT_NOTE_CHARS: usize = 8_000;

const MODEL_OVERRIDE_FIELDS: &[&str] = &[
    "plannerModel",
    "reviewerModel",
    "utilityModel",
    "routineModel",
];

const ALLOWED_FEATURE_FIELDS: &[&str] = &[
    "outcomesEnabled",
    "plannerBotId",
    "reviewerBotId",
    "plannerModel",
    "reviewerModel",
    "utilityModel",
    "routineModel",
    "environmentNote",
    "taskPolicy",
];

pub fn default_feature_settings() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("outcomesEnabled".to_owned(), Value::Bool(true));
    m.insert("streamBotReplies".to_owned(), Value::Bool(true));
    m.insert("plannerBotId".to_owned(), Value::Null);
    m.insert("reviewerBotId".to_owned(), Value::Null);
    m.insert("plannerModel".to_owned(), Value::Null);
    m.insert("reviewerModel".to_owned(), Value::Null);
    m.insert("utilityModel".to_owned(), Value::Null);
    m.insert("routineModel".to_owned(), Value::Null);
    m.insert("environmentNote".to_owned(), Value::String(String::new()));
    m.insert("taskPolicy".to_owned(), json!({}));
    m
}

pub fn sanitize_feature_settings_for_space(
    mut map: Map<String, Value>,
    is_enterprise: bool,
) -> Value {
    if is_enterprise {
        for key in MODEL_OVERRIDE_FIELDS {
            map.remove(*key);
        }
    }
    Value::Object(map)
}

/// Read `features.streamBotReplies` (defaults to `true` when unset).
pub async fn is_stream_bot_replies_enabled(pool: &sqlx::PgPool, user_id: &str) -> bool {
    sqlx::query_scalar::<_, Value>("SELECT value FROM account_preferences WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|v| v["streamBotReplies"].as_bool())
        .unwrap_or(true)
}

/// `GET /api/v0/feature-settings`
pub async fn get_feature_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let mut merged = default_feature_settings();
    if let Some(setting) = repo.get_setting(SettingsNamespace::Features).await?
        && let Some(obj) = setting.value.as_object()
    {
        for (k, v) in obj {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged.insert(
        "streamBotReplies".into(),
        json!(is_stream_bot_replies_enabled(&state.pool, &auth.user_id).await),
    );
    Ok(Json(sanitize_feature_settings_for_space(
        merged,
        state.config.is_enterprise(),
    )))
}

/// `PATCH /api/v0/feature-settings`
pub async fn patch_feature_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(patch): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = patch.as_object().ok_or_else(|| {
        ApiError::bad_request(
            "invalid_request",
            "Feature settings body must be a JSON object",
        )
    })?;

    // Check enterprise model write block BEFORE mutating anything
    let touches_model = MODEL_OVERRIDE_FIELDS.iter().any(|k| obj.contains_key(*k));
    if touches_model {
        let space_ctx = auth.space_context();
        SpacePolicyGuard::check_model_config_write(&space_ctx)?;
    }

    if let Some(note) = obj.get("environmentNote").and_then(Value::as_str)
        && note.chars().count() > MAX_ENVIRONMENT_NOTE_CHARS
    {
        return Err(ApiError::bad_request(
            "invalid_request",
            "environmentNote must not exceed 8000 characters",
        ));
    }

    let repo = IdentityRepo::new(state.pool.clone());
    let mut merged = default_feature_settings();
    if let Some(existing) = repo.get_setting(SettingsNamespace::Features).await?
        && let Some(existing_obj) = existing.value.as_object()
    {
        for (k, v) in existing_obj {
            merged.insert(k.clone(), v.clone());
        }
    }

    for (k, v) in obj {
        if !ALLOWED_FEATURE_FIELDS.contains(&k.as_str()) {
            continue;
        }
        if k == "taskPolicy" {
            if v.is_null() {
                merged.insert("taskPolicy".to_owned(), json!({}));
            } else if let Some(tp_obj) = v.as_object() {
                let mut cur_tp = merged
                    .get("taskPolicy")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (tk, tv) in tp_obj {
                    if tv.is_null() {
                        cur_tp.remove(tk);
                    } else {
                        cur_tp.insert(tk.clone(), tv.clone());
                    }
                }
                merged.insert("taskPolicy".to_owned(), Value::Object(cur_tp));
            } else {
                return Err(ApiError::bad_request(
                    "invalid_request",
                    "taskPolicy must be a JSON object or null",
                ));
            }
        } else {
            merged.insert(k.clone(), v.clone());
        }
    }

    let stream = obj
        .get("streamBotReplies")
        .map(|v| {
            v.as_bool()
                .ok_or_else(|| ApiError::bad_request("invalid_request", "Expected a boolean"))
        })
        .transpose()?;
    if obj
        .keys()
        .any(|k| ALLOWED_FEATURE_FIELDS.contains(&k.as_str()))
    {
        repo.upsert_setting(SettingsNamespace::Features, &Value::Object(merged.clone()))
            .await?;
    }
    if let Some(enabled) = stream {
        super::preferences::merge(&state, &auth.user_id, json!({"streamBotReplies": enabled}))
            .await?;
    }
    merged.insert(
        "streamBotReplies".into(),
        json!(is_stream_bot_replies_enabled(&state.pool, &auth.user_id).await),
    );
    Ok(Json(sanitize_feature_settings_for_space(
        merged,
        state.config.is_enterprise(),
    )))
}
