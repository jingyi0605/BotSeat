//! HTTP handlers for `FP-036` (Bot & Channel Routines, Revisions, Pause/Resume/Test,
//! Automation Webhooks, Public URL live refresh, and inbound `/api/automation-hooks/*`).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::SpacePolicyGuard;
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, RoutineExecutionKind, RoutineScheduleKind,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::ids::sha256_hex;
use botseat_core::models::AutomationWebhook;
use botseat_core::routine::{
    compute_next_cron_naive, constant_time_eq_bytes, hmac_sha256_bytes, hmac_sha256_hex,
    validate_cron_schedules, validate_interval_seconds, verify_webhook_hmac_sha256,
};
use botseat_db::{
    CreateRoutineInput, Spec005BotRepo, Spec005CalendarRepo, Spec005ChatRepo, Spec005RoutineRepo,
    UpdateRoutineInput,
};
use chrono::{Duration, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::settings::webhooks::resolve_public_webhook_base_url;
use crate::spec005::bots::load_owned_bot;
use crate::state::AppState;

const SUPPORTED_WEBHOOK_SOURCES: &[&str] = &[
    "generic",
    "github",
    "slack",
    "linear",
    "sentry",
    "pagerduty",
    "microsoftTeams",
];

const SLACK_MAX_TIMESTAMP_SKEW_SECS: i64 = 300;

fn generate_random_secret_token() -> ApiResult<String> {
    let mut buf = [0u8; 32];
    SystemRandom::new().fill(&mut buf).map_err(|_| {
        ApiError::custom(
            StatusCode::INTERNAL_SERVER_ERROR,
            "csprng_failed",
            "Failed to generate cryptographically secure random webhook token",
            false,
        )
    })?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn validate_webhook_source_kind(source_kind: &str) -> ApiResult<&str> {
    let trimmed = source_kind.trim();
    if SUPPORTED_WEBHOOK_SOURCES.contains(&trimmed) {
        Ok(trimmed)
    } else {
        Err(ApiError::bad_request(
            "unsupported_webhook_source",
            format!(
                "Unsupported webhook sourceKind '{trimmed}'; supported: {}",
                SUPPORTED_WEBHOOK_SOURCES.join(", ")
            ),
        ))
    }
}

/// Enforce `OwnershipGuard::check_bot_owner` (`ownership_epoch`, frozen/transferred lifecycle)
/// on both bot-owned and channel-owned routines (`P1-11`).
async fn verify_routine_owner(
    state: &AppState,
    auth: &AuthContext,
    routine_id: Uuid,
) -> ApiResult<botseat_core::models::Routine> {
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let routine = repo
        .get_routine(routine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("routine_not_found", "Routine not found"))?;
    if let Some(bid) = routine.bot_id.or(routine.executor_bot_id) {
        let _ = load_owned_bot(state, auth, bid).await?;
    }
    if let Some(cid) = routine.channel_id {
        let chat_repo = Spec005ChatRepo::new(state.pool.clone());
        let _ = chat_repo
            .verify_channel_access(cid, &auth.user_id, auth.actor_ownership_epoch)
            .await?;
    }
    Ok(routine)
}

/// Generate a deterministic non-empty slug for a routine, falling back to `routine-<hex>`
/// when the name contains no ASCII alphanumerics (e.g. Chinese names like "每日新闻早报").
pub fn normalize_routine_slug(raw_name: &str, fallback_seed: Uuid) -> String {
    let ascii = botseat_db::normalize_skill_slug(raw_name);
    if !ascii.is_empty() {
        return ascii;
    }
    let hex = fallback_seed.simple().to_string();
    format!("routine-{}", &hex[..8])
}

/// Ensure a routine slug is unique within `bot_id`'s existing routines.
pub async fn deduplicate_bot_routine_slug(
    repo: &Spec005RoutineRepo,
    bot_id: Option<Uuid>,
    base_slug: &str,
) -> Result<String, ApiError> {
    let Some(bid) = bot_id else {
        return Ok(base_slug.to_owned());
    };
    let existing = repo.list_bot_routines(bid).await?;
    if !existing.iter().any(|r| r.slug == base_slug) {
        return Ok(base_slug.to_owned());
    }
    for n in 2..=999 {
        let candidate = format!("{base_slug}-{n}");
        if !existing.iter().any(|r| r.slug == candidate) {
            return Ok(candidate);
        }
    }
    let suffix = &new_uuid_v7().simple().to_string()[..6];
    Ok(format!("{base_slug}-{suffix}"))
}

/// Check whether a trigger config (single object, `group`, or bare array) contains a webhook trigger.
pub fn trigger_contains_webhook(trigger_cfg: &Value) -> bool {
    if let Some(arr) = trigger_cfg.as_array() {
        return arr.iter().any(trigger_contains_webhook);
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("webhook") {
        return true;
    }
    if trigger_cfg.get("type").and_then(Value::as_str) == Some("group")
        && let Some(listeners) = trigger_cfg.get("listeners").and_then(Value::as_array)
    {
        return listeners.iter().any(trigger_contains_webhook);
    }
    false
}

/// Parsed result of a `schedule` string from `UpdateRoutine`, including an optional
/// pinned IANA timezone extracted from a leading `CRON_TZ=<IANA zone> ` (or `TZ=<IANA zone> `) prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRoutineSchedule {
    pub schedule_kind: RoutineScheduleKind,
    pub cron_expression: Option<String>,
    pub interval_seconds: Option<i32>,
    pub pinned_timezone: Option<String>,
}

/// Strip an optional leading `CRON_TZ=<IANA zone> ` or `TZ=<IANA zone> ` prefix from a schedule string.
fn split_cron_tz_prefix(raw: &str) -> Result<(Option<String>, &str), ApiError> {
    let trimmed = raw.trim();
    let rest_after_key = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("CRON_TZ=") {
        Some(&trimmed[8..])
    } else if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("TZ=") {
        Some(&trimmed[3..])
    } else {
        None
    };
    let Some(after_eq) = rest_after_key else {
        return Ok((None, trimmed));
    };
    let Some(ws_idx) = after_eq.find(char::is_whitespace) else {
        return Err(ApiError::bad_request(
            "invalid_schedule",
            format!(
                "CRON_TZ prefix in '{trimmed}' must be followed by a space and a cron expression (e.g. 'CRON_TZ=Asia/Shanghai 0 8 * * *')"
            ),
        ));
    };
    let tz_token = after_eq[..ws_idx]
        .trim()
        .trim_matches('"')
        .trim_matches('\'');
    let expr_part = after_eq[ws_idx..].trim();
    if tz_token.is_empty() || expr_part.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_schedule",
            format!(
                "Invalid CRON_TZ schedule '{trimmed}' (expected e.g. 'CRON_TZ=Asia/Shanghai 0 8 * * *')"
            ),
        ));
    }
    Ok((Some(tz_token.to_owned()), expr_part))
}

