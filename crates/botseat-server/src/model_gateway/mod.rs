//! Spec 008 server-side model gateway, multimodal tools, usage metering, and enterprise governance.

pub mod acp_proxy;
pub mod hub_client;
pub mod image_generation;
pub mod inference_routes;
mod local_inference;
pub mod task_settings;
pub mod transcription;
pub mod usage;
pub mod web_providers;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, patch, post};
use botseat_messaging::web_tools::{WebFetchEndpoints, WebSearchEndpoints};
use botseat_messaging::{
    AuthSessionManager, BridgeLeaseHandle, PiBridgeGateway, PiBridgeLeaseProvider, PureRustGateway,
    RoutedLlmGateway,
};
use chrono::{DateTime, Utc};
use tokio::sync::Mutex;

use crate::model_gateway::hub_client::HubModelClient;
use crate::model_gateway::transcription::TranscriptionRuntime;
use crate::state::AppState;

pub use acp_proxy::WorkerLlmGateway;
pub use hub_client::HubModelClient as EnterpriseHubModelClient;
pub use image_generation::{execute_enterprise_image_generation, store_generated_image_as_asset};
pub use transcription::{decode_audio_to_pcm_chunks_whitelisted, pcm_s16le_to_wav_bytes};

/// Active Pi-bridge-backed OAuth login session (e.g. `google-ai-ultra`), holding an optional
/// RAII `BridgeLeaseHandle` so the idle reaper does not terminate `pi-model-bridge` while the
/// user completes browser sign-in.
pub struct BridgeOAuthSessionRecord {
    pub provider_id: String,
    pub bridge_session_id: String,
    pub profile_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub persisted: bool,
    pub lease: Option<Box<dyn BridgeLeaseHandle>>,
}

/// Shared state for Spec 008 services mounted inside `AppState`.
#[derive(Clone)]
pub struct ModelGatewayState {
    pub auth_sessions: AuthSessionManager,
    pub bridge_oauth_sessions: Arc<Mutex<HashMap<String, BridgeOAuthSessionRecord>>>,
    pub hub_client: Arc<HubModelClient>,
    pub routed_gateway: Arc<RoutedLlmGateway>,
    pub transcription: TranscriptionRuntime,
    pub web_search_endpoints: WebSearchEndpoints,
    pub web_fetch_endpoints: WebFetchEndpoints,
}

impl Default for ModelGatewayState {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelGatewayState {
    pub fn new() -> Self {
        Self::for_space(false, None)
    }

    /// Construct `ModelGatewayState` respecting Plan B1 space rules:
    /// enterprise spaces STRICTLY attach `PureRustGateway` only (`pi_bridge = None`).
    pub fn for_space(is_enterprise: bool, pi_bridge: Option<Arc<PiBridgeGateway>>) -> Self {
        let pure_rust = Arc::new(PureRustGateway::new());
        let routed_gateway = Arc::new(RoutedLlmGateway::for_space(
            is_enterprise,
            pure_rust,
            pi_bridge,
        ));
        Self {
            auth_sessions: AuthSessionManager::new(),
            bridge_oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
            hub_client: Arc::new(HubModelClient::new()),
            routed_gateway,
            transcription: TranscriptionRuntime::new(),
            web_search_endpoints: WebSearchEndpoints::default(),
            web_fetch_endpoints: WebFetchEndpoints::default(),
        }
    }

