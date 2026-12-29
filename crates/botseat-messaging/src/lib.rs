//! BotSeat worker-side model execution gateway, 4-protocol LLM streaming adapters,
//! `pi-model-bridge` Unix-socket client (Plan B1), model catalog discovery, OAuth/DPoP sessions,
//! personal multi-account `AccountPool`, Web Tools, and Image Generation (`Spec 008`).

pub mod account_pool;
pub mod auth_sessions;
pub mod avatar_image;
pub mod catalog;
pub mod gateway;
pub mod image_generation;
pub mod oauth_dpop;
pub mod pi_bridge_client;
pub mod pure_rust_gateway;
pub mod stream;
pub mod voice;
pub mod web_tools;

pub use account_pool::{
    AccountHealthState, AccountPool, AccountSlot, ResolvedCredential, resolve_credential_ref,
};
pub use auth_sessions::{
    AuthMethod, AuthNotice, AuthPrompt, AuthSessionManager, AuthSessionResponseOutcome,
    AuthSessionStatus, AuthSessionView,
};
pub use avatar_image::{
    InspectedImage, ProcessedAvatar, inspect_image_for_vision, process_avatar_image,
};
pub use catalog::{
    discover_provider_models, google_ai_ultra_plan_catalog, is_non_chat_model,
    refresh_openrouter_model_endpoints,
};
pub use gateway::{
    ChatMessage, DiscoveredModel, EnterpriseHubLease, GatewayError, GatewayRoutingBackend,
    InferenceEventStream, InferenceRequest, InferenceStreamEvent, MessageImage, MessageToolCall,
    ModelStreamGateway, PromptCacheHints, ProviderAuthMaterial, RoutedLlmGateway, ToolDefinition,
    UsageMetrics, build_hub_usage_reports_payload, post_hub_usage_reports,
};
pub use oauth_dpop::{
    DpopJwk, OAuthProviderConfig, OAuthTokenBundle, PkcePair, StoredOAuthCredentials,
    build_oauth_authorize_url, default_oauth_provider_config, exchange_oauth_authorization_code,
    generate_dpop_jwk, generate_pkce_pair, merge_refreshed_oauth_credentials,
    parse_stored_oauth_credentials, refresh_oauth_token, sign_dpop_proof,
    validate_imported_subscription_credentials,
};
pub use pi_bridge_client::{BridgeLeaseHandle, PiBridgeGateway, PiBridgeLeaseProvider};
pub use pure_rust_gateway::{
    PureRustGateway, compute_outbound_request_fingerprint, compute_uncached_input_tokens,
};
pub use stream::{SseFrame, SseParser};