/// Parse a `schedule` string from `UpdateRoutine` into a `ParsedRoutineSchedule`.
/// Supports optional `CRON_TZ=<IANA zone> ` prefix, 5-field cron, `@hourly`, `@daily`, `@weekly`,
/// `@monthly`, and `@every <N><s|m|h|d>`.
/// Rejects one-time fixed ISO dates and guides the caller to `CreateOutcome(kind="scheduled_once")`.
pub fn parse_routine_schedule_str(raw: &str) -> Result<ParsedRoutineSchedule, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_schedule",
            "schedule must not be empty",
        ));
    }
    let (pinned_timezone, expr_trimmed) = split_cron_tz_prefix(trimmed)?;

    // Reject one-time fixed ISO/date timestamps (e.g. 2026-12-25T15:00:00Z or 2026-12-25 15:00)
    if chrono::DateTime::parse_from_rfc3339(expr_trimmed).is_ok()
        || chrono::NaiveDateTime::parse_from_str(expr_trimmed, "%Y-%m-%d %H:%M").is_ok()
        || chrono::NaiveDateTime::parse_from_str(expr_trimmed, "%Y-%m-%d %H:%M:%S").is_ok()
        || chrono::NaiveDate::parse_from_str(expr_trimmed, "%Y-%m-%d").is_ok()
    {
        return Err(ApiError::bad_request(
            "one_time_schedule_not_allowed",
            "One-time fixed-date schedules are not supported by UpdateRoutine. Use CreateOutcome with kind='scheduled_once' and a future RFC3339 scheduledAt instead.",
        ));
    }
    let lower = expr_trimmed.to_lowercase();
    match lower.as_str() {
        "@hourly" => {
            return Ok(ParsedRoutineSchedule {
                schedule_kind: RoutineScheduleKind::Cron,
                cron_expression: Some("0 * * * *".to_owned()),
                interval_seconds: None,
                pinned_timezone,
            });
        }
        "@daily" | "@midnight" => {
            return Ok(ParsedRoutineSchedule {
                schedule_kind: RoutineScheduleKind::Cron,
                cron_expression: Some("0 0 * * *".to_owned()),
                interval_seconds: None,
                pinned_timezone,
            });
        }
        "@weekly" => {
            return Ok(ParsedRoutineSchedule {
                schedule_kind: RoutineScheduleKind::Cron,
                cron_expression: Some("0 0 * * 0".to_owned()),
                interval_seconds: None,
                pinned_timezone,
            });
        }
        "@monthly" => {
            return Ok(ParsedRoutineSchedule {
                schedule_kind: RoutineScheduleKind::Cron,
                cron_expression: Some("0 0 1 * *".to_owned()),
                interval_seconds: None,
                pinned_timezone,
            });
        }
        _ => {}
    }
    if let Some(rest) = lower.strip_prefix("@every") {
        let spec = rest.trim();
        let (num_part, unit) = spec
            .rfind(|c: char| c.is_ascii_digit())
            .map(|idx| (&spec[..=idx], spec[idx + 1..].trim()))
            .ok_or_else(|| {
                ApiError::bad_request(
                    "invalid_interval",
                    format!("Invalid @every interval '{trimmed}' (expected e.g. '@every 30m' or '@every 2h')"),
                )
            })?;
        let amount: i64 = num_part.parse().map_err(|_| {
            ApiError::bad_request(
                "invalid_interval",
                format!("Invalid @every number '{trimmed}'"),
            )
        })?;
        let mult: i64 = match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => 86_400,
            _ => {
                return Err(ApiError::bad_request(
                    "invalid_interval",
                    format!("Unsupported @every unit '{unit}' in '{trimmed}'"),
                ));
            }
        };
        let secs = i32::try_from(amount.saturating_mul(mult)).unwrap_or(i32::MAX);
        let validated = validate_interval_seconds(secs)?;
        return Ok(ParsedRoutineSchedule {
            schedule_kind: RoutineScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(validated),
            pinned_timezone,
        });
    }
    Ok(ParsedRoutineSchedule {
        schedule_kind: RoutineScheduleKind::Cron,
        cron_expression: Some(expr_trimmed.to_owned()),
        interval_seconds: None,
        pinned_timezone,
    })
}

