//! Spec 014.1 push route endpoints: route status, official push service terms and opt-in,
//! Hub-managed enterprise route, and per-device test push.

use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::{PushProvider, PushRouteMode, SettingsNamespace};
use botseat_core::ids::new_uuid_v7;
use botseat_core::push::{
    PUSH_RELAY_URL_ENV, PUSH_ROUTE_ENTERPRISE_ADMIN, PUSH_ROUTE_MANAGED_BY_ENTERPRISE,
    PushRouteSettings, RelayRegisterRequest, RelayRegisterResponse, RelayTermsInfo,
    is_official_relay_url,
};
use botseat_db::{IdentityRepo, encrypt_secret};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn relay_env_override() -> Option<String> {
    std::env::var(PUSH_RELAY_URL_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

/// Whether this server operator configured their own APNs / FCM credentials.
async fn direct_credentials_configured(state: &AppState) -> ApiResult<bool> {
    let apns = IdentityRepo::new(state.pool.clone())
        .get_setting(SettingsNamespace::Apns)
        .await?
        .is_some();
    Ok(apns || std::env::var("BOTSEAT_FCM_PROJECT_ID").is_ok())
}

/// Effective route plus whether a route was explicitly stored.
async fn load_route(state: &AppState) -> ApiResult<(PushRouteSettings, bool)> {
    let stored = IdentityRepo::new(state.pool.clone())
        .get_setting(SettingsNamespace::PushRoute)
        .await?;
    Ok(match stored {
        Some(s) => (PushRouteSettings::from_value(Some(&s.value)), true),
        None if direct_credentials_configured(state).await? => (
            PushRouteSettings {
                mode: PushRouteMode::Direct,
                ..PushRouteSettings::default()
            },
            false,
        ),
        None => (PushRouteSettings::default(), false),
    })
}

async fn save_route(state: &AppState, route: &PushRouteSettings) -> ApiResult<()> {
    let value = serde_json::to_value(route).unwrap_or_default();
    IdentityRepo::new(state.pool.clone())
        .upsert_setting(SettingsNamespace::PushRoute, &value)
        .await?;
    Ok(())
}

async fn fetch_terms(relay_url: &str) -> ApiResult<RelayTermsInfo> {
    let resp = http_client()
        .get(format!("{relay_url}/v1/terms"))
        .send()
        .await
        .map_err(|e| ApiError::unavailable("relay_unreachable", format!("Push relay: {e}")))?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "relay_unreachable",
            format!("Push relay returned {}", resp.status()),
        ));
    }
    resp.json()
        .await
        .map_err(|e| ApiError::unavailable("relay_unreachable", format!("Push relay: {e}")))
}

