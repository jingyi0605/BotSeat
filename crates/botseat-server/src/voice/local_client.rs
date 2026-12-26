//! Internal HTTP client for `voice-local` (`FP-068`), supporting both:
//! 1. **Dynamic managed mode** (default in Personal space when `BOTSEAT_VOICE_LOCAL_URL` is
//!    unset): zero processes & zero downloads at startup; lazily bootstraps and starts a
//!    loopback `voice-local` runtime on demand via [`VoiceLocalSupervisor`].
//! 2. **Explicit external URL mode** (when `BOTSEAT_VOICE_LOCAL_URL` is configured or constructed
//!    via [`VoiceLocalClient::new`]): connects directly to the configured URL without spawning a
//!    managed child process.
//!
//! Security & compatibility invariants:
//! - Strictly restricts model actions to the fixed catalog (`2026.12.15-v1`) and rejects any
//!   external `url`/`downloadUrl`/`path`/`filePath`/`modelsDir`/`source` injection fields.
//! - Internal URL and Bearer token are NEVER exposed to clients or logs.
//! - Enterprise space strictly disables dynamic `voice-local` (0 processes, 0 downloads).

use std::sync::Arc;
use std::time::Duration;

use botseat_core::voice::{
    VOICE_LOCAL_CATALOG_VERSION, VoiceLocalModelAction, VoiceLocalModelView, VoiceRetentionPolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::voice::local_runtime::{
    VoiceLocalEndpoint, VoiceLocalRuntimeConfig, VoiceLocalSupervisor,
};

pub const DEFAULT_VOICE_LOCAL_URL: &str = "http://voice-local:8795";

/// Fixed catalog model IDs (`docs/protocol-and-api.md` §4).
pub const VOICE_LOCAL_ALLOWED_MODELS: &[&str] = &[
    "sensevoice-small-int8",
    "whisper-large-v3-turbo-int8",
    "kokoro-multi-lang-v1_1",
    "silero-vad-v5",
];

/// Fixed Kokoro TTS voice whitelist (single source of truth in `botseat-core`).
pub use botseat_core::voice::MANAGED_KOKORO_VOICES as KOKORO_ALLOWED_VOICES;

/// Forbidden injection fields that MUST be rejected on `POST /models/actions`.
pub const FORBIDDEN_MODEL_ACTION_FIELDS: &[&str] = &[
    "url",
    "downloadUrl",
    "download_url",
    "path",
    "filePath",
    "file_path",
    "modelsDir",
    "models_dir",
    "source",
];

pub fn is_allowed_catalog_model(model_id: &str) -> bool {
    VOICE_LOCAL_ALLOWED_MODELS.contains(&model_id.trim())
}

pub fn is_allowed_kokoro_voice(voice: &str) -> bool {
    KOKORO_ALLOWED_VOICES.contains(&voice.trim())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLocalModelsResponse {
    pub available: bool,
    pub health: String,
    pub catalog_version: String,
    pub retention: VoiceRetentionPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub models: Vec<VoiceLocalModelView>,
}

#[derive(Clone)]
enum VoiceLocalBackend {
    External(VoiceLocalEndpoint),
    Managed(Arc<VoiceLocalSupervisor>),
    Disabled,
}

#[derive(Clone)]
pub struct VoiceLocalClient {
    backend: VoiceLocalBackend,
    http: reqwest::Client,
    action_http: reqwest::Client,
}

impl VoiceLocalClient {
    /// Build a client from `ServerConfig`:
    /// - If enterprise space, strictly disables local voice completely (0 processes, 0 downloads)
    ///   even if a stale `BOTSEAT_VOICE_LOCAL_URL` env var is present.
    /// - Else if `BOTSEAT_VOICE_LOCAL_URL` is explicitly set (non-empty), uses external URL mode.
    /// - Else uses lazy on-demand dynamic supervisor inside `worker` / `botseat-daemon`.
    pub fn from_config(config: &ServerConfig) -> Self {
        if config.is_enterprise() {
            return Self::with_backend(VoiceLocalBackend::Disabled);
        }
        let explicit_url = std::env::var("BOTSEAT_VOICE_LOCAL_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Some(base_url) = explicit_url {
            let token = std::env::var("BOTSEAT_VOICE_LOCAL_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty());
            return Self::new(base_url, token);
        }
        let sup = Arc::new(VoiceLocalSupervisor::new(
            VoiceLocalRuntimeConfig::from_paths(
                false,
                config.voice_models_dir.clone(),
                config.voice_runtime_dir.clone(),
                config.voice_local_idle_timeout_secs,
            ),
        ));
        Self::with_backend(VoiceLocalBackend::Managed(sup))
    }

    /// Build an explicit external URL client from environment variables (`BOTSEAT_VOICE_LOCAL_URL`).
    pub fn from_env() -> Self {
        let base_url = std::env::var("BOTSEAT_VOICE_LOCAL_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_VOICE_LOCAL_URL.to_owned());
        let token = std::env::var("BOTSEAT_VOICE_LOCAL_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        Self::new(base_url, token)
    }

    pub fn new(base_url: String, token: Option<String>) -> Self {
        Self::with_backend(VoiceLocalBackend::External(VoiceLocalEndpoint {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
        }))
    }

    pub fn with_supervisor(supervisor: Arc<VoiceLocalSupervisor>) -> Self {
        Self::with_backend(VoiceLocalBackend::Managed(supervisor))
    }

    fn with_backend(backend: VoiceLocalBackend) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .expect("build VoiceLocalClient http client");
        let action_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(120))
            .build()
            .expect("build VoiceLocalClient action http client");
        Self {
            backend,
            http,
            action_http,
        }
    }

    /// Spawn background idle reaper + shutdown hook for dynamic managed mode (no-op otherwise).
    pub fn spawn_lifecycle_task(&self, cancel: CancellationToken) -> Option<JoinHandle<()>> {
        match &self.backend {
            VoiceLocalBackend::Managed(sup) => sup.spawn_lifecycle_task(cancel),
            VoiceLocalBackend::External(_) | VoiceLocalBackend::Disabled => None,
        }
    }

    /// Gracefully shut down the dynamic managed `voice-local` subprocess (no-op otherwise).
    pub async fn shutdown(&self) {
        if let VoiceLocalBackend::Managed(sup) = &self.backend {
            sup.shutdown().await;
        }
    }

    /// Internal OpenAI-compatible v1 base URL placeholder for synchronous route resolution.
    /// Runtime callers MUST invoke [`Self::ensure_endpoint`] (via `prepare_managed_plan`) so
    /// dynamic managed mode lazily boots and supplies its live loopback URL + token.
    pub fn v1_base_url(&self) -> String {
        match &self.backend {
            VoiceLocalBackend::External(ep) => ep.v1_base_url(),
            VoiceLocalBackend::Managed(_) => format!("{DEFAULT_VOICE_LOCAL_URL}/v1"),
            VoiceLocalBackend::Disabled => String::new(),
        }
    }

    pub fn bearer_token(&self) -> Option<&str> {
        match &self.backend {
            VoiceLocalBackend::External(ep) => ep.token.as_deref(),
            VoiceLocalBackend::Managed(_) | VoiceLocalBackend::Disabled => None,
        }
    }

    /// Resolve a live endpoint, lazily bootstrapping and spawning `voice-local` in managed mode.
    pub async fn ensure_endpoint(&self) -> ApiResult<VoiceLocalEndpoint> {
        match &self.backend {
            VoiceLocalBackend::External(ep) => Ok(ep.clone()),
            VoiceLocalBackend::Managed(sup) => sup.ensure_running().await,
            VoiceLocalBackend::Disabled => Err(ApiError::forbidden(
                "enterprise_voice_local_disabled",
                "Local voice runtime is disabled in enterprise space",
            )),
        }
    }

    /// Return an active endpoint ONLY if one is configured externally or already running.
    /// Never bootstraps or spawns a new subprocess.
    async fn active_endpoint_without_spawn(&self) -> Option<VoiceLocalEndpoint> {
        match &self.backend {
            VoiceLocalBackend::External(ep) => Some(ep.clone()),
            VoiceLocalBackend::Managed(sup) => sup.running_endpoint().await,
            VoiceLocalBackend::Disabled => None,
        }
    }

    fn auth(req: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
        if let Some(tok) = token {
            req.bearer_auth(tok)
        } else {
            req
        }
    }

    /// Query `GET /v1/models`.
    /// - In dynamic managed mode when idle, scans `<models_dir>` against the embedded catalog in
    ///   Rust (0 processes started, 0 downloads) and returns `available: true, health: "ready"`.
    /// - In external URL mode when unreachable, returns `available: false, health: "unavailable"`.
    pub async fn list_models(&self, retention: VoiceRetentionPolicy) -> VoiceLocalModelsResponse {
        let ep = match &self.backend {
            VoiceLocalBackend::Disabled => {
                return VoiceLocalModelsResponse {
                    available: false,
                    health: "unavailable".to_owned(),
                    catalog_version: VOICE_LOCAL_CATALOG_VERSION.to_owned(),
                    retention,
                    error: Some("enterprise_voice_local_disabled".to_owned()),
                    models: Vec::new(),
                };
            }
            VoiceLocalBackend::Managed(sup) => match sup.running_endpoint().await {
                Some(ep) => ep,
                None => return sup.standby_models_response(retention),
            },
            VoiceLocalBackend::External(ep) => ep.clone(),
        };

        let url = format!("{}/v1/models", ep.base_url);
        let resp = match Self::auth(self.http.get(&url), ep.token.as_deref())
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                return VoiceLocalModelsResponse {
                    available: false,
                    health: "unavailable".to_owned(),
                    catalog_version: VOICE_LOCAL_CATALOG_VERSION.to_owned(),
                    retention,
                    error: Some("voice_local_unavailable".to_owned()),
                    models: Vec::new(),
                };
            }
        };

        if !resp.status().is_success() {
            return VoiceLocalModelsResponse {
                available: false,
                health: "degraded".to_owned(),
                catalog_version: VOICE_LOCAL_CATALOG_VERSION.to_owned(),
                retention,
                error: Some(format!("voice_local_http_{}", resp.status().as_u16())),
                models: Vec::new(),
            };
        }

        match resp.json::<Value>().await {
            Ok(val) => {
                let models = val
                    .get("models")
                    .and_then(|m| {
                        serde_json::from_value::<Vec<VoiceLocalModelView>>(m.clone()).ok()
                    })
                    .unwrap_or_default();
                let catalog_version = val
                    .get("catalogVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(VOICE_LOCAL_CATALOG_VERSION)
                    .to_owned();
                let health = val
                    .get("health")
                    .and_then(Value::as_str)
                    .unwrap_or("ready")
                    .to_owned();
                VoiceLocalModelsResponse {
                    available: true,
                    health,
                    catalog_version,
                    retention,
                    error: None,
                    models,
                }
            }
            Err(_) => VoiceLocalModelsResponse {
                available: false,
                health: "degraded".to_owned(),
                catalog_version: VOICE_LOCAL_CATALOG_VERSION.to_owned(),
                retention,
                error: Some("voice_local_invalid_response".to_owned()),
                models: Vec::new(),
            },
        }
    }

    /// Proxy `POST /models/actions` with strict catalog allowlist and forbidden-field rejection.
    /// In dynamic managed mode, `download` and `warm` lazily bootstrap and start the runtime,
    /// whereas `cancel` and `unload` return cleanly as a no-op if the runtime is idle.
    pub async fn run_model_action(
        &self,
        raw_body: &Value,
        retention: VoiceRetentionPolicy,
    ) -> ApiResult<Value> {
        let obj = raw_body.as_object().ok_or_else(|| {
            ApiError::bad_request("invalid_request", "Model action body must be a JSON object")
        })?;

        for forbidden in FORBIDDEN_MODEL_ACTION_FIELDS {
            if obj.contains_key(*forbidden) {
                return Err(ApiError::bad_request(
                    "invalid_voice_model_action",
                    format!("External model source field '{forbidden}' is forbidden"),
                ));
            }
        }

        let model_id = obj
            .get("modelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request("invalid_voice_model_action", "modelId is required")
            })?;

        if !is_allowed_catalog_model(model_id) {
            return Err(ApiError::not_found(
                "voice_model_not_found",
                format!("Unknown catalog model '{model_id}'"),
            ));
        }

        let action_val = obj.get("action").cloned().ok_or_else(|| {
            ApiError::bad_request("invalid_voice_model_action", "action is required")
        })?;
        let action: VoiceLocalModelAction = serde_json::from_value(action_val).map_err(|_| {
            ApiError::bad_request(
                "invalid_voice_model_action",
                "action must be one of download, cancel, warm, unload",
            )
        })?;

        let ep = match action {
            VoiceLocalModelAction::Cancel | VoiceLocalModelAction::Unload => {
                match self.active_endpoint_without_spawn().await {
                    Some(ep) => ep,
                    None => {
                        return Ok(json!({
                            "ok": true,
                            "modelId": model_id,
                            "action": action.as_str(),
                            "noop": true,
                        }));
                    }
                }
            }
            VoiceLocalModelAction::Download | VoiceLocalModelAction::Warm => {
                self.ensure_endpoint().await?
            }
        };

        let url = format!("{}/models/actions", ep.base_url);
        let resp = Self::auth(
            self.action_http.post(&url).json(&json!({
                "modelId": model_id,
                "action": action.as_str(),
                "retention": retention.as_str(),
            })),
            ep.token.as_deref(),
        )
        .send()
        .await
        .map_err(|_| {
            ApiError::unavailable(
                "voice_local_unavailable",
                "Local voice service is not running or unreachable",
            )
        })?;

        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        if status.is_success() {
            return Ok(val);
        }

        let code = val
            .get("error")
            .and_then(|e| e.get("code").or(Some(e)))
            .and_then(Value::as_str)
            .unwrap_or(match status.as_u16() {
                404 => "voice_model_not_found",
                409 => "voice_model_in_use",
                503 => "voice_model_busy",
                _ => "voice_local_error",
            });
        let msg = val
            .get("message")
            .or_else(|| val.pointer("/error/message"))
            .and_then(Value::as_str)
            .unwrap_or("Local voice model action failed");

        Err(ApiError::custom(
            status,
            code,
            msg,
            status.is_server_error(),
        ))
    }

    pub async fn sync_retention(&self, retention: VoiceRetentionPolicy) {
        let Some(ep) = self.active_endpoint_without_spawn().await else {
            return;
        };
        let url = format!("{}/v1/retention", ep.base_url);
        let _ = Self::auth(
            self.http
                .post(&url)
                .json(&json!({ "retention": retention.as_str() })),
            ep.token.as_deref(),
        )
        .send()
        .await;
    }

    pub async fn acquire_lease(&self, model_id: &str) -> ApiResult<String> {
        if !is_allowed_catalog_model(model_id) {
            return Err(ApiError::not_found(
                "voice_model_not_found",
                format!("Unknown catalog model '{model_id}'"),
            ));
        }
        let ep = self.ensure_endpoint().await?;
        let url = format!("{}/v1/leases", ep.base_url);
        let resp = Self::auth(
            self.http
                .post(&url)
                .json(&json!({ "modelId": model_id, "action": "acquire" })),
            ep.token.as_deref(),
        )
        .send()
        .await
        .map_err(|_| {
            ApiError::unavailable(
                "voice_local_unavailable",
                "Local voice service is unavailable while acquiring lease",
            )
        })?;
        if resp.status().is_success() {
            let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
            let lease_id = val
                .get("leaseId")
                .and_then(Value::as_str)
                .unwrap_or(model_id)
                .to_owned();
            Ok(lease_id)
        } else if resp.status().as_u16() == 409 {
            Err(ApiError::conflict(
                "voice_model_not_ready",
                format!("Local model '{model_id}' is not installed or ready"),
            ))
        } else {
            Err(ApiError::unavailable(
                "voice_local_unavailable",
                format!(
                    "Failed to acquire local model lease (HTTP {})",
                    resp.status().as_u16()
                ),
            ))
        }
    }

    pub async fn renew_lease(&self, lease_id: &str) -> ApiResult<()> {
        let Some(ep) = self.active_endpoint_without_spawn().await else {
            return Err(ApiError::unavailable(
                "voice_local_unavailable",
                "Local voice service is not running while renewing lease",
            ));
        };
        let url = format!("{}/v1/leases/{lease_id}/renew", ep.base_url);
        let resp = Self::auth(self.http.post(&url).json(&json!({})), ep.token.as_deref())
            .send()
            .await
            .map_err(|_| {
                ApiError::unavailable(
                    "voice_local_unavailable",
                    "Local voice service is unavailable while renewing lease",
                )
            })?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(ApiError::not_found(
                "voice_lease_not_found",
                format!("Failed to renew lease '{lease_id}'"),
            ))
        }
    }

    pub async fn release_lease_by_id(&self, lease_id: &str) {
        let Some(ep) = self.active_endpoint_without_spawn().await else {
            return;
        };
        let url = format!("{}/v1/leases/{lease_id}", ep.base_url);
        let _ = Self::auth(self.http.delete(&url), ep.token.as_deref())
            .send()
            .await;
    }

    pub async fn release_lease(&self, model_id: &str) {
        if !is_allowed_catalog_model(model_id) {
            return;
        }
        let Some(ep) = self.active_endpoint_without_spawn().await else {
            return;
        };
        let url = format!("{}/v1/leases", ep.base_url);
        let _ = Self::auth(
            self.http
                .post(&url)
                .json(&json!({ "modelId": model_id, "action": "release" })),
            ep.token.as_deref(),
        )
        .send()
        .await;
    }

    pub async fn delete_model(&self, model_id: &str) -> ApiResult<Value> {
        if !is_allowed_catalog_model(model_id) {
            return Err(ApiError::not_found(
                "voice_model_not_found",
                format!("Unknown catalog model '{model_id}'"),
            ));
        }
        let ep = match &self.backend {
            VoiceLocalBackend::Managed(sup) => match sup.running_endpoint().await {
                Some(ep) => ep,
                None => return sup.delete_model_offline(model_id),
            },
            VoiceLocalBackend::External(ep) => ep.clone(),
            VoiceLocalBackend::Disabled => {
                return Err(ApiError::forbidden(
                    "enterprise_voice_local_disabled",
                    "Local voice runtime is disabled in enterprise space",
                ));
            }
        };
        let url = format!("{}/v1/models/{model_id}", ep.base_url);
        let resp = Self::auth(self.http.delete(&url), ep.token.as_deref())
            .send()
            .await
            .map_err(|_| {
                ApiError::unavailable(
                    "voice_local_unavailable",
                    "Local voice service is unavailable while deleting model",
                )
            })?;
        let status = resp.status();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        if status.is_success() {
            Ok(val)
        } else {
            let code = val
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("voice_local_error");
            let msg = val
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("Failed to delete local model");
            Err(ApiError::custom(
                status,
                code,
                msg,
                status.is_server_error(),
            ))
        }
    }

    pub async fn warm_model(
        &self,
        model_id: &str,
        retention: VoiceRetentionPolicy,
    ) -> ApiResult<()> {
        if !is_allowed_catalog_model(model_id) {
            return Err(ApiError::not_found(
                "voice_model_not_found",
                format!("Unknown catalog model '{model_id}'"),
            ));
        }
        let ep = self.ensure_endpoint().await?;
        let url = format!("{}/models/actions", ep.base_url);
        let resp = Self::auth(
            self.action_http.post(&url).json(&json!({
                "modelId": model_id,
                "action": "warm",
                "retention": retention.as_str(),
            })),
            ep.token.as_deref(),
        )
        .send()
        .await
        .map_err(|_| {
            ApiError::unavailable(
                "voice_local_unavailable",
                "Local voice service is unavailable during warm",
            )
        })?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(ApiError::conflict(
                "voice_model_not_ready",
                format!("Local model '{model_id}' failed to warm"),
            ))
        }
    }
}
