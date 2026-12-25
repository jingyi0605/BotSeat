//! `GET` / `PATCH /api/v0/time-zone` backed by `system_settings` (`namespace = 'user_time_zone'`).

use axum::Json;
use axum::extract::State;
use botseat_core::enums::SettingsNamespace;
use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_core::routine::{compute_next_cron_naive, validate_cron_schedules};
use botseat_db::{
    EventLogRepo, IdentityRepo, RoutineTimezoneRecalcUpdate, Spec005CalendarRepo,
    Spec005RoutineRepo,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tracing::warn;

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

fn resolve_tz_fields(val: Option<&Value>) -> (Option<String>, Option<String>, String) {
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
    (detected, override_tz, effective)
}

fn format_tz_view(val: Option<&Value>) -> Value {
    let (detected, override_tz, effective) = resolve_tz_fields(val);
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

async fn recalculate_user_tz_routines(pool: &PgPool, next_tz: &str) -> ApiResult<usize> {
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let cal_repo = Spec005CalendarRepo::new(pool.clone());
    let routines = r_repo.list_user_tz_cron_routines().await?;
    if routines.is_empty() {
        return Ok(0);
    }

    let now_local = cal_repo.utc_to_local_naive(Utc::now(), next_tz).await?;
    let mut updates = Vec::with_capacity(routines.len());

    for routine in routines {
        let next_run_at = if routine.enabled {
            let exprs: Vec<String> = routine
                .trigger_config
                .get("schedules")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .or_else(|| routine.cron_expression.clone().map(|c| vec![c]))
                .unwrap_or_default();
            if exprs.is_empty() {
                None
            } else {
                match validate_cron_schedules(&exprs, now_local) {
                    Ok(parsed) => match compute_next_cron_naive(&parsed, now_local) {
                        Some(nl) => match cal_repo.local_naive_to_utc(nl, next_tz).await {
                            Ok(utc) => Some(utc),
                            Err(err) => {
                                warn!(
                                    routine_id = %routine.id,
                                    timezone = %next_tz,
                                    error = %err,
                                    "failed to convert recalculated routine next_run_at to UTC"
                                );
                                routine.next_run_at
                            }
                        },
                        None => None,
                    },
                    Err(err) => {
                        warn!(
                            routine_id = %routine.id,
                            error = %err,
                            "skipping next_run_at recalculation for invalid cron schedule"
                        );
                        routine.next_run_at
                    }
                }
            }
        } else {
            None
        };
        updates.push(RoutineTimezoneRecalcUpdate {
            routine_id: routine.id,
            bot_id: routine.bot_id,
            channel_id: routine.channel_id,
            next_run_at,
        });
    }

    let updated = r_repo
        .apply_user_timezone_recalculation(next_tz, &updates)
        .await?;
    Ok(updated)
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
    let (prev_detected, prev_override, prev_effective) =
        resolve_tz_fields(existing.as_ref().map(|s| &s.value));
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
    let (next_detected, next_override, next_effective) = resolve_tz_fields(Some(&saved.value));

    let effective_changed = next_effective != prev_effective;
    let setting_changed =
        effective_changed || next_detected != prev_detected || next_override != prev_override;

    let recalculated_count = if effective_changed {
        recalculate_user_tz_routines(&state.pool, &next_effective).await?
    } else {
        0
    };

    if setting_changed {
        EventLogRepo::new(state.pool.clone())
            .append(&NewEvent {
                topic: event_topics::SETTINGS_TIME_ZONE_UPDATED.to_owned(),
                entity_id: Some("user_time_zone".to_owned()),
                payload: json!({
                    "detectedTimeZone": next_detected,
                    "overrideTimeZone": next_override,
                    "timeZone": next_effective,
                    "previousTimeZone": prev_effective,
                    "recalculatedRoutineCount": recalculated_count,
                }),
            })
            .await?;
        state.wakeup.notify();
    }

    Ok(Json(format_tz_view(Some(&saved.value))))
}

#[cfg(test)]
mod time_zone_contract_tests {
    use super::*;

    #[test]
    fn mobile_patch_time_zone_contract_deserializes() {
        let req: PatchTimeZoneRequest =
            serde_json::from_str(r#"{"overrideTimeZone":"Asia/Shanghai"}"#)
                .expect("mobile overrideTimeZone JSON must deserialize");
        assert_eq!(
            req.override_time_zone,
            Some(Some("Asia/Shanghai".to_owned()))
        );
        assert_eq!(req.detected_time_zone, None);

        let cleared: PatchTimeZoneRequest = serde_json::from_str(r#"{"overrideTimeZone":null}"#)
            .expect("clearing overrideTimeZone must deserialize");
        assert_eq!(cleared.override_time_zone, Some(None));

        let detected: PatchTimeZoneRequest =
            serde_json::from_str(r#"{"detectedTimeZone":"America/New_York"}"#)
                .expect("detectedTimeZone JSON must deserialize");
        assert_eq!(
            detected.detected_time_zone.as_deref(),
            Some("America/New_York")
        );
        assert_eq!(detected.override_time_zone, None);
    }
}