/// Recompute the next future run timestamp (`> now`) for an existing routine (used on resume/update).
pub async fn recompute_routine_next_run_at(
    pool: &sqlx::PgPool,
    user_id: &str,
    routine: &botseat_core::models::Routine,
) -> Result<Option<chrono::DateTime<Utc>>, ApiError> {
    match routine.schedule_kind {
        RoutineScheduleKind::Cron => {
            let cal_repo = Spec005CalendarRepo::new(pool.clone());
            let tz = match routine
                .timezone
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(t) => t.to_owned(),
                None => cal_repo.effective_owner_time_zone(user_id).await?,
            };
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
                return Ok(None);
            }
            let now_local = cal_repo.utc_to_local_naive(Utc::now(), &tz).await?;
            let parsed = validate_cron_schedules(&exprs, now_local)?;
            let next_local = compute_next_cron_naive(&parsed, now_local);
            match next_local {
                Some(nl) => Ok(Some(cal_repo.local_naive_to_utc(nl, &tz).await?)),
                None => Ok(None),
            }
        }
        RoutineScheduleKind::Interval => {
            let secs = validate_interval_seconds(routine.interval_seconds.unwrap_or(300))?;
            Ok(Some(Utc::now() + Duration::seconds(i64::from(secs))))
        }
        RoutineScheduleKind::Event => Ok(None),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRoutineRequest {
    pub slug: Option<String>,
    pub name: String,
    pub prompt: String,
    pub schedule_kind: String,
    pub cron_expression: Option<String>,
    #[serde(alias = "cronExpressions")]
    pub schedules: Option<Vec<String>>,
    pub interval_seconds: Option<i32>,
    pub timezone_mode: Option<String>,
    pub timezone: Option<String>,
    pub trigger_config: Option<Value>,
    pub model: Option<Value>,
    pub enabled: Option<bool>,
}

async fn create_routine_common(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Option<Uuid>,
    channel_id: Option<Uuid>,
    req: CreateRoutineRequest,
) -> ApiResult<Response> {
    if req.name.trim().is_empty() || req.prompt.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Routine name and prompt are required",
        ));
    }

    // Enterprise space strictly forbids custom routine model overrides (`403 enterprise_model_managed_by_hub`)
    if req.model.is_some()
        || req
            .trigger_config
            .as_ref()
            .and_then(|v| v.get("model"))
            .is_some()
    {
        SpacePolicyGuard::check_model_config_write(&auth.space_context())?;
    }

    let schedule_kind: RoutineScheduleKind = req.schedule_kind.parse()?;
    let active_routine_count: u32 = if state.config.is_enterprise() {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM routines WHERE owner_user_id = $1 AND enabled = true",
        )
        .bind(&auth.user_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
        u32::try_from(cnt.max(0)).unwrap_or(u32::MAX)
    } else {
        0
    };
    let requested_cron_count: u32 = if schedule_kind == RoutineScheduleKind::Cron {
        req.schedules
            .as_ref()
            .map(|v| u32::try_from(v.len()).unwrap_or(u32::MAX))
            .unwrap_or_else(|| u32::from(req.cron_expression.is_some()))
    } else {
        0
    };
    let requested_interval_secs: Option<u32> = if schedule_kind == RoutineScheduleKind::Interval {
        req.interval_seconds
            .and_then(|s| u32::try_from(s.max(0)).ok())
    } else {
        None
    };
    state.enterprise_policy.check_automation(
        state.config.is_enterprise(),
        botseat_core::enterprise::AutomationOp::CreateOrEnableRoutine {
            schedule_kind: req.schedule_kind.as_str(),
            current_active_count: active_routine_count,
            cron_count: requested_cron_count,
            interval_seconds: requested_interval_secs,
        },
    )?;
    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let owner_tz = cal_repo.effective_owner_time_zone(&auth.user_id).await?;
    let effective_tz = match req
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(tz) => {
            if !cal_repo.validate_iana_timezone(tz).await? {
                return Err(ApiError::bad_request(
                    "invalid_time_zone",
                    format!("Invalid IANA timezone '{tz}'"),
                ));
            }
            tz.to_owned()
        }
        None => owner_tz,
    };

    let mut trigger_config = req.trigger_config.unwrap_or_else(|| json!({}));
    if let Some(m) = req.model
        && let Some(obj) = trigger_config.as_object_mut()
    {
        obj.insert("model".to_owned(), m);
    }
    let (cron_expr, interval_secs, next_run_at) = match schedule_kind {
        RoutineScheduleKind::Cron => {
            let exprs: Vec<String> = if let Some(list) = req.schedules {
                list
            } else if let Some(single) = req.cron_expression.clone() {
                vec![single]
            } else {
                return Err(ApiError::bad_request(
                    "invalid_cron_schedules",
                    "Cron routine requires cronExpression or schedules",
                ));
            };
            let now_local = cal_repo
                .utc_to_local_naive(Utc::now(), &effective_tz)
                .await?;
            let parsed = validate_cron_schedules(&exprs, now_local)?;
            let next_local = compute_next_cron_naive(&parsed, now_local);
            let next_utc = match next_local {
                Some(nl) => Some(cal_repo.local_naive_to_utc(nl, &effective_tz).await?),
                None => None,
            };
            if let Some(obj) = trigger_config.as_object_mut() {
                obj.insert("schedules".to_owned(), json!(exprs));
            }
            (Some(exprs[0].clone()), None, next_utc)
        }
        RoutineScheduleKind::Interval => {
            let secs = validate_interval_seconds(req.interval_seconds.unwrap_or(0))?;
            (
                None,
                Some(secs),
                Some(Utc::now() + Duration::seconds(i64::from(secs))),
            )
        }
        RoutineScheduleKind::Event => {
            botseat_core::plugin_triggers::validate_routine_trigger_value(&trigger_config)?;
            (None, None, None)
        }
    };

    let base_slug = req
        .slug
        .filter(|s| !s.trim().is_empty())
        .map(|s| normalize_routine_slug(&s, new_uuid_v7()))
        .unwrap_or_else(|| normalize_routine_slug(&req.name, new_uuid_v7()));

    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let slug = deduplicate_bot_routine_slug(&r_repo, bot_id, &base_slug).await?;
    let routine = r_repo
        .create_routine(&CreateRoutineInput {
            bot_id,
            channel_id,
            executor_bot_id: bot_id,
            slug,
            name: req.name.trim().to_owned(),
            prompt: req.prompt,
            schedule_kind,
            cron_expression: cron_expr,
            interval_seconds: interval_secs,
            timezone_mode: req.timezone_mode.unwrap_or_else(|| "user".to_owned()),
            timezone: Some(effective_tz),
            trigger_config: trigger_config.clone(),
            enabled: req.enabled.unwrap_or(true),
            next_run_at,
        })
        .await?;

    // If generic `{ "type": "webhook" }` event trigger (single or inside group/array), auto-provision Bearer webhook
    let mut webhook_id = None;
    if schedule_kind == RoutineScheduleKind::Event && trigger_contains_webhook(&trigger_config) {
        let raw_token = generate_random_secret_token()?;
        let source_kind = validate_webhook_source_kind(
            trigger_config
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("generic"),
        )?;
        let wh = r_repo
            .create_webhook(
                &state.config.auth_secret,
                &auth.user_id,
                source_kind,
                &routine.name,
                routine.id,
                &raw_token,
                None,
            )
            .await?;
        webhook_id = Some(wh.id);
    }

    state.wakeup.notify();
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "routine": routine,
            "webhookId": webhook_id,
        })),
    )
        .into_response())
}

