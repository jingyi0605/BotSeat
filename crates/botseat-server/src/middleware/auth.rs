//! Path prefix normalization (`/api/v0/...` -> `/api/...`) and unified authentication,
//! canonical `x-botseat-hub-*` Ed25519 verification, enterprise capability gate (`426`),
//! and internal control-token verification.

use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{SessionSource, SpaceType};
use botseat_core::{AuthMode, SpaceContext, SpacePolicyGuard};
use botseat_db::IdentityRepo;
use chrono::Utc;
use tower::{Layer, Service};

use crate::auth::AuthContext;
use crate::auth::hub_proxy::{extract_hub_proxy_headers, verify_hub_proxy_signature};
use crate::auth::internal::verify_control_token;
use crate::auth::session::{extract_session_token, verify_and_slide_session};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Tower layer rewriting incoming `/api/v0` and `/api/v0/...` paths to `/api` and `/api/...`
/// BEFORE Axum route matching, preserving query strings and leaving `/api/auth/*`, `/health`,
/// `/calendar/feed/*`, and `/caldav/*` untouched.
#[derive(Clone, Default)]
pub struct ApiV0NormalizeLayer;

impl<S> Layer<S> for ApiV0NormalizeLayer {
    type Service = ApiV0NormalizeService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ApiV0NormalizeService { inner }
    }
}

#[derive(Clone)]
pub struct ApiV0NormalizeService<S> {
    inner: S,
}

impl<S> Service<Request> for ApiV0NormalizeService<S>
where
    S: Service<Request, Response = Response>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request) -> Self::Future {
        let uri = req.uri();
        let path = uri.path();
        if let Some(rest) = path.strip_prefix("/api/v0")
            && (rest.is_empty() || rest.starts_with('/'))
        {
            let new_path = if rest.is_empty() {
                "/api".to_owned()
            } else {
                format!("/api{rest}")
            };
            let new_pq = match uri.query() {
                Some(q) => format!("{new_path}?{q}"),
                None => new_path,
            };
            if let Ok(parsed) = new_pq.parse::<Uri>() {
                *req.uri_mut() = parsed;
            }
        }
        self.inner.call(req)
    }
}

/// Unified authentication & enterprise capability gate middleware.
pub async fn auth_middleware(
    State(state): State<AppState>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_owned();

    // 1. Public unauthenticated routes (plus inbound automation & plugin webhooks verified by HMAC,
    //    and OAuth browser callback landing page verified by single-use state)
    if is_public_route(&path)
        || path.starts_with("/api/automation-hooks/")
        || path.starts_with("/api/plugin-webhooks/")
        || path == "/api/plugin-oauth/callback"
    {
        return next.run(req).await;
    }

    // 2. Internal control-plane routes (`/api/internal/*`)
    if path == "/api/internal" || path.starts_with("/api/internal/") {
        if let Err(err) = verify_control_token(req.headers(), state.config.control_token.as_deref())
        {
            return err.into_response();
        }
        return next.run(req).await;
    }

    // 3. Non-API paths (e.g., hosted Web static files, /calendar/feed/*, /caldav/*)
    if !path.starts_with("/api/") {
        return next.run(req).await;
    }

    // 4. Protected `/api/*` business routes
    match authenticate_business_request(&state, req.headers()).await {
        Ok(auth_ctx) => {
            req.extensions_mut().insert(auth_ctx);
            next.run(req).await
        }
        Err(err) => err.into_response(),
    }
}

fn is_public_route(path: &str) -> bool {
    if path.starts_with("/api/bots/") && path.ends_with("/screen/vnc") {
        // VNC WebSocket upgrade authenticates atomically via single-use `ticket.<43-char>`
        // in `Sec-WebSocket-Protocol` (URL query carries zero tokens or passwords).
        return true;
    }
    if path.starts_with("/api/machines/channel/") {
        // Host machine outbound relay, browser-network WS, and screen-stream publisher WS
        // authenticate strictly via device credentials (`Authorization: Bearer <machine_cred>`
        // + `x-botseat-machine-id` + `x-botseat-connection-id`) inside their handlers.
        return true;
    }
    if path.starts_with("/api/voice/sessions/") && path.ends_with("/stream") {
        // Realtime voice WebSocket upgrade authenticates atomically via single-use
        // `botseat-voice.v1` + `ticket.<opaque>` in `Sec-WebSocket-Protocol` + Origin check.
        return true;
    }
    if path.starts_with("/api/auth/setup/import/") {
        // Async migration status polling authenticates with the one-time import ticket hash
        // stored on disk so progress keeps flowing even after `revoke_all()` or restarts.
        return true;
    }
    matches!(
        path,
        "/health"
            | "/api/health"
            | "/api/html-shell"
            | "/api/system/version"
            | "/api/auth/config"
            | "/api/auth/setup"
            | "/api/auth/setup/code"
            | "/api/auth/setup/prepare"
            | "/api/auth/setup/import"
            | "/api/auth/login"
            | "/api/auth/sign-out"
            | "/api/auth/sign-in/username"
            | "/api/auth/sign-up/email"
            | "/api/auth/forget-password"
            | "/api/auth/reset-password"
    )
}

