//! Declarative inference provider presets, built-in providers, reasoning validation,
//! and standardized LLM error classification (zero-IO pure domain rules for Spec 008).

pub mod errors;
pub mod presets;
pub mod reasoning;

pub use errors::{
    InferenceFallbackRecord, ModelCapabilitySlot, ModelErrorCategory, ModelErrorClassification,
    classify_model_error, redact_secrets, sanitize_error_message,
};
pub use presets::{
    BOTSEAT_CLIENT_USER_AGENT, BOTSEAT_NO_AUTH_KEY, BUILTIN_CHAT_PROVIDERS, BuiltinProviderSpec,
    CustomProviderIdError, INFERENCE_PROVIDER_PRESETS, InferenceApiFormat, OPENCODE_SESSION_HEADER,
    ProviderAuthKind, ProviderEndpointSet, ProviderGroup, ProviderKeyPolicy, ProviderPresetSpec,
    derive_custom_provider_id, derive_preset_provider_id, find_builtin_provider, find_preset,
    generic_icon_for_api, is_opencode_provider, normalize_and_validate_base_url,
    provider_template_id, resolve_opencode_models_url, validate_provider_id,
};
pub use reasoning::{
    DEFAULT_COMPACTION_THRESHOLD_PERCENT, DEFAULT_REASONING_LEVEL,
    MAX_COMPACTION_THRESHOLD_PERCENT, MIN_COMPACTION_THRESHOLD_PERCENT, MIN_CONTEXT_WINDOW_LIMIT,
    ReasoningLevel, validate_compaction_threshold_percent, validate_context_window_limit,
    validate_reasoning_level,
};