pub async fn list_bot_routines(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let routines = repo.list_bot_routines(bot_id).await?;
    Ok(Json(json!({ "routines": routines })))
}

pub async fn create_bot_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<CreateRoutineRequest>,
) -> ApiResult<Response> {
    let _ = load_owned_bot(&state, &auth, bot_id).await?;
    create_routine_common(&state, &auth, Some(bot_id), None, req).await
}

pub async fn list_channel_routines(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let routines = repo.list_channel_routines(channel_id).await?;
    Ok(Json(json!({ "routines": routines })))
}

pub async fn create_channel_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<CreateRoutineRequest>,
) -> ApiResult<Response> {
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let _ = chat_repo
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    create_routine_common(&state, &auth, None, Some(channel_id), req).await
}

pub async fn get_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let routine = verify_routine_owner(&state, &auth, routine_id).await?;
    Ok(Json(json!({ "routine": routine })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchRoutineRequest {
    pub expected_revision: Option<i32>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule_kind: Option<String>,
    pub cron_expression: Option<String>,
    #[serde(alias = "cronExpressions")]
    pub schedules: Option<Vec<String>>,
    pub interval_seconds: Option<i32>,
    pub timezone: Option<String>,
    pub trigger_config: Option<Value>,
    pub model: Option<Value>,
    pub enabled: Option<bool>,
}

pub async fn patch_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
    Json(req): Json<PatchRoutineRequest>,
) -> ApiResult<Json<Value>> {
    let existing = verify_routine_owner(&state, &auth, routine_id).await?;
    let project_meta = crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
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
    if req.model.is_some()
        || req
            .trigger_config
            .as_ref()
            .and_then(|v| v.get("model"))
            .is_some()
    {
        SpacePolicyGuard::check_model_config_write(&auth.space_context())?;
    }

    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let owner_tz = cal_repo.effective_owner_time_zone(&auth.user_id).await?;

    let validated_tz = match req
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(tz) => {
            if !cal_repo.validate_iana_timezone(tz).await? {
                return Err(ApiError::bad_request(
                    "invalid_time_zone",
                    format!("Invalid IANA timezone '{tz}'"),
                ));
            }
            Some(tz.to_owned())
        }
        None => None,
    };
    let effective_tz = validated_tz
        .clone()
        .or_else(|| existing.timezone.clone())
        .unwrap_or(owner_tz);

    let new_schedule_kind = match req.schedule_kind.as_deref() {
        Some(sk) => {
            let parsed = sk.parse::<RoutineScheduleKind>()?;
            if project_meta.is_some() && parsed == RoutineScheduleKind::Event {
                return Err(ApiError::bad_request(
                    "invalid_schedule_kind",
                    "Project schedules only support 'cron' or 'interval' schedule kinds",
                ));
            }
            Some(parsed)
        }
        None => None,
    };
    let effective_kind = new_schedule_kind.unwrap_or(existing.schedule_kind);

    let mut merged_trigger_cfg = existing.trigger_config.clone();
    let mut trigger_cfg_changed = false;
    if let Some(incoming_cfg) = req.trigger_config {
        if let (Some(base), Some(inc)) =
            (merged_trigger_cfg.as_object_mut(), incoming_cfg.as_object())
        {
            for (k, v) in inc {
                base.insert(k.clone(), v.clone());
            }
        } else {
            merged_trigger_cfg = incoming_cfg;
        }
        trigger_cfg_changed = true;
    }
    if let Some(ref meta) = project_meta
        && let Some(obj) = merged_trigger_cfg.as_object_mut()
    {
        obj.insert(
            "projectId".to_owned(),
            Value::String(meta.project_id.clone()),
        );
        if let Some(ref sid) = meta.seat_id {
            obj.insert("seatId".to_owned(), Value::String(sid.clone()));
        }
        obj.insert("hubSynced".to_owned(), Value::Bool(false));
        trigger_cfg_changed = true;
    }
    if let Some(m) = req.model {
        if let Some(obj) = merged_trigger_cfg.as_object_mut() {
            obj.insert("model".to_owned(), m);
        }
        trigger_cfg_changed = true;
    }

    let schedule_changed = new_schedule_kind.is_some()
        || req.schedules.is_some()
        || req.cron_expression.is_some()
        || req.interval_seconds.is_some()
        || validated_tz.is_some();

    let mut patch_cron: Option<Option<String>> = None;
    let mut patch_interval: Option<Option<i32>> = None;
    let mut patch_next_run: Option<Option<chrono::DateTime<Utc>>> = None;

    if schedule_changed {
        match effective_kind {
            RoutineScheduleKind::Cron => {
                let exprs: Vec<String> = if let Some(list) = req.schedules {
                    list
                } else if let Some(single) = req.cron_expression {
                    vec![single]
                } else {
                    let mut existing_exprs: Vec<String> = merged_trigger_cfg
                        .get("schedules")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    if existing_exprs.is_empty()
                        && let Some(ref single) = existing.cron_expression
                    {
                        existing_exprs.push(single.clone());
                    }
                    existing_exprs
                };
                if exprs.is_empty() {
                    return Err(ApiError::bad_request(
                        "invalid_cron_schedules",
                        "Cron routine requires cronExpression or schedules",
                    ));
                }
                let now_local = cal_repo
                    .utc_to_local_naive(Utc::now(), &effective_tz)
                    .await?;
                let parsed = validate_cron_schedules(&exprs, now_local)?;
                let next_utc = match compute_next_cron_naive(&parsed, now_local) {
                    Some(nl) => Some(cal_repo.local_naive_to_utc(nl, &effective_tz).await?),
                    None => None,
                };
                if let Some(obj) = merged_trigger_cfg.as_object_mut() {
                    obj.insert("schedules".to_owned(), json!(exprs));
                }
                trigger_cfg_changed = true;
                patch_cron = Some(Some(exprs[0].clone()));
                patch_interval = Some(None);
                patch_next_run = Some(next_utc);
            }
            RoutineScheduleKind::Interval => {
                let secs = validate_interval_seconds(
                    req.interval_seconds
                        .or(existing.interval_seconds)
                        .unwrap_or(0),
                )?;
                patch_cron = Some(None);
                patch_interval = Some(Some(secs));
                patch_next_run = Some(Some(Utc::now() + Duration::seconds(i64::from(secs))));
            }
            RoutineScheduleKind::Event => {
                patch_cron = Some(None);
                patch_interval = Some(None);
                patch_next_run = Some(None);
            }
        }
    }

    if effective_kind == RoutineScheduleKind::Event && trigger_cfg_changed {
        botseat_core::plugin_triggers::validate_routine_trigger_value(&merged_trigger_cfg)?;
    }

    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut updated = repo
        .update_routine(
            routine_id,
            &UpdateRoutineInput {
                expected_revision: req.expected_revision,
                name: req.name,
                prompt: req.prompt,
                schedule_kind: new_schedule_kind,
                cron_expression: patch_cron,
                interval_seconds: patch_interval,
                timezone: validated_tz.map(Some),
                trigger_config: if trigger_cfg_changed {
                    Some(merged_trigger_cfg)
                } else {
                    None
                },
                enabled: req.enabled,
                next_run_at: patch_next_run,
                ..Default::default()
            },
        )
        .await?
        .ok_or_else(|| ApiError::not_found("routine_not_found", "Routine not found"))?;
    if let Some(ref meta) = project_meta {
        let hub_synced =
            crate::enterprise::project_schedules::sync_project_routine_after_local_update(
                &state,
                &auth.user_id,
                &mut updated,
                meta,
            )
            .await?;
        state.wakeup.notify();
        return Ok(Json(json!({ "routine": updated, "hubSynced": hub_synced })));
    }
    state.wakeup.notify();
    Ok(Json(json!({ "routine": updated })))
}