/// Register this instance with the relay and store the encrypted credential on `route`.
async fn register_instance(
    state: &AppState,
    relay_url: &str,
    accepted_terms_version: u32,
    route: &mut PushRouteSettings,
) -> ApiResult<()> {
    let resp = http_client()
        .post(format!("{relay_url}/v1/instances"))
        .json(&RelayRegisterRequest {
            accepted_terms_version,
            client: "botseat-server".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
        .send()
        .await
        .map_err(|e| ApiError::unavailable("relay_unreachable", format!("Push relay: {e}")))?;
    let status = resp.status();
    if !status.is_success() {
        let body: Value = resp.json().await.unwrap_or_default();
        let code = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("relay_registration_failed")
            .to_owned();
        return Err(if status.is_client_error() {
            ApiError::conflict(code, "Push relay refused instance registration")
        } else {
            ApiError::unavailable(code, "Push relay registration failed")
        });
    }
    let reg: RelayRegisterResponse = resp
        .json()
        .await
        .map_err(|e| ApiError::unavailable("relay_unreachable", format!("Push relay: {e}")))?;
    let enc = encrypt_secret(&state.config.auth_secret, reg.instance_token.as_bytes())?;
    route.instance_id = Some(reg.instance_id);
    route.instance_token_enc = Some(STANDARD.encode(enc));
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteQuery {
    #[serde(default)]
    pub installation_id: Option<String>,
}

async fn route_view(
    state: &AppState,
    auth: Option<&AuthContext>,
    installation_id: Option<&str>,
) -> ApiResult<Value> {
    let (route, _) = load_route(state).await?;
    let relay_url = route.effective_relay_url(relay_env_override().as_deref());
    let is_enterprise = state.config.is_enterprise();
    let managed = is_enterprise || route.is_managed_by_enterprise();

    let device = match (
        auth,
        installation_id.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(auth), Some(installation_id)) => sqlx::query(
            r#"
            SELECT provider, active, last_delivery_result, last_delivery_at
            FROM push_devices
            WHERE installation_id = $1 AND user_id = $2
            ORDER BY updated_at DESC
            LIMIT 1
            "#,
        )
        .bind(installation_id)
        .bind(&auth.user_id)
        .fetch_optional(&state.pool)
        .await?
        .map(|r| -> Result<Value, sqlx::Error> {
            let provider: String = r.try_get("provider")?;
            let blocked = provider
                .parse::<PushProvider>()
                .map(|p| !route.allows_provider(p))
                .unwrap_or(false);
            Ok(json!({
                "provider": provider,
                "active": r.try_get::<bool, _>("active")?,
                "localOnlyRoute": blocked,
                "lastResult": r.try_get::<Option<String>, _>("last_delivery_result")?,
                "lastAt": r.try_get::<Option<DateTime<Utc>>, _>("last_delivery_at")?,
            }))
        })
        .transpose()?,
        _ => None,
    };

    Ok(json!({
        "mode": route.mode,
        "relayUrl": relay_url,
        "official": is_official_relay_url(&relay_url),
        "relayRegistered": route.instance_token_enc.is_some(),
        "termsAcceptedVersion": route.terms_accepted_version,
        "termsAcceptedAt": route.terms_accepted_at,
        "termsOutdated": route.terms_outdated,
        "canManage": auth.is_some_and(|a| a.is_owner) && !managed,
        "managedByEnterprise": managed,
        "enterpriseRouteConfigured": route.is_managed_by_enterprise(),
        "device": device,
    }))
}

/// Route status embedded in the device registration response.
pub async fn route_status_for(
    state: &AppState,
    auth: &AuthContext,
    installation_id: &str,
) -> ApiResult<Value> {
    route_view(state, Some(auth), Some(installation_id)).await
}

/// `GET /api/notification-route?installationId=`.
pub async fn get_notification_route(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<RouteQuery>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        route_view(&state, Some(&auth), query.installation_id.as_deref()).await?,
    ))
}

