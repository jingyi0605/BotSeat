//! Account preferences. Device appearance and hardware choices stay on the client.
use axum::{
    Json,
    extract::{Extension, State},
};
use botseat_core::{event_topics, models::NewEvent};
use botseat_db::EventLogRepo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    auth::AuthContext,
    error::{ApiError, ApiResult},
    state::AppState,
};

pub async fn load(state: &AppState, user_id: &str) -> ApiResult<Value> {
    Ok(
        sqlx::query_scalar("SELECT value FROM account_preferences WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await?
            .unwrap_or_else(|| json!({})),
    )
}

/// Merge only the changed keys, so concurrent edits from two clients compose.
/// Like bot creation, allow an auth-disabled owner to save before the first bot.
pub async fn patch_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: &str,
    patch: &Value,
) -> ApiResult<u64> {
    if user_id == "local-owner" {
        sqlx::query("INSERT INTO users (id, username, display_name) VALUES ($1, $1, $1) ON CONFLICT (id) DO NOTHING")
            .bind(user_id).execute(&mut **tx).await?;
    }
    Ok(sqlx::query(
        "UPDATE users SET preferences = preferences || $2
         WHERE id = $1 AND preferences IS DISTINCT FROM (preferences || $2)",
    )
    .bind(user_id)
    .bind(patch)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

pub async fn merge(state: &AppState, user_id: &str, patch: Value) -> ApiResult<Value> {
    let mut tx = state.pool.begin().await?;
    let changed = patch_in_tx(&mut tx, user_id, &patch).await?;
    if changed > 0 {
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SETTINGS_PREFERENCES_UPDATED.into(),
                entity_id: Some(user_id.to_owned()),
                payload: json!({}),
            },
        )
        .await?;
    }
    tx.commit().await?;
    if changed > 0 {
        state.wakeup.notify();
    }
    load(state, user_id).await
}

fn view(value: Value, enterprise: bool) -> Json<Value> {
    Json(json!({
        "accent": value["accent"].as_str().unwrap_or("black"),
        "spaceName": if enterprise { "" } else { value["spaceName"].as_str().unwrap_or("") },
        "streamBotReplies": value["streamBotReplies"].as_bool().unwrap_or(true),
    }))
}

pub async fn get(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    Ok(view(
        load(&state, &auth.user_id).await?,
        state.config.is_enterprise(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreferencePatch {
    accent: Option<String>,
    space_name: Option<String>,
    stream_bot_replies: Option<bool>,
}

pub async fn patch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PreferencePatch>,
) -> ApiResult<Json<Value>> {
    let mut patch = json!({});
    if let Some(accent) = req.accent {
        if !matches!(accent.as_str(), "black" | "blue" | "purple" | "green") {
            return Err(ApiError::bad_request(
                "invalid_accent",
                "Unsupported accent",
            ));
        }
        patch["accent"] = json!(accent);
    }
    if let Some(name) = req.space_name {
        let name = name.trim();
        if state.config.is_enterprise()
            || name.chars().count() > 24
            || name.chars().any(char::is_control)
        {
            return Err(ApiError::bad_request(
                "invalid_space_name",
                "Invalid personal space name",
            ));
        }
        patch["spaceName"] = json!(name);
    }
    if let Some(enabled) = req.stream_bot_replies {
        patch["streamBotReplies"] = json!(enabled);
    }
    Ok(view(
        merge(&state, &auth.user_id, patch).await?,
        state.config.is_enterprise(),
    ))
}
