//! Internal HTTP client for the optional `voice-local` container (`:8795`, `FP-068`).
//!
//! - Strictly restricts model actions to the fixed catalog (`2026.12.15-v1`) and rejects any
//!   external `url`/`downloadUrl`/`path`/`filePath`/`modelsDir`/`source` injection fields.
//! - Internal URL (`BOTSEAT_VOICE_LOCAL_URL`) and Bearer token (`BOTSEAT_VOICE_LOCAL_TOKEN`)
//!   are NEVER exposed to clients or logs.
//! - Gracefully returns `available: false, health: "unavailable"` when `voice-local` is not running.

use std::time::Duration;

use botseat_core::voice::{
    VOICE_LOCAL_CATALOG_VERSION, VoiceLocalModelAction, VoiceLocalModelView, VoiceRetentionPolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};

pub const DEFAULT_VOICE_LOCAL_URL: &str = "http://voice-local:8795";

/// Fixed catalog model IDs (`docs/protocol-and-api.md` §4).
pub const VOICE_LOCAL_ALLOWED_MODELS: &[&str] = &[
    "sensevoice-small-int8",
    "whisper-large-v3-turbo-int8",
    "kokoro-multi-lang-v1_1",
    "silero-vad-v5",
];

/// Fixed Kokoro TTS voice whitelist.
pub const KOKORO_ALLOWED_VOICES: &[&str] = &[
    "zf_001",
    "zf_002",
    "zf_003",
    "zf_004",
    "zm_009",
    "zm_010",
    "zm_011",
    "af_heart",
    "af_bella",
    "af_nicole",
    "af_sarah",
    "am_adam",
    "am_michael",
    "bf_emma",
];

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
pub struct VoiceLocalClient {
    base_url: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl VoiceLocalClient {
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
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .expect("build VoiceLocalClient http client");
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
            http,
        }
    }

    /// Internal OpenAI-compatible v1 base URL (`http://voice-local:8795/v1`) for `Managed` routing.
    pub fn v1_base_url(&self) -> String {
        format!("{}/v1", self.base_url)
    }

    pub fn bearer_token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(tok) = self.token.as_deref() {
            req.bearer_auth(tok)
        } else {
            req
        }
    }

    /// Query `GET /v1/models`. Gracefully returns `available: false, health: "unavailable"` when
    /// `voice-local` is not running (never returns HTTP 500).
    pub async fn list_models(&self, retention: VoiceRetentionPolicy) -> VoiceLocalModelsResponse {
        let url = format!("{}/v1/models", self.base_url);
        let resp = match self.auth(self.http.get(&url)).send().await {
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

        let url = format!("{}/models/actions", self.base_url);
        let resp = self
            .auth(self.http.post(&url).json(&json!({
                "modelId": model_id,
                "action": action.as_str(),
                "retention": retention.as_str(),
            })))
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
        let url = format!("{}/v1/retention", self.base_url);
        let _ = self
            .auth(
                self.http
                    .post(&url)
                    .json(&json!({ "retention": retention.as_str() })),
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
        let url = format!("{}/v1/leases", self.base_url);
        let resp = self
            .auth(
                self.http
                    .post(&url)
                    .json(&json!({ "modelId": model_id, "action": "acquire" })),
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
        let url = format!("{}/v1/leases/{lease_id}/renew", self.base_url);
        let resp = self
            .auth(self.http.post(&url).json(&json!({})))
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
        let url = format!("{}/v1/leases/{lease_id}", self.base_url);
        let _ = self.auth(self.http.delete(&url)).send().await;
    }

    pub async fn release_lease(&self, model_id: &str) {
        if !is_allowed_catalog_model(model_id) {
            return;
        }
        let url = format!("{}/v1/leases", self.base_url);
        let _ = self
            .auth(
                self.http
                    .post(&url)
                    .json(&json!({ "modelId": model_id, "action": "release" })),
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
        let url = format!("{}/v1/models/{model_id}", self.base_url);
        let resp = self
            .auth(self.http.delete(&url))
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
        let url = format!("{}/models/actions", self.base_url);
        let resp = self
            .auth(self.http.post(&url).json(&json!({
                "modelId": model_id,
                "action": "warm",
                "retention": retention.as_str(),
            })))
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