pub async fn delete_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let existing = verify_routine_owner(&state, &auth, routine_id).await?;
    if let Some(meta) = crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
        &existing.trigger_config,
    ) {
        let (hub_synced, pending_delete) =
            crate::enterprise::project_schedules::delete_project_routine_with_hub_sync(
                &state,
                &auth.user_id,
                &existing,
                &meta,
            )
            .await?;
        state.wakeup.notify();
        return Ok(Json(json!({
            "ok": true,
            "routineId": routine_id,
            "hubSynced": hub_synced,
            "pendingDelete": pending_delete,
        })));
    }
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let _ = repo.delete_routine(routine_id).await?;
    state.wakeup.notify();
    Ok(Json(json!({ "ok": true, "routineId": routine_id })))
}

pub async fn pause_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let existing = verify_routine_owner(&state, &auth, routine_id).await?;
    let project_meta = crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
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
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut updated = repo
        .set_routine_enabled(routine_id, false)
        .await?
        .ok_or_else(|| ApiError::not_found("routine_not_found", "Routine not found"))?;
    if let Some(ref meta) = project_meta {
        let hub_synced =
            crate::enterprise::project_schedules::sync_project_routine_after_local_update(
                &state,
                &auth.user_id,
                &mut updated,
                meta,
            )
            .await?;
        state.wakeup.notify();
        return Ok(Json(json!({ "routine": updated, "hubSynced": hub_synced })));
    }
    state.wakeup.notify();
    Ok(Json(json!({ "routine": updated })))
}

