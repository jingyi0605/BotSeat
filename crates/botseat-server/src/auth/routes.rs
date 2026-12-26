//! Auth HTTP endpoints: `GET /api/auth/config`, `POST /api/auth/login`, `POST /api/auth/sign-out`,
//! plus explicit 404 blocking for forbidden public registration / password-reset paths.

use std::net::{IpAddr, SocketAddr};

use axum::Json;
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::AuthMode;
use botseat_db::IdentityRepo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::origin::extract_client_ip;
use crate::auth::session::{
    build_clear_session_cookie, build_session_cookie, extract_session_token, issue_local_session,
    revoke_session_cascade, verify_and_slide_session,
};
use crate::auth_request::validate_effective_origin;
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
pub async fn auth_config(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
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
        let snap = state.enterprise_policy.snapshot();
        let mandatory = botseat_core::enterprise::compute_effective_mandatory_client_capabilities(
            snap.policy_state,
            &snap.extra_mandatory_client_capabilities,
        );
        body["compatibility"] = json!({
            "mandatoryClientCapabilities": mandatory,
            "mandatoryInstanceCapabilities": cfg.instance_capabilities(),
            "policyState": snap.policy_state.as_str(),
        });
        body["space"]["policyState"] = json!(snap.policy_state.as_str());
        body["space"]["instanceId"] = json!(cfg.instance_id);
    } else if cfg.effective_auth_mode() == AuthMode::Required
        && !sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM users)")
            .fetch_one(&state.pool)
            .await?
    {
        let ip = peer.map(|Extension(ConnectInfo(addr))| addr.ip());
        body["ownerSetup"] = json!(if is_local_setup(&headers, ip) {
            "local"
        } else {
            "remote"
        });
    }

    Ok(Json(body))
}

fn is_local_setup(headers: &HeaderMap, peer: Option<IpAddr>) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.parse::<axum::http::uri::Authority>().ok());
    peer.is_some_and(|ip| ip.to_canonical().is_loopback())
        && host.is_some_and(|h| matches!(h.host(), "localhost" | "127.0.0.1" | "[::1]"))
        && ![
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-real-ip",
            "x-botseat-proxy",
        ]
        .iter()
        .any(|name| headers.contains_key(*name))
}

/// Create the first personal owner on the server machine, never replace one.
pub async fn setup_owner(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(payload): Json<LoginRequest>,
) -> ApiResult<Response> {
    let ip = peer.map(|Extension(ConnectInfo(addr))| addr.ip());
    if state.config.is_enterprise()
        || state.config.effective_auth_mode() != AuthMode::Required
        || !is_local_setup(&headers, ip)
    {
        return Err(ApiError::forbidden(
            "local_setup_required",
            "Initialize on the server machine",
        ));
    }
    validate_effective_origin(&headers, ip, &state.config)?;
    let username = payload.username.trim();
    let id =
        super::credentials::create_first_owner(&state.pool, username, &payload.password).await?;
    if let Err(err) = crate::spec007::execution_environment::ensure_default_computer_seeded(
        &state.pool,
        &state.config,
        &id,
    )
    .await
    {
        tracing::warn!(
            owner_user_id = %id,
            error = ?err,
            "Failed auto-seeding default personal computer after owner setup"
        );
    }
    login_response(&state, &id, Some(username), Some(username)).await
}

/// `POST /api/auth/login` (unauthenticated, origin-checked, rate-limited 3/10s,
/// supports Argon2id + transparent scrypt -> Argon2id upgrade on first login).
pub async fn auth_login(
    State(state): State<AppState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(payload): Json<LoginRequest>,
) -> ApiResult<Response> {
    let peer_ip = connect_info.map(|Extension(ci)| ci.0.ip());
    validate_effective_origin(&headers, peer_ip, &state.config)?;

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

    state.login_rate_limiter.clear(&client_ip);

    login_response(
        &state,
        &user.id,
        user.username.as_deref(),
        user.display_name.as_deref(),
    )
    .await
}

async fn login_response(
    state: &AppState,
    id: &str,
    username: Option<&str>,
    display_name: Option<&str>,
) -> ApiResult<Response> {
    let (_session, raw_token) = issue_local_session(&state.pool, id).await?;
    let cookie_val = build_session_cookie(&raw_token, state.config.cookie_secure)?;

    let body = LoginResponse {
        ok: true,
        token: raw_token,
        user: json!({
            "id": id,
            "username": username,
            "displayName": display_name,
        }),
    };

    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, cookie_val);
    Ok(resp)
}

/// `POST /api/auth/sign-out` (origin-checked, optional session; revokes session + cascades to VNC/location/push/presence/host_machines).
pub async fn auth_sign_out(
    State(state): State<AppState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let peer_ip = connect_info.map(|Extension(ci)| ci.0.ip());
    validate_effective_origin(&headers, peer_ip, &state.config)?;

    if let Some(extracted) = extract_session_token(&headers)
        && let Some(session) = verify_and_slide_session(&state.pool, &extracted.raw).await?
    {
        let bound_mids: Vec<uuid::Uuid> =
            botseat_db::HostMachineGrantsRepo::new(state.pool.clone())
                .list_machines_by_session(&session.id)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|m| m.machine_id)
                .collect();

        revoke_session_cascade(
            &state.pool,
            &state.live_sessions,
            &state.vnc_proxy,
            &session.id,
            &session.user_id,
        )
        .await?;

        state
            .host_bridge
            .cascade_revoke_machines(&bound_mids, "session_revoked")
            .await;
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
