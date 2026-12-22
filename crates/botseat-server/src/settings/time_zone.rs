//! `GET` / `PATCH /api/v0/time-zone` backed by `system_settings` (`namespace = 'user_time_zone'`).

use axum::Json;
use axum::extract::State;
use botseat_core::enums::SettingsNamespace;
use botseat_db::IdentityRepo;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchTimeZoneRequest {
    pub detected_time_zone: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub override_time_zone: Option<Option<String>>,
}

fn deserialize_double_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

fn format_tz_view(val: Option<&Value>) -> Value {
    let detected = val
        .and_then(|v| v.get("detectedTimeZone"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let override_tz = val
        .and_then(|v| v.get("overrideTimeZone"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let effective = override_tz
        .clone()
        .or_else(|| detected.clone())
        .unwrap_or_else(|| "UTC".to_owned());

    json!({
        "detectedTimeZone": detected,
        "overrideTimeZone": override_tz,
        "timeZone": effective,
    })
}

async fn validate_iana_tz(pool: &PgPool, raw: &str) -> ApiResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
    {
        return Err(ApiError::bad_request(
            "invalid_time_zone",
            format!("Invalid IANA time zone '{trimmed}'"),
        ));
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name = $1)")
            .bind(trimmed)
            .fetch_one(pool)
            .await?;
    if !exists {
        return Err(ApiError::bad_request(
            "invalid_time_zone",
            format!("Invalid IANA time zone '{trimmed}'"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// `GET /api/v0/time-zone`
pub async fn get_time_zone(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let setting = repo.get_setting(SettingsNamespace::UserTimeZone).await?;
    Ok(Json(format_tz_view(setting.as_ref().map(|s| &s.value))))
}

/// `PATCH /api/v0/time-zone`
pub async fn patch_time_zone(
    State(state): State<AppState>,
    Json(req): Json<PatchTimeZoneRequest>,
) -> ApiResult<Json<Value>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let existing = repo.get_setting(SettingsNamespace::UserTimeZone).await?;
    let mut map = existing
        .and_then(|s| s.value.as_object().cloned())
        .unwrap_or_default();

    if let Some(detected) = req.detected_time_zone {
        let valid = validate_iana_tz(&state.pool, &detected).await?;
        map.insert("detectedTimeZone".to_owned(), Value::String(valid));
    }

    if let Some(override_opt) = req.override_time_zone {
        match override_opt {
            Some(tz) if !tz.trim().is_empty() => {
                let valid = validate_iana_tz(&state.pool, &tz).await?;
                map.insert("overrideTimeZone".to_owned(), Value::String(valid));
            }
            _ => {
                map.insert("overrideTimeZone".to_owned(), Value::Null);
            }
        }
    }

    let val = Value::Object(map);
    let saved = repo
        .upsert_setting(SettingsNamespace::UserTimeZone, &val)
        .await?;
    Ok(Json(format_tz_view(Some(&saved.value))))
}