async fn authenticate_business_request(
    state: &AppState,
    headers: &HeaderMap,
) -> ApiResult<AuthContext> {
    let cfg = &state.config;

    // Step A: Extract canonical `x-botseat-hub-*` Hub proxy headers (strictly ignored in personal mode)
    let hub_headers = if cfg.is_enterprise() {
        extract_hub_proxy_headers(headers)?
    } else {
        None
    };

    // Step B: Enterprise mandatory client capabilities gate (`426 enterprise_capability_missing`)
    let policy_snap = state.enterprise_policy.snapshot();
    let effective_policy_state = policy_snap.policy_state;
    if cfg.is_enterprise() {
        let declared = extract_client_capabilities(headers);
        let space_ctx = SpaceContext::enterprise(
            cfg.space_env.enterprise_id.clone().unwrap_or_default(),
            "pending",
            effective_policy_state,
        );
        SpacePolicyGuard::check_enterprise_client_capabilities(
            &space_ctx,
            &declared,
            &policy_snap.extra_mandatory_client_capabilities,
        )?;
    }

    // Step C: Hub proxy Ed25519 verification + auxiliary header consistency + Shadow Session
    if let Some(h) = hub_headers {
        let pub_key = state
            .hub_key_cache
            .get_raw_ed25519_key(cfg, h.key_id.as_deref())
            .await?;
        let hub_ctx = verify_hub_proxy_signature(
            &h,
            &pub_key,
            cfg.space_env.enterprise_id.as_deref(),
            Utc::now(),
        )?;

        // Enforce consistency with optional canonical auxiliary identity headers
        if let Some(aux_ent) = headers
            .get("x-botseat-enterprise-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && aux_ent != hub_ctx.enterprise_id
        {
            return Err(ApiError::bad_request(
                "hub_enterprise_header_mismatch",
                "x-botseat-enterprise-id conflicts with signed Hub proxy context",
            ));
        }
        if let Some(aux_member) = headers
            .get("x-botseat-member-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && aux_member != hub_ctx.member_id
        {
            return Err(ApiError::bad_request(
                "hub_member_header_mismatch",
                "x-botseat-member-id conflicts with signed Hub proxy context",
            ));
        }

        state
            .shadow_sessions
            .ensure_hub_proxy_shadow_session(&state.pool, &hub_ctx)
            .await?;

        let actor_epoch = headers
            .get("x-botseat-ownership-epoch")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<i32>().ok());

        return Ok(AuthContext {
            user_id: hub_ctx.member_id,
            username: hub_ctx.username,
            session_id: Some(hub_ctx.session_id),
            source: SessionSource::HubShadow,
            is_owner: true,
            explicit_bearer: false,
            enterprise_id: Some(hub_ctx.enterprise_id),
            space_type: SpaceType::Enterprise,
            policy_state: effective_policy_state,
            actor_ownership_epoch: actor_epoch,
            client_type: hub_ctx
                .client_type
                .as_deref()
                .and_then(botseat_hub_protocol::policy::normalize_client_type)
                .map(str::to_owned),
        });
    }

    // Step D: Standard session Cookie / Bearer verification
    let extracted = extract_session_token(headers);
    let actor_epoch = headers
        .get("x-botseat-ownership-epoch")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<i32>().ok());

    if let Some(tok) = extracted {
        if let Some(session) = verify_and_slide_session(&state.pool, &tok.raw).await? {
            let repo = IdentityRepo::new(state.pool.clone());
            let user = repo.get_user(&session.user_id).await?;
            return Ok(AuthContext {
                user_id: session.user_id,
                username: user.and_then(|u| u.username),
                session_id: Some(session.id),
                source: session.source,
                is_owner: true,
                explicit_bearer: tok.explicit_bearer,
                enterprise_id: cfg.space_env.enterprise_id.clone(),
                space_type: cfg.space_env.space_type,
                policy_state: effective_policy_state,
                actor_ownership_epoch: actor_epoch,
                client_type: headers
                    .get(botseat_hub_protocol::headers::HEADER_CLIENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(botseat_hub_protocol::policy::normalize_client_type)
                    .map(str::to_owned),
            });
        }
        if cfg.effective_auth_mode() == AuthMode::Required {
            return Err(ApiError::unauthorized(
                "unauthorized",
                "Session is invalid, expired, or revoked",
            ));
        }
    }

    // Step E: Auth disabled (personal mode only)
    if cfg.effective_auth_mode() == AuthMode::Disabled {
        let repo = IdentityRepo::new(state.pool.clone());
        let owner = repo.get_local_owner().await?;
        let (user_id, username) = match owner {
            Some(u) => (u.id, u.username),
            None => ("local-owner".to_owned(), Some("owner".to_owned())),
        };
        let explicit_bearer = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("Bearer ") || v.starts_with("bearer "));

        return Ok(AuthContext {
            user_id,
            username,
            session_id: None,
            source: SessionSource::Local,
            is_owner: true,
            explicit_bearer,
            enterprise_id: None,
            space_type: SpaceType::Personal,
            policy_state: effective_policy_state,
            actor_ownership_epoch: actor_epoch,
            client_type: headers
                .get(botseat_hub_protocol::headers::HEADER_CLIENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(botseat_hub_protocol::policy::normalize_client_type)
                .map(str::to_owned),
        });
    }

    Err(ApiError::unauthorized(
        "unauthorized",
        "Authentication required",
    ))
}

fn extract_client_capabilities(headers: &HeaderMap) -> Vec<String> {
    let raw = headers
        .get("x-botseat-client-capabilities")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();

    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