/// `GET /api/notification-route/official-terms` — proxies the relay's `GET /v1/terms`.
pub async fn get_official_terms(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
) -> ApiResult<Json<RelayTermsInfo>> {
    let (route, _) = load_route(&state).await?;
    let relay_url = route.effective_relay_url(relay_env_override().as_deref());
    Ok(Json(fetch_terms(&relay_url).await?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutRouteRequest {
    pub mode: PushRouteMode,
    #[serde(default)]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub accepted_terms_version: Option<u32>,
}

/// Apply a route change. `accepted_by` records who accepted the official terms.
async fn apply_route_change(
    state: &AppState,
    req: PutRouteRequest,
    accepted_by: &str,
    managed_by: Option<&str>,
) -> ApiResult<()> {
    let (current, _) = load_route(state).await?;
    let relay_url_input = req
        .relay_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_owned());
    if let Some(url) = relay_url_input.as_deref()
        && !(url.starts_with("https://") || url.starts_with("http://127.0.0.1"))
    {
        return Err(ApiError::bad_request(
            "invalid_relay_url",
            "relayUrl must be an https:// URL",
        ));
    }

    let mut next = PushRouteSettings {
        mode: req.mode,
        relay_url: relay_url_input.clone(),
        managed_by: managed_by.map(str::to_owned),
        ..PushRouteSettings::default()
    };

    if req.mode == PushRouteMode::Relay {
        let effective_url = next.effective_relay_url(relay_env_override().as_deref());
        let same_relay =
            current.effective_relay_url(relay_env_override().as_deref()) == effective_url;
        if is_official_relay_url(&effective_url) {
            let terms = fetch_terms(&effective_url).await?;
            if req.accepted_terms_version != Some(terms.version) {
                return Err(ApiError::conflict(
                    "terms_acceptance_required",
                    "Accept the current BotSeat official push service terms to enable relay delivery",
                )
                .with_details(json!({ "terms": terms })));
            }
        }
        let accepted = req.accepted_terms_version.unwrap_or(1);
        let reconsent = current.terms_accepted_version != Some(accepted) || current.terms_outdated;
        next.terms_accepted_version = Some(accepted);
        if same_relay && current.mode == PushRouteMode::Relay && !reconsent {
            next.terms_accepted_at = current.terms_accepted_at.clone();
            next.terms_accepted_by = current.terms_accepted_by.clone();
            next.instance_id = current.instance_id.clone();
            next.instance_token_enc = current.instance_token_enc.clone();
        } else {
            next.terms_accepted_at = Some(Utc::now().to_rfc3339());
            next.terms_accepted_by = Some(accepted_by.to_owned());
            register_instance(state, &effective_url, accepted, &mut next).await?;
        }
    }

    save_route(state, &next).await?;
    state.wakeup.notify();
    Ok(())
}

/// `PUT /api/notification-route` — server owner switches local-only / official relay / direct.
pub async fn put_notification_route(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PutRouteRequest>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() || load_route(&state).await?.0.is_managed_by_enterprise() {
        return Err(ApiError::forbidden(
            "route_managed_by_enterprise",
            "Push route is managed by the enterprise administrator",
        ));
    }
    if !auth.is_owner {
        return Err(ApiError::forbidden(
            "owner_required",
            "Only the server owner can change the push route",
        ));
    }
    apply_route_change(&state, req, &auth.user_id, None).await?;
    Ok(Json(route_view(&state, Some(&auth), None).await?))
}

/// `GET /api/internal/enterprise/notification-route` (Hub, control token).
pub async fn get_internal_enterprise_route(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    require_enterprise(&state)?;
    Ok(Json(route_view(&state, None, None).await?))
}

/// `PUT /api/internal/enterprise/notification-route` (Hub, control token).
pub async fn put_internal_enterprise_route(
    State(state): State<AppState>,
    Json(req): Json<PutRouteRequest>,
) -> ApiResult<Json<Value>> {
    require_enterprise(&state)?;
    apply_route_change(
        &state,
        req,
        PUSH_ROUTE_ENTERPRISE_ADMIN,
        Some(PUSH_ROUTE_MANAGED_BY_ENTERPRISE),
    )
    .await?;
    Ok(Json(route_view(&state, None, None).await?))
}

/// `DELETE /api/internal/enterprise/notification-route` — back to local-only, unmanaged.
pub async fn delete_internal_enterprise_route(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    require_enterprise(&state)?;
    save_route(&state, &PushRouteSettings::default()).await?;
    Ok(Json(route_view(&state, None, None).await?))
}

fn require_enterprise(state: &AppState) -> ApiResult<()> {
    if state.config.is_enterprise() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "enterprise_only",
            "Enterprise push route is only available on enterprise instances",
        ))
    }
}

/// `POST /api/notification-devices/{installationId}/test` → `202 { outboxId }`.
pub async fn post_test_push(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(installation_id): Path<String>,
) -> ApiResult<Response> {
    let provider: Option<String> = sqlx::query_scalar(
        "SELECT provider FROM push_devices WHERE installation_id = $1 AND user_id = $2 AND active = true",
    )
    .bind(installation_id.trim())
    .bind(&auth.user_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(provider) = provider else {
        return Err(ApiError::not_found(
            "push_device_not_found",
            "Active push device with given installationId not found",
        ));
    };
    let (route, _) = load_route(&state).await?;
    if let Ok(p) = provider.parse::<PushProvider>()
        && !route.allows_provider(p)
    {
        return Err(ApiError::conflict(
            "route_local_only",
            "The server push route does not allow this channel; enable the official push service first",
        ));
    }

    let id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, entity_id, payload, status, attempts, available_at, created_at)
        VALUES ($1, 'push', 'push.notification', NULL, $2, 'pending', 0, now(), now())
        "#,
    )
    .bind(id)
    .bind(json!({
        "userId": auth.user_id,
        "installationId": installation_id.trim(),
        "kind": "test",
        "title": "BotSeat",
        "body": "Test notification / 测试推送",
        "isFinal": true,
        "data": { "kind": "test" },
    }))
    .execute(&state.pool)
    .await?;
    state.wakeup.notify();
    Ok((StatusCode::ACCEPTED, Json(json!({ "outboxId": id }))).into_response())
}
