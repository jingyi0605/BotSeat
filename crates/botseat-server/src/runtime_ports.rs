//! Lightweight dependency-injection ports (`LlmGateway`, `SandboxDriver`) and internal
//! ACP model proxy skeleton (`/api/internal/acp-model-proxy/{*path}`) reserved for
//! `Spec 007` and `Spec 008`.

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method};
use axum::response::{IntoResponse, Response};
use botseat_core::SandboxProviderKind;
use bytes::Bytes;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_ACP_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Injection port for the in-process model execution gateway (`Spec 008`).
#[async_trait]
pub trait LlmGateway: Send + Sync {
    /// Forward an authenticated ACP model proxy request to the active model backend.
    async fn proxy_acp_request(
        &self,
        method: Method,
        subpath: &str,
        headers: HeaderMap,
        body: Bytes,
    ) -> ApiResult<Response>;
}

/// Injection port for the BYO sandbox execution driver (`Spec 007`).
#[async_trait]
pub trait SandboxDriver: Send + Sync {
    /// Active sandbox provider kind managed by this driver.
    fn provider_kind(&self) -> SandboxProviderKind;

    /// Report current driver readiness (`"ready"`, `"on_demand"`, `"disabled"`, or `"unavailable"`).
    async fn health_status(&self) -> String;
}

/// `ANY /api/internal/acp-model-proxy/{*path}` (protected by `BOTSEAT_CONTROL_TOKEN`).
///
/// Returns `503 acp_model_proxy_not_configured` when no `LlmGateway` has been mounted yet.
pub async fn acp_model_proxy_handler(
    State(state): State<AppState>,
    Path(subpath): Path<String>,
    req: Request<Body>,
) -> Response {
    let Some(gateway) = state.llm_gateway.as_ref() else {
        return ApiError::unavailable(
            "acp_model_proxy_not_configured",
            "ACP model proxy is not configured: no LlmGateway implementation is mounted.",
        )
        .into_response();
    };

    let (parts, body) = req.into_parts();
    let body_bytes = match to_bytes(body, MAX_ACP_PROXY_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError::bad_request(
                "invalid_request",
                "Failed to read ACP proxy request body",
            )
            .into_response();
        }
    };

    match gateway
        .proxy_acp_request(parts.method, &subpath, parts.headers, body_bytes)
        .await
    {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}
