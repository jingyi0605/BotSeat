//! Auth HTTP endpoints: `GET /api/auth/config`, `POST /api/auth/login`, `POST /api/auth/sign-out`,
//! plus explicit 404 blocking for forbidden public registration / password-reset paths.

use std::net::SocketAddr;

use axum::Json;
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::{
    ENTERPRISE_EXIT_NOTICE_CAPABILITY, MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES, SpacePolicyState,
};
use botseat_db::IdentityRepo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::origin::{extract_client_ip, validate_login_origin};
use crate::auth::session::{
    build_clear_session_cookie, build_session_cookie, extract_session_token, issue_local_session,
    revoke_session_cascade, verify_and_slide_session,
};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    pub ok: bool,
    pub token: String,
    pub user: Value,
}

/// `GET /api/auth/config` (unauthenticated).
pub async fn auth_config(State(state): State<AppState>) -> Json<Value> {
    let cfg = &state.config;
    let space = if cfg.is_enterprise() {
        json!({
            "spaceKind": "enterprise",
            "enterpriseId": cfg.space_env.enterprise_id,
            "enterpriseName": cfg.space_env.enterprise_name,
        })
    } else {
        json!({
            "spaceKind": "personal",
        })
    };

    let mut body = json!({
        "mode": cfg.effective_auth_mode().as_str(),
        "serverKind": cfg.space_env.server_kind.as_str(),
        "space": space,
    });

    if cfg.is_enterprise() {
        let mut mandatory: Vec<String> = MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        if matches!(
            cfg.enterprise_policy_state,
            SpacePolicyState::RestrictedExpired | SpacePolicyState::Exiting
        ) {
            mandatory.push(ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned());
        }
        for cap in &cfg.extra_mandatory_client_capabilities {
            if !mandatory.contains(cap) {
                mandatory.push(cap.clone());
            }
        }
        body["compatibility"] = json!({
            "mandatoryClientCapabilities": mandatory,
            "mandatoryInstanceCapabilities": cfg.instance_capabilities(),
            "policyState": cfg.enterprise_policy_state.as_str(),
        });
    }

    Json(body)
}

/// `POST /api/auth/login` (unauthenticated, origin-checked, rate-limited 3/10s,
/// supports Argon2id + transparent scrypt -> Argon2id upgrade on first login).
pub async fn auth_login(
    State(state): State<AppState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(payload): Json<LoginRequest>,
) -> ApiResult<Response> {
    validate_login_origin(&headers, &state.config)?;

    let peer_ip = connect_info.map(|Extension(ci)| ci.0.ip());
    let client_ip = extract_client_ip(&headers, peer_ip, &state.config);
    state.login_rate_limiter.check_and_record(&client_ip)?;

    let username = payload.username.trim();
    if username.is_empty() || payload.password.is_empty() {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Invalid username or password",
        ));
    }

    let repo = IdentityRepo::new(state.pool.clone());
    let Some(user) = repo.get_user_by_username(username).await? else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Invalid username or password",
        ));
    };

    let valid = repo
        .verify_and_upgrade_password(&user.id, &payload.password)
        .await?;
    if !valid {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Invalid username or password",
        ));
    }

    let (_session, raw_token) = issue_local_session(&state.pool, &user.id).await?;
    let cookie_val = build_session_cookie(&raw_token, state.config.cookie_secure)?;

    let body = LoginResponse {
        ok: true,
        token: raw_token,
        user: json!({
            "id": user.id,
            "username": user.username,
            "displayName": user.display_name,
        }),
    };

    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, cookie_val);
    Ok(resp)
}

/// `POST /api/auth/sign-out` (optional session; revokes session + cascades to VNC/location/push/presence/host_machines).
pub async fn auth_sign_out(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if let Some(extracted) = extract_session_token(&headers)
        && let Some(session) = verify_and_slide_session(&state.pool, &extracted.raw).await?
    {
        revoke_session_cascade(
            &state.pool,
            &state.live_sessions,
            &state.vnc_proxy,
            &session.id,
            &session.user_id,
        )
        .await?;
    }

    let clear_cookie = build_clear_session_cookie(state.config.cookie_secure);
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, clear_cookie);
    Ok(resp)
}

/// Explicitly disabled direct auth routes (`/api/auth/sign-in/username`, `/api/auth/sign-up/*`, etc.).
pub async fn disabled_auth_path() -> ApiError {
    ApiError::not_found("not_found", "Authentication endpoint is disabled")
}