pub async fn resume_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let existing = verify_routine_owner(&state, &auth, routine_id).await?;
    let project_meta = crate::enterprise::project_schedules::parse_project_routine_trigger_meta(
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
    // Spec 017: re-validate `automation.*` policy before resuming a paused routine.
    if state.config.is_enterprise() && !existing.enabled {
        let active_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM routines WHERE owner_user_id = $1 AND enabled = true",
        )
        .bind(&auth.user_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
        let cron_cnt = existing
            .trigger_config
            .get("schedules")
            .and_then(Value::as_array)
            .map(|a| u32::try_from(a.len()).unwrap_or(u32::MAX))
            .unwrap_or_else(|| u32::from(existing.cron_expression.is_some()));
        let interval_s = existing
            .interval_seconds
            .and_then(|s| u32::try_from(s.max(0)).ok());
        state.enterprise_policy.check_automation(
            true,
            botseat_core::enterprise::AutomationOp::CreateOrEnableRoutine {
                schedule_kind: existing.schedule_kind.as_str(),
                current_active_count: u32::try_from(active_cnt.max(0)).unwrap_or(u32::MAX),
                cron_count: cron_cnt,
                interval_seconds: interval_s,
            },
        )?;
    }
    let next_run = recompute_routine_next_run_at(&state.pool, &auth.user_id, &existing).await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut updated = repo
        .set_routine_enabled_with_next_run(routine_id, true, Some(next_run))
        .await?
        .ok_or_else(|| ApiError::not_found("routine_not_found", "Routine not found"))?;
    if let Some(ref meta) = project_meta {
        let hub_synced =
            crate::enterprise::project_schedules::sync_project_routine_after_local_update(
                &state,
                &auth.user_id,
                &mut updated,
                meta,
            )
            .await?;
        state.wakeup.notify();
        return Ok(Json(json!({ "routine": updated, "hubSynced": hub_synced })));
    }
    state.wakeup.notify();
    Ok(Json(json!({ "routine": updated })))
}

pub async fn test_routine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = verify_routine_owner(&state, &auth, routine_id).await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let exec = repo
        .trigger_routine_execution(
            routine_id,
            RoutineExecutionKind::Test,
            None,
            Some(Utc::now()),
            None,
        )
        .await?;
    state.wakeup.notify();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "execution": exec,
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
pub struct ExecutionsQuery {
    pub limit: Option<i64>,
}

pub async fn list_routine_executions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
    Query(q): Query<ExecutionsQuery>,
) -> ApiResult<Json<Value>> {
    let _ = verify_routine_owner(&state, &auth, routine_id).await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let executions = repo
        .list_executions(routine_id, q.limit.unwrap_or(20))
        .await?;
    Ok(Json(json!({ "executions": executions })))
}

/// `GET /api/v0/routines/:id/webhook` — dedicated owner-only endpoint showing live callback URL
/// (reflecting updated public URL without restart!) and `Authorization: Bearer <key>` header.
pub async fn get_routine_webhook(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(routine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let _ = verify_routine_owner(&state, &auth, routine_id).await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let wh = repo
        .get_webhook_for_routine(routine_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "routine_webhook_not_found",
                "Routine does not have an associated webhook",
            )
        })?;
    let base_url = resolve_public_webhook_base_url(&state).await?;
    let callback_url = format!("{base_url}/api/v0/automation-hooks/{}", wh.id);
    let bearer_key = Spec005RoutineRepo::decrypt_webhook_secret(&state.config.auth_secret, &wh)?;
    Ok(Json(json!({
        "webhookId": wh.id,
        "routineId": wh.routine_id,
        "sourceKind": wh.source_kind,
        "callbackUrl": callback_url,
        "legacyCallbackUrl": format!("{base_url}/api/automation-hooks/{}", wh.id),
        "authorizationHeader": bearer_key.as_ref().map(|k| format!("Bearer {k}")),
        "bearerToken": bearer_key,
        "enabled": wh.enabled,
        "lastTriggeredAt": wh.last_triggered_at,
    })))
}

// ----------------------------------------------------------------------------
// Server-Settings Automation Webhooks & Public URL (`FP-036`)
// ----------------------------------------------------------------------------