    /// Attach a lazy `PiBridgeLeaseProvider` (e.g. `PiModelBridgeSupervisor`) in personal space.
    /// In enterprise space this is an unconditional no-op (strictly 0 bridge processes).
    pub fn with_pi_bridge_lease_provider(
        mut self,
        is_enterprise: bool,
        socket_path: PathBuf,
        provider: Arc<dyn PiBridgeLeaseProvider>,
    ) -> Self {
        let pure_rust = Arc::new(PureRustGateway::new());
        let pi_bridge = if is_enterprise {
            None
        } else {
            Some(Arc::new(
                PiBridgeGateway::new(socket_path, false).with_lease_provider(provider),
            ))
        };
        self.routed_gateway = Arc::new(RoutedLlmGateway::for_space(
            is_enterprise,
            pure_rust,
            pi_bridge,
        ));
        self
    }
}

/// Mount all Spec 008 public & internal routes onto the canonical `/api/*` router.
/// (`ApiV0NormalizeLayer` automatically rewrites `/api/v0/*` -> `/api/*`.)
pub fn mount_model_gateway_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // Inference provider presets, CRUD, selection & test (`FP-060`, `FP-061`)
        .route(
            "/api/inference-provider-presets",
            get(inference_routes::get_inference_provider_presets),
        )
        .route(
            "/api/inference-provider-presets/local",
            get(local_inference::detect),
        )
        .route(
            "/api/server-settings",
            get(inference_routes::get_server_settings),
        )
        .route(
            "/api/inference-providers",
            post(inference_routes::post_inference_provider),
        )
        .route(
            "/api/inference-custom-providers/{id}",
            delete(inference_routes::delete_custom_inference_provider),
        )
        .route(
            "/api/inference-providers/{id}",
            delete(inference_routes::disconnect_inference_provider),
        )
        .route(
            "/api/server-settings/inference",
            patch(inference_routes::patch_inference_settings),
        )
        .route(
            "/api/server-settings/inference/test",
            post(inference_routes::test_inference_settings),
        )
        // Global Task Settings: executor profiles, graphical toggle & disabled tools (`Spec 005.3`)
        .route(
            "/api/server-settings/tasks",
            get(task_settings::get_task_settings).patch(task_settings::patch_task_settings),
        )
        .route(
            "/api/server-settings/tasks/builtin-tools",
            get(task_settings::get_builtin_tools),
        )
        // 5-state OAuth / API Key auth sessions (`FP-062`)
        .route(
            "/api/inference-providers/{id}/auth-sessions",
            post(inference_routes::start_auth_session),
        )
        .route(
            "/api/inference-provider-auth-sessions/{sid}",
            get(inference_routes::get_auth_session).delete(inference_routes::cancel_auth_session),
        )
        .route(
            "/api/inference-provider-auth-sessions/{sid}/respond",
            post(inference_routes::respond_auth_session),
        )
        // Web Search & Fetch providers (`FP-063`)
        .route(
            "/api/server-settings/web-providers",
            get(web_providers::get_web_providers).patch(web_providers::patch_web_providers),
        )
        .route(
            "/api/server-settings/web-providers/check",
            post(web_providers::check_web_provider),
        )
        .route(
            "/api/internal/web-providers/runtime",
            get(web_providers::get_internal_web_runtime),
        )
        .route(
            "/api/internal/web-providers/hub-proxy/{tool}",
            post(web_providers::post_internal_web_hub_proxy),
        )
        // Image Generation & Edit settings & test (`FP-064`)
        .route(
            "/api/server-settings/image-generation",
            get(image_generation::get_image_generation_settings)
                .put(image_generation::put_image_generation_settings),
        )
        .route(
            "/api/server-settings/image-generation/models",
            get(image_generation::list_image_generation_models),
        )
        .route(
            "/api/server-settings/image-generation/test",
            post(image_generation::test_image_generation),
        )
        .route(
            "/api/internal/image-generation/execute",
            post(image_generation::post_internal_image_generation_execute),
        )
        // Offline Voice-Note Transcription (`FP-065`)
        .route(
            "/api/server-settings/transcription",
            get(transcription::get_transcription_settings)
                .put(transcription::put_transcription_settings),
        )
        .route(
            "/api/server-settings/transcription/models",
            post(transcription::discover_transcription_models),
        )
        .route(
            "/api/server-settings/transcription/check",
            post(transcription::check_transcription_connection),
        )
        .route(
            "/api/transcriptions",
            post(transcription::post_transcription).layer(DefaultBodyLimit::disable()),
        )
        // Workspace model policy, personal 4-dim usage, enterprise 8-field usage & side-effect verification (`FP-066`)
        .route(
            "/api/workspace/model-policy",
            get(usage::get_workspace_model_policy),
        )
        .route(
            "/api/workspace/token-usage",
            get(usage::get_workspace_token_usage),
        )
        .route(
            "/api/workspace/token-usage/projects",
            get(usage::get_workspace_token_usage_projects),
        )
        .route(
            "/api/internal/workspace/token-usage",
            get(usage::get_internal_workspace_token_usage),
        )
        .route(
            "/api/workspace/token-usage/details",
            get(usage::get_workspace_token_usage_details),
        )
        .route(
            "/api/runs/{id}/verification",
            post(usage::post_run_verification),
        )
        .route(
            "/api/runs/{id}/verification-decision",
            post(usage::post_run_verification),
        )
}