pub async fn list_automation_webhooks(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let base_url = resolve_public_webhook_base_url(&state).await?;
    let hooks = repo.list_webhooks(&auth.user_id).await?;
    let views: Vec<Value> = hooks
        .into_iter()
        .map(|wh| {
            json!({
                "id": wh.id,
                "sourceKind": wh.source_kind,
                "name": wh.name,
                "routineId": wh.routine_id,
                "callbackUrl": format!("{base_url}/api/v0/automation-hooks/{}", wh.id),
                "enabled": wh.enabled,
                "lastTriggeredAt": wh.last_triggered_at,
                "createdAt": wh.created_at,
            })
        })
        .collect();
    Ok(Json(json!({ "webhooks": views })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAutomationWebhookRequest {
    pub source_kind: Option<String>,
    pub name: String,
    pub routine_id: Uuid,
    pub secret: Option<String>,
}

pub async fn create_automation_webhook(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateAutomationWebhookRequest>,
) -> ApiResult<Response> {
    let _ = verify_routine_owner(&state, &auth, req.routine_id).await?;
    let source_kind =
        validate_webhook_source_kind(req.source_kind.as_deref().unwrap_or("generic"))?.to_owned();
    state.enterprise_policy.check_automation(
        state.config.is_enterprise(),
        botseat_core::enterprise::AutomationOp::InboundWebhook {
            source: &source_kind,
        },
    )?;
    let raw_secret = match req.secret.filter(|s| !s.trim().is_empty()) {
        Some(s) => s,
        None => generate_random_secret_token()?,
    };
    let base_url = resolve_public_webhook_base_url(&state).await?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let wh = repo
        .create_webhook(
            &state.config.auth_secret,
            &auth.user_id,
            &source_kind,
            &req.name,
            req.routine_id,
            &raw_secret,
            None,
        )
        .await?;
    let callback_url = format!("{base_url}/api/v0/automation-hooks/{}", wh.id);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "webhook": {
                "id": wh.id,
                "sourceKind": wh.source_kind,
                "name": wh.name,
                "routineId": wh.routine_id,
                "callbackUrl": callback_url,
                "enabled": wh.enabled,
            },
            "secret": raw_secret,
        })),
    )
        .into_response())
}