fn non_empty_trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn resolve_enterprise_member_id_sync(
    headers: &axum::http::HeaderMap,
    auth: Option<&crate::auth::AuthContext>,
    explicit_member_id: Option<&str>,
    configured_owner_user_id: Option<&str>,
) -> Option<String> {
    non_empty_trimmed(auth.map(|a| a.user_id.as_str()))
        .or_else(|| {
            non_empty_trimmed(
                headers
                    .get("x-botseat-member-id")
                    .and_then(|v| v.to_str().ok()),
            )
        })
        .or_else(|| non_empty_trimmed(explicit_member_id))
        .or_else(|| non_empty_trimmed(configured_owner_user_id))
}

/// Resolve the enterprise member ID for internal Hub proxy invocations.
///
/// Priority:
/// 1. Authenticated user session (`AuthContext.user_id`)
/// 2. `x-botseat-member-id` request header
/// 3. Explicit request `memberId`
/// 4. Configured instance owner (`BOTSEAT_ENTERPRISE_OWNER_USER_ID` / `BOTSEAT_MEMBER_ID`)
/// 5. Active enterprise bot `owner_user_id` persisted in local PG17 `bots` table
pub(crate) async fn resolve_internal_enterprise_member_id(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    auth: Option<&crate::auth::AuthContext>,
    explicit_member_id: Option<&str>,
) -> crate::error::ApiResult<String> {
    if let Some(uid) = resolve_enterprise_member_id_sync(
        headers,
        auth,
        explicit_member_id,
        state.config.enterprise_owner_user_id.as_deref(),
    ) {
        return Ok(uid);
    }

    if let Ok(Some(uid)) = sqlx::query_scalar::<_, String>(
        "SELECT owner_user_id FROM bots WHERE space_type = 'enterprise' AND archived_at IS NULL ORDER BY updated_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await
        && let Some(uid) = non_empty_trimmed(Some(uid.as_str()))
    {
        return Ok(uid);
    }

    Err(crate::error::ApiError::bad_request(
        "invalid_member_id",
        "Could not resolve enterprise memberId for Hub gateway invocation",
    ))
}

#[cfg(test)]
mod tests {
    use super::resolve_enterprise_member_id_sync;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn resolves_enterprise_member_id_in_priority_order() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-botseat-member-id",
            HeaderValue::from_static("header-member-uuid"),
        );

        let from_header = resolve_enterprise_member_id_sync(
            &headers,
            None,
            Some("body-member-uuid"),
            Some("env-member-uuid"),
        );
        assert_eq!(from_header.as_deref(), Some("header-member-uuid"));

        let empty_headers = HeaderMap::new();
        let from_body = resolve_enterprise_member_id_sync(
            &empty_headers,
            None,
            Some("body-member-uuid"),
            Some("env-member-uuid"),
        );
        assert_eq!(from_body.as_deref(), Some("body-member-uuid"));

        let from_env = resolve_enterprise_member_id_sync(
            &empty_headers,
            None,
            Some("   "),
            Some("env-member-uuid"),
        );
        assert_eq!(from_env.as_deref(), Some("env-member-uuid"));

        let none = resolve_enterprise_member_id_sync(&empty_headers, None, None, None);
        assert_eq!(none, None);
    }
}