pub async fn delete_automation_webhook(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(webhook_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    if !repo.delete_webhook(webhook_id, &auth.user_id).await? {
        return Err(ApiError::not_found(
            "webhook_not_found",
            "Webhook not found",
        ));
    }
    Ok(Json(json!({ "ok": true, "id": webhook_id })))
}

pub async fn connect_automation_webhook(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(webhook_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let wh = repo
        .get_webhook(webhook_id)
        .await?
        .filter(|w| w.owner_user_id == auth.user_id)
        .ok_or_else(|| ApiError::not_found("webhook_not_found", "Webhook not found"))?;
    let base_url = resolve_public_webhook_base_url(&state).await?;
    Ok(Json(json!({
        "ok": true,
        "webhookId": wh.id,
        "callbackUrl": format!("{base_url}/api/v0/automation-hooks/{}", wh.id),
    })))
}

// ----------------------------------------------------------------------------
// Inbound Webhook Receiver (`POST /api/v0/automation-hooks/:id` & `/api/automation-hooks/*`)
// ----------------------------------------------------------------------------

pub async fn post_inbound_automation_hook(
    State(state): State<AppState>,
    Path(webhook_id_str): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    handle_inbound_hook_inner(&state, &webhook_id_str, &headers, &body).await
}

pub async fn post_inbound_automation_hook_subpath(
    State(state): State<AppState>,
    Path((webhook_id_str, _rest)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    handle_inbound_hook_inner(&state, &webhook_id_str, &headers, &body).await
}

fn verify_bearer_token(wh: &AutomationWebhook, headers: &HeaderMap) -> bool {
    let Some(auth_hdr) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(token) = auth_hdr
        .strip_prefix("Bearer ")
        .or_else(|| auth_hdr.strip_prefix("bearer "))
    else {
        return false;
    };
    let presented_hash = sha256_hex(token.trim().as_bytes());
    constant_time_eq_bytes(presented_hash.as_bytes(), wh.token_hash.as_bytes())
}

/// Platform-dispatched raw-byte webhook authentication (`P1-7`).
/// Always runs BEFORE JSON body parsing so unauthenticated requests never leak existence via 400.
fn verify_platform_webhook_auth(
    wh: &AutomationWebhook,
    secret_opt: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> ApiResult<bool> {
    match wh.source_kind.as_str() {
        "generic" => {
            if verify_bearer_token(wh, headers) {
                return Ok(true);
            }
            if let (Some(sig), Some(secret)) = (
                headers
                    .get("x-webhook-signature")
                    .and_then(|v| v.to_str().ok()),
                secret_opt,
            ) {
                return Ok(verify_webhook_hmac_sha256(secret.as_bytes(), raw_body, sig));
            }
            Ok(false)
        }
        "github" => {
            let Some(sig) = headers
                .get("x-hub-signature-256")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(false);
            };
            let Some(secret) = secret_opt else {
                return Ok(false);
            };
            if !sig.trim().starts_with("sha256=") {
                return Ok(false);
            }
            Ok(verify_webhook_hmac_sha256(secret.as_bytes(), raw_body, sig))
        }
        "slack" => {
            let Some(ts_str) = headers
                .get("x-slack-request-timestamp")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(false);
            };
            let Ok(ts) = ts_str.trim().parse::<i64>() else {
                return Ok(false);
            };
            if (Utc::now().timestamp() - ts).abs() > SLACK_MAX_TIMESTAMP_SKEW_SECS {
                return Ok(false);
            }
            let Some(sig) = headers
                .get("x-slack-signature")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(false);
            };
            let Some(provided_hex) = sig.trim().strip_prefix("v0=") else {
                return Ok(false);
            };
            let Some(secret) = secret_opt else {
                return Ok(false);
            };
            let mut basestring = Vec::with_capacity(3 + ts_str.trim().len() + 1 + raw_body.len());
            basestring.extend_from_slice(b"v0:");
            basestring.extend_from_slice(ts_str.trim().as_bytes());
            basestring.push(b':');
            basestring.extend_from_slice(raw_body);
            let expected = hmac_sha256_hex(secret.as_bytes(), &basestring);
            Ok(constant_time_eq_bytes(
                expected.as_bytes(),
                provided_hex.to_ascii_lowercase().as_bytes(),
            ))
        }
        "linear" => {
            let Some(sig) = headers
                .get("linear-signature")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(false);
            };
            let Some(secret) = secret_opt else {
                return Ok(false);
            };
            Ok(verify_webhook_hmac_sha256(secret.as_bytes(), raw_body, sig))
        }
        "sentry" => {
            let Some(sig) = headers
                .get("sentry-hook-signature")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(false);
            };
            let Some(secret) = secret_opt else {
                return Ok(false);
            };
            Ok(verify_webhook_hmac_sha256(secret.as_bytes(), raw_body, sig))
        }
        "pagerduty" => {
            let Some(sig_hdr) = headers
                .get("x-pagerduty-signature")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(false);
            };
            let Some(secret) = secret_opt else {
                return Ok(false);
            };
            let expected = hmac_sha256_hex(secret.as_bytes(), raw_body);
            for part in sig_hdr.split(',') {
                if let Some(hex_part) = part.trim().strip_prefix("v1=")
                    && constant_time_eq_bytes(
                        expected.as_bytes(),
                        hex_part.to_ascii_lowercase().as_bytes(),
                    )
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        "microsoftTeams" => {
            if let Some(auth_hdr) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
                if let Some(hmac_b64) = auth_hdr
                    .strip_prefix("HMAC ")
                    .or_else(|| auth_hdr.strip_prefix("hmac "))
                {
                    let Some(secret) = secret_opt else {
                        return Ok(false);
                    };
                    let expected_b64 =
                        STANDARD.encode(hmac_sha256_bytes(secret.as_bytes(), raw_body));
                    return Ok(constant_time_eq_bytes(
                        expected_b64.as_bytes(),
                        hmac_b64.trim().as_bytes(),
                    ));
                }
                if verify_bearer_token(wh, headers) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        other => Err(ApiError::forbidden(
            "unsupported_webhook_source",
            format!("Webhook platform '{other}' is not supported"),
        )),
    }
}

async fn handle_inbound_hook_inner(
    state: &AppState,
    webhook_id_str: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> ApiResult<Response> {
    let webhook_id = Uuid::parse_str(webhook_id_str.trim())
        .map_err(|_| ApiError::not_found("webhook_not_found", "Automation webhook not found"))?;
    let repo = Spec005RoutineRepo::new(state.pool.clone());
    let wh = repo
        .get_webhook(webhook_id)
        .await?
        .filter(|w| w.enabled)
        .ok_or_else(|| ApiError::not_found("webhook_not_found", "Automation webhook not found"))?;

    // Spec 017: enforce `automation.allow_inbound_webhooks` & `allowed_webhook_sources` at trigger time.
    state.enterprise_policy.check_automation(
        state.config.is_enterprise(),
        botseat_core::enterprise::AutomationOp::InboundWebhook {
            source: &wh.source_kind,
        },
    )?;

    // Step 1 (P1-7): Authenticate against RAW body bytes strictly by `source_kind` BEFORE parsing JSON!
    let secret_opt = Spec005RoutineRepo::decrypt_webhook_secret(&state.config.auth_secret, &wh)
        .ok()
        .flatten();
    let authorized = verify_platform_webhook_auth(&wh, secret_opt.as_deref(), headers, body)?;
    if !authorized {
        return Err(ApiError::unauthorized(
            "webhook_unauthorized",
            "Invalid webhook credentials or platform signature",
        ));
    }

    // Step 2 (P1-6): Verify target routine is enabled and its bound bot is active/unfrozen/untransferred
    let routine = repo
        .get_routine(wh.routine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("routine_not_found", "Routine not found"))?;
    if !routine.enabled {
        return Err(ApiError::conflict(
            "routine_paused",
            "Target routine is paused and does not accept inbound webhooks",
        ));
    }
    if let Some(bid) = routine.bot_id.or(routine.executor_bot_id) {
        let bot_repo = Spec005BotRepo::new(state.pool.clone());
        if let Some(bot) = bot_repo.get_bot(bid).await?
            && (bot.status != BotStatus::Active
                || bot.enterprise_lifecycle != EnterpriseLifecycle::Active)
        {
            return Err(ApiError::conflict(
                "routine_bot_inactive",
                "Target routine's bot is archived, frozen, or transferred",
            ));
        }
    }

    // Step 3: Parse JSON body ONLY AFTER authentication & routine state check succeed
    let payload: Value = serde_json::from_slice(body).map_err(|_| {
        ApiError::bad_request(
            "invalid_json",
            "Inbound automation webhook requires valid JSON body",
        )
    })?;

    // Dispatch EXCLUSIVELY to `wh.routine_id` (`Spec 005` §11.3)
    let delivery_id = headers
        .get("x-github-delivery")
        .or_else(|| headers.get("x-request-id"))
        .or_else(|| headers.get("x-webhook-delivery"))
        .and_then(|v| v.to_str().ok())
        .map(|s| format!("webhook:{}:{}", wh.id, s.trim()));

    let exec = repo
        .trigger_routine_execution(
            wh.routine_id,
            RoutineExecutionKind::Scheduled,
            delivery_id.as_deref(),
            Some(Utc::now()),
            Some(payload),
        )
        .await?;
    repo.touch_webhook_triggered(wh.id).await?;
    state.wakeup.notify();

    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "routineId": wh.routine_id,
            "deduplicated": exec.is_none(),
            "executionId": exec.map(|e| e.id),
        })),
    )
        .into_response())
}
