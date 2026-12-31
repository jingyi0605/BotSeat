//! Offline voice-note transcription settings, model discovery, connectivity check,
//! FFmpeg whitelist pipe decoding, concurrency=2 semaphore, and enterprise Hub routing (`FP-065`).

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Extension, Multipart, Request, State};
use axum::http::{StatusCode, header};
use botseat_core::enums::{AccountingStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::sanitize_error_message;
use botseat_core::model_governance::WorkspaceModelGuard;
use botseat_core::models::ModelUsageRecord;
use botseat_core::transcription::{
    FFMPEG_MAX_DURATION_SECS, FFMPEG_SEGMENT_SECS, MAX_TRANSCRIPT_CHARS,
    MAX_TRANSCRIPTION_CONCURRENCY, MAX_VOICE_NOTE_BYTES, MIN_VOICE_NOTE_BYTES,
    TRANSCRIPTION_TIMEOUT_SECS, TranscriptionProviderKind, is_gpt_transcribe_model,
    resolve_transcription_base_url, validate_audio_mime, validate_transcription_language,
};
use botseat_db::{ModelSettingsRepo, ModelUsageRepo, TranscriptionSettingsUpdate};
use chrono::Utc;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::model_gateway::hub_client::HubModelClient;
use crate::state::AppState;

const FFMPEG_DECODE_TIMEOUT_SECS: u64 = 30;
const PCM_BYTES_PER_SEC_16K_MONO_S16LE: usize = 16_000 * 2;

#[derive(Debug, Clone)]
pub struct TranscriptionRuntime {
    pub concurrency_limit: Arc<Semaphore>,
}

impl Default for TranscriptionRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptionRuntime {
    pub fn new() -> Self {
        Self {
            concurrency_limit: Arc::new(Semaphore::new(MAX_TRANSCRIPTION_CONCURRENCY)),
        }
    }
}

/// `GET /api/v0/server-settings/transcription`
pub async fn get_transcription_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        let policy = state
            .model_gateway
            .hub_client
            .get_workspace_policy(&state.config, false)
            .await;
        let enabled = policy
            .enabled_capabilities
            .iter()
            .any(|c| c == "transcription");
        return Ok(Json(
            serde_json::to_value(WorkspaceModelGuard::enterprise_transcription_view(enabled))
                .unwrap_or_else(|_| json!({})),
        ));
    }

    if let Some(shared_enabled) = state.voice.note_transcription_state().await? {
        return Ok(Json(json!({
            "enabled": shared_enabled,
            "configured": shared_enabled,
            "provider": "openai-compatible",
            "baseUrl": "",
            "model": "",
            "language": "",
            "hasApiKey": false,
            "apiKeySuffix": Value::Null,
        })));
    }

    let repo = ModelSettingsRepo::new(state.pool.clone());
    let view = repo
        .get_transcription_public(&state.config.auth_secret)
        .await?;
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutTranscriptionSettingsRequest {
    pub enabled: bool,
    pub provider: String,
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub language: String,
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

/// `PUT /api/v0/server-settings/transcription`
pub async fn put_transcription_settings(
    State(state): State<AppState>,
    Json(req): Json<PutTranscriptionSettingsRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "transcription_settings",
    )?;
    if state.voice.note_transcription_state().await?.is_some() {
        return Err(ApiError::conflict(
            "voice_transcription_managed",
            "Manage voice transcription in Voice settings.",
        ));
    }
    let provider = TranscriptionProviderKind::parse(&req.provider)?;
    let repo = ModelSettingsRepo::new(state.pool.clone());
    let saved = repo
        .save_transcription_settings(
            &state.config.auth_secret,
            &TranscriptionSettingsUpdate {
                enabled: req.enabled,
                provider,
                base_url: req.base_url,
                model: req.model,
                language: req.language,
                api_key: req.api_key,
                clear_api_key: req.clear_api_key,
            },
        )
        .await?;
    Ok(Json(
        serde_json::to_value(&saved).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptionDraftRequest {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub api_key: Option<String>,
}

/// `POST /api/v0/server-settings/transcription/models`
pub async fn discover_transcription_models(
    State(state): State<AppState>,
    Json(req): Json<TranscriptionDraftRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "transcription_models",
    )?;

    let (provider, base_url, api_key) = resolve_draft_endpoint(&state, &req).await?;
    let client = state.model_gateway.hub_client.http_client();

    let models: Vec<Value> = match provider {
        TranscriptionProviderKind::Deepgram => {
            let Some(key) = api_key.as_deref() else {
                return Err(ApiError::bad_request(
                    "invalid_transcription_settings",
                    "Deepgram requires an API key",
                ));
            };
            let resp = client
                .get(format!("{base_url}/models"))
                .header(header::AUTHORIZATION, format!("Token {key}"))
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .map_err(|e| ApiError::unavailable("transcription_unavailable", e.to_string()))?;
            if !resp.status().is_success() {
                return Err(ApiError::bad_request(
                    "transcription_check_failed",
                    format!("Deepgram /models returned HTTP {}", resp.status().as_u16()),
                ));
            }
            let val: Value = resp.json().await.unwrap_or(Value::Null);
            val.get("stt")
                .or_else(|| val.get("models"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|m| m.get("batch").and_then(Value::as_bool) == Some(true))
                .filter_map(|m| {
                    let id = m
                        .get("canonical_name")
                        .or_else(|| m.get("name"))
                        .and_then(Value::as_str)?;
                    Some(json!({ "id": id, "name": id, "batch": true }))
                })
                .collect()
        }
        TranscriptionProviderKind::Openai | TranscriptionProviderKind::OpenaiCompatible => {
            let mut builder = client
                .get(format!("{base_url}/models"))
                .timeout(Duration::from_secs(10));
            if let Some(key) = api_key.as_deref() {
                builder = builder.bearer_auth(key);
            }
            let resp = builder
                .send()
                .await
                .map_err(|e| ApiError::unavailable("transcription_unavailable", e.to_string()))?;
            if !resp.status().is_success() {
                return Err(ApiError::bad_request(
                    "transcription_check_failed",
                    format!(
                        "Transcription /models returned HTTP {}",
                        resp.status().as_u16()
                    ),
                ));
            }
            let val: Value = resp.json().await.unwrap_or(Value::Null);
            val.get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|m| {
                    let id = m.get("id").and_then(Value::as_str)?;
                    let lc = id.to_ascii_lowercase();
                    if provider == TranscriptionProviderKind::Openai
                        && !lc.contains("whisper")
                        && !lc.contains("transcribe")
                    {
                        return None;
                    }
                    Some(json!({ "id": id, "name": id }))
                })
                .collect()
        }
    };

    Ok(Json(json!({ "models": models })))
}

/// `POST /api/v0/server-settings/transcription/check`
pub async fn check_transcription_connection(
    State(state): State<AppState>,
    Json(req): Json<TranscriptionDraftRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "transcription_check",
    )?;

    if state.voice.note_transcription_state().await? == Some(true) {
        let check_ok = state.voice.check_stt_ready_for_notes().await?;
        return if check_ok {
            Ok(Json(json!({
                "level": "pass",
                "status": "ready",
                "detail": "Voice recognition is ready.",
            })))
        } else {
            Ok(Json(json!({
                "level": "fail",
                "status": "unavailable",
                "detail": "Check the recognition provider in Voice settings.",
            })))
        };
    }

    let (provider, base_url, api_key) = resolve_draft_endpoint(&state, &req).await?;
    let client = state.model_gateway.hub_client.http_client();

    match provider {
        TranscriptionProviderKind::Deepgram => {
            let Some(key) = api_key.as_deref() else {
                return Ok(Json(json!({
                    "level": "fail",
                    "status": "missing",
                    "detail": "Deepgram API key is missing",
                })));
            };
            let resp = client
                .get(format!("{base_url}/auth/token"))
                .header(header::AUTHORIZATION, format!("Token {key}"))
                .timeout(Duration::from_secs(10))
                .send()
                .await;
            match resp {
                Ok(r) if r.status().is_success() => Ok(Json(json!({
                    "level": "pass",
                    "status": "ready",
                    "detail": "Deepgram token verified via /auth/token",
                }))),
                Ok(r) if matches!(r.status().as_u16(), 401 | 403) => Ok(Json(json!({
                    "level": "fail",
                    "status": "invalid",
                    "detail": "Deepgram API key was rejected",
                }))),
                _ => Ok(Json(json!({
                    "level": "fail",
                    "status": "unavailable",
                    "detail": "Unable to reach Deepgram endpoint",
                }))),
            }
        }
        TranscriptionProviderKind::Openai | TranscriptionProviderKind::OpenaiCompatible => {
            if provider == TranscriptionProviderKind::Openai && api_key.is_none() {
                return Ok(Json(json!({
                    "level": "fail",
                    "status": "missing",
                    "detail": "OpenAI API key is missing",
                })));
            }
            let mut builder = client
                .get(format!("{base_url}/models"))
                .timeout(Duration::from_secs(10));
            if let Some(key) = api_key.as_deref() {
                builder = builder.bearer_auth(key);
            }
            match builder.send().await {
                Ok(r) if r.status().is_success() => Ok(Json(json!({
                    "level": "pass",
                    "status": "ready",
                    "detail": "Transcription endpoint reachable and authenticated",
                }))),
                Ok(r) if matches!(r.status().as_u16(), 401 | 403) => Ok(Json(json!({
                    "level": "fail",
                    "status": "invalid",
                    "detail": "Transcription credentials rejected",
                }))),
                _ => Ok(Json(json!({
                    "level": "fail",
                    "status": "unavailable",
                    "detail": "Transcription endpoint unreachable",
                }))),
            }
        }
    }
}

/// `POST /api/v0/transcriptions`
///
/// Enforces:
/// - Global concurrency semaphore = 2 (`429 transcription_busy`)
/// - MIME allowlist (`415 unsupported_audio`)
/// - Size `44 B ..= 25 MiB` (`400 empty_audio` / `413 audio_too_large`)
/// - 120s timeout, 100,000 char text cap, blank -> `422 no_speech`, in-memory only (no disk persistence)
/// - Enterprise space: forces Hub `/v1/audio/transcriptions` + records `not_applicable` usage record
pub async fn post_transcription(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    req: Request<Body>,
) -> ApiResult<Json<Value>> {
    state.enterprise_policy.check_voice(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::VoicePolicyOp::NoteTranscription,
    )?;

    let _permit = state
        .model_gateway
        .transcription
        .concurrency_limit
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            ApiError::custom(
                StatusCode::TOO_MANY_REQUESTS,
                "transcription_busy",
                "Maximum concurrent voice-note transcriptions (2) reached; please retry shortly",
                true,
            )
        })?;

    let use_shared_stt_decode = req
        .headers()
        .get("x-botseat-shared-stt")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));

    let (audio_bytes, raw_mime, file_name, lang_override) = extract_audio_payload(req).await?;

    let mime = validate_audio_mime(&raw_mime).map_err(|e| {
        ApiError::custom(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_audio",
            e.message(),
            false,
        )
    })?;

    if audio_bytes.len() < MIN_VOICE_NOTE_BYTES {
        return Err(ApiError::bad_request(
            "empty_audio",
            format!("Audio payload is too short (< {MIN_VOICE_NOTE_BYTES} bytes)"),
        ));
    }
    if audio_bytes.len() > MAX_VOICE_NOTE_BYTES {
        return Err(ApiError::payload_too_large(
            "audio_too_large",
            "Audio payload exceeds 25 MiB limit",
        ));
    }

    // Unified personal voice-note transcription: reuse the configured Voice STT engine
    if !state.config.is_enterprise()
        && let Some(shared_enabled) = state.voice.note_transcription_state().await?
    {
        if !shared_enabled {
            return Err(ApiError::unavailable(
                "transcription_not_configured",
                "Enable transcription in Voice settings.",
            ));
        }
        let text_res = tokio::time::timeout(
            Duration::from_secs(TRANSCRIPTION_TIMEOUT_SECS),
            state.voice.transcribe_note(&audio_bytes, &mime),
        )
        .await
        .map_err(|_| {
            ApiError::custom(
                StatusCode::GATEWAY_TIMEOUT,
                "transcription_timeout",
                "Voice-note transcription timed out after 120 seconds",
                true,
            )
        })??;
        let trimmed = text_res.trim();
        if trimmed.is_empty() {
            return Err(ApiError::custom(
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_speech",
                "No speech detected in audio recording",
                false,
            ));
        }
        if trimmed.chars().count() > MAX_TRANSCRIPT_CHARS {
            return Err(ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "transcription_too_long",
                "Transcription output exceeded 100,000 character limit",
                false,
            ));
        }
        return Ok(Json(json!({ "text": trimmed })));
    }

    // Shared STT pipeline: decode container safely through FFmpeg whitelist & split into <=60s WAV segments
    let segments: Vec<(Vec<u8>, String, String)> = if use_shared_stt_decode {
        let pcm_chunks = decode_audio_to_pcm_chunks_whitelisted(&audio_bytes, &mime)
            .await
            .map_err(|e| ApiError::bad_request("invalid_audio_container", e))?;
        if pcm_chunks.is_empty() {
            return Err(ApiError::custom(
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_speech",
                "Decoded audio stream was empty",
                false,
            ));
        }
        pcm_chunks
            .into_iter()
            .enumerate()
            .map(|(idx, pcm)| {
                (
                    pcm_s16le_to_wav_bytes(&pcm, 16_000, 1),
                    "audio/wav".to_owned(),
                    format!("segment-{idx}.wav"),
                )
            })
            .collect()
    } else {
        vec![(audio_bytes, mime, file_name)]
    };

    let text_res = tokio::time::timeout(Duration::from_secs(TRANSCRIPTION_TIMEOUT_SECS), async {
        let mut stitched = Vec::with_capacity(segments.len());
        for (seg_bytes, seg_mime, seg_name) in &segments {
            let piece = execute_transcription(
                &state,
                &auth,
                seg_bytes,
                seg_mime,
                seg_name,
                lang_override.as_deref(),
            )
            .await?;
            let t = piece.trim();
            if !t.is_empty() {
                stitched.push(t.to_owned());
            }
        }
        Ok::<String, ApiError>(stitched.join(" "))
    })
    .await
    .map_err(|_| {
        ApiError::custom(
            StatusCode::GATEWAY_TIMEOUT,
            "transcription_timeout",
            "Voice-note transcription timed out after 120 seconds",
            true,
        )
    })??;

    let trimmed = text_res.trim();
    if trimmed.is_empty() {
        return Err(ApiError::custom(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_speech",
            "No speech detected in audio recording",
            false,
        ));
    }
    if trimmed.chars().count() > MAX_TRANSCRIPT_CHARS {
        return Err(ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "transcription_too_long",
            "Transcription output exceeded 100,000 character limit",
            false,
        ));
    }

    Ok(Json(json!({ "text": trimmed })))
}

async fn execute_transcription(
    state: &AppState,
    auth: &AuthContext,
    audio_bytes: &[u8],
    mime: &str,
    file_name: &str,
    lang_override: Option<&str>,
) -> ApiResult<String> {
    let client = state.model_gateway.hub_client.http_client();
    let inv_id = format!("stt-{}", new_uuid_v7());

    // 1. Enterprise space: strictly route through Hub `/v1/audio/transcriptions` (Fail-Closed)
    if state.config.is_enterprise() {
        let lease = state
            .model_gateway
            .hub_client
            .authorize_invocation(&state.config, "transcription", &auth.user_id, &inv_id)
            .await?;

        let url = format!(
            "{}/v1/audio/transcriptions",
            lease.gateway_url.trim_end_matches('/')
        );
        let headers = HubModelClient::build_lease_headers(&lease);
        let part = Part::bytes(audio_bytes.to_vec())
            .file_name(file_name.to_owned())
            .mime_str(mime)
            .map_err(|e| ApiError::bad_request("unsupported_audio", e.to_string()))?;
        let mut form = Form::new().part("file", part);
        if let Some(lang) = lang_override.filter(|s| !s.trim().is_empty()) {
            form = form.text("language", lang.to_owned());
        }

        let resp = client
            .post(&url)
            .headers(headers)
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                ApiError::unavailable(
                    "hub_unreachable",
                    format!("Enterprise Hub transcription failed: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(ApiError::custom(
                resp.status(),
                "hub_transcription_failed",
                format!(
                    "Enterprise Hub transcription returned HTTP {}",
                    resp.status().as_u16()
                ),
                resp.status().is_server_error(),
            ));
        }
        let val: Value = resp.json().await.unwrap_or(Value::Null);
        let text = val
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        // Idempotently record `not_applicable` enterprise usage (NULL token columns, NEVER 0)
        let usage_repo = ModelUsageRepo::new(state.pool.clone());
        if let Err(err) = usage_repo
            .record_usage_idempotent(&ModelUsageRecord {
                id: new_uuid_v7(),
                invocation_id: inv_id.clone(),
                space_mode: SpaceType::Enterprise,
                space_id: state.config.effective_space_id(),
                owner_user_id: auth.user_id.clone(),
                bot_id: None,
                ownership_epoch: 1,
                run_id: None,
                subagent_id: None,
                capability: "transcription".to_owned(),
                task_kind: "chat".to_owned(),
                runtime_engine: "native".to_owned(),
                adapter_id: Some("hub-transcription".to_owned()),
                provider_id: "hub-managed".to_owned(),
                model_id: String::new(),
                accounting_status: AccountingStatus::NotApplicable,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                cost_micros: None,
                reported_to_hub_at: None,
                created_at: Utc::now(),
            })
            .await
        {
            tracing::warn!(
                invocation_id = %inv_id,
                error = %err,
                "Failed recording enterprise transcription usage"
            );
        }

        return Ok(text);
    }

    // 2. Personal space: load saved transcription config
    let settings_repo = ModelSettingsRepo::new(state.pool.clone());
    let (stored_opt, api_key) = settings_repo
        .get_transcription_decrypted_key(&state.config.auth_secret)
        .await?;
    let stored = stored_opt.filter(|s| s.enabled).ok_or_else(|| {
        ApiError::bad_request(
            "transcription_not_configured",
            "Offline voice-note transcription is not enabled",
        )
    })?;
    let provider = TranscriptionProviderKind::parse(&stored.provider)?;
    let language = lang_override
        .map(str::to_owned)
        .unwrap_or_else(|| stored.language.clone());
    let language = validate_transcription_language(provider, &language)?;
    let secrets: Vec<&str> = api_key.as_deref().into_iter().collect();

    let text = match provider {
        TranscriptionProviderKind::Deepgram => {
            let key = api_key.as_deref().ok_or_else(|| {
                ApiError::bad_request("invalid_transcription_settings", "Deepgram API key missing")
            })?;
            let mut url = format!(
                "{}/listen?model={}&smart_format=true",
                stored.base_url.trim_end_matches('/'),
                percent_encoding::utf8_percent_encode(
                    &stored.model,
                    percent_encoding::NON_ALPHANUMERIC
                )
            );
            if language.is_empty() {
                url.push_str("&detect_language=true");
            } else {
                url.push_str(&format!("&language={language}"));
            }
            let resp = client
                .post(&url)
                .header(header::AUTHORIZATION, format!("Token {key}"))
                .header(header::CONTENT_TYPE, mime)
                .body(audio_bytes.to_vec())
                .send()
                .await
                .map_err(|e| {
                    ApiError::unavailable(
                        "transcription_upstream_error",
                        sanitize_error_message(&e.to_string(), &secrets),
                    )
                })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let err_txt = resp.text().await.unwrap_or_default();
                return Err(ApiError::custom(
                    status,
                    "transcription_upstream_error",
                    sanitize_error_message(&err_txt, &secrets),
                    status.is_server_error(),
                ));
            }
            let val: Value = resp.json().await.unwrap_or(Value::Null);
            val.pointer("/results/channels/0/alternatives/0/transcript")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        }
        TranscriptionProviderKind::Openai | TranscriptionProviderKind::OpenaiCompatible => {
            let part = Part::bytes(audio_bytes.to_vec())
                .file_name(file_name.to_owned())
                .mime_str(mime)
                .map_err(|e| ApiError::bad_request("unsupported_audio", e.to_string()))?;
            let mut form = Form::new()
                .part("file", part)
                .text("model", stored.model.clone());

            if is_gpt_transcribe_model(&stored.model) {
                // `gpt-transcribe*` omits response_format and passes `languages[]`
                if !language.is_empty() {
                    form = form.text("languages[]", language);
                }
            } else {
                form = form.text("response_format", "json");
                if !language.is_empty() {
                    form = form.text("language", language);
                }
            }

            let mut builder = client
                .post(format!(
                    "{}/audio/transcriptions",
                    stored.base_url.trim_end_matches('/')
                ))
                .multipart(form);
            if let Some(key) = api_key.as_deref() {
                builder = builder.bearer_auth(key);
            }
            let resp = builder.send().await.map_err(|e| {
                ApiError::unavailable(
                    "transcription_upstream_error",
                    sanitize_error_message(&e.to_string(), &secrets),
                )
            })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let err_txt = resp.text().await.unwrap_or_default();
                return Err(ApiError::custom(
                    status,
                    "transcription_upstream_error",
                    sanitize_error_message(&err_txt, &secrets),
                    status.is_server_error(),
                ));
            }
            let val: Value = resp.json().await.unwrap_or(Value::Null);
            val.get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        }
    };

    // Record personal transcription invocation (`not_applicable` -> NULL tokens)
    let usage_repo = ModelUsageRepo::new(state.pool.clone());
    if let Err(err) = usage_repo
        .record_usage_idempotent(&ModelUsageRecord {
            id: new_uuid_v7(),
            invocation_id: inv_id.clone(),
            space_mode: SpaceType::Personal,
            space_id: state.config.effective_space_id(),
            owner_user_id: auth.user_id.clone(),
            bot_id: None,
            ownership_epoch: 1,
            run_id: None,
            subagent_id: None,
            capability: "transcription".to_owned(),
            task_kind: "chat".to_owned(),
            runtime_engine: "native".to_owned(),
            adapter_id: Some(stored.provider.clone()),
            provider_id: stored.provider.clone(),
            model_id: stored.model.clone(),
            accounting_status: AccountingStatus::NotApplicable,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_micros: None,
            reported_to_hub_at: None,
            created_at: Utc::now(),
        })
        .await
    {
        tracing::warn!(
            invocation_id = %inv_id,
            error = %err,
            "Failed recording personal transcription usage"
        );
    }

    Ok(text)
}

/// Strictly sandboxed FFmpeg pipe decoder (`FP-065` Requirement 6.4):
/// - Uses `-protocol_whitelist pipe` (or `cache,pipe` for M4A/MP4 containers)
/// - Uses strict `-format_whitelist` (forbids HLS/m3u8/concat/file/http playlists!)
/// - Caps duration with `-t 301`, converts to 16 kHz mono s16le PCM, 30s timeout
/// - Splits output PCM into `<= 60s` chunks so long recordings never silently drop the tail.
pub async fn decode_audio_to_pcm_chunks_whitelisted(
    audio_bytes: &[u8],
    mime: &str,
) -> Result<Vec<Vec<u8>>, String> {
    let is_mp4 = matches!(
        mime,
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "video/mp4"
    );
    let proto_whitelist = if is_mp4 { "cache,pipe" } else { "pipe" };
    let input_spec = if is_mp4 { "cache:pipe:0" } else { "pipe:0" };

    let mut child = tokio::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            proto_whitelist,
            "-format_whitelist",
            "wav,ogg,mp3,flac,matroska,webm,mov,mp4,m4a,3gp,3g2,mj2",
            "-i",
            input_spec,
            "-t",
            &FFMPEG_MAX_DURATION_SECS.to_string(),
            "-ar",
            "16000",
            "-ac",
            "1",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed spawning ffmpeg: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(audio_bytes).await;
    }

    let output = tokio::time::timeout(
        Duration::from_secs(FFMPEG_DECODE_TIMEOUT_SECS),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| "ffmpeg audio decode timed out after 30s".to_owned())?
    .map_err(|e| format!("ffmpeg wait failed: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg rejected audio container: {}",
            stderr.trim()
        ));
    }

    let chunk_size = (FFMPEG_SEGMENT_SECS as usize) * PCM_BYTES_PER_SEC_16K_MONO_S16LE;
    let mut chunks = Vec::new();
    for slice in output.stdout.chunks(chunk_size) {
        if !slice.is_empty() {
            chunks.push(slice.to_vec());
        }
    }
    Ok(chunks)
}

/// Wrap raw 16-bit signed little-endian PCM bytes in a standard 44-byte RIFF/WAVE header.
pub fn pcm_s16le_to_wav_bytes(pcm: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let riff_len = 36_u32.saturating_add(data_len);
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

async fn resolve_draft_endpoint(
    state: &AppState,
    req: &TranscriptionDraftRequest,
) -> ApiResult<(TranscriptionProviderKind, String, Option<String>)> {
    let repo = ModelSettingsRepo::new(state.pool.clone());
    let (stored, stored_key) = repo
        .get_transcription_decrypted_key(&state.config.auth_secret)
        .await?;

    let provider_str = req
        .provider
        .as_deref()
        .or_else(|| stored.as_ref().map(|s| s.provider.as_str()))
        .unwrap_or("openai");
    let provider = TranscriptionProviderKind::parse(provider_str)?;
    let custom_url = req
        .base_url
        .as_deref()
        .or_else(|| stored.as_ref().map(|s| s.base_url.as_str()));
    let base_url = resolve_transcription_base_url(provider, custom_url)?;

    // Only reuse stored key if endpoint matches stored endpoint!
    let endpoint_unchanged = stored.as_ref().is_some_and(|s| {
        s.provider == provider.as_str()
            && s.base_url.trim_end_matches('/') == base_url.trim_end_matches('/')
    });
    let api_key = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(if endpoint_unchanged { stored_key } else { None });

    Ok((provider, base_url, api_key))
}

async fn extract_audio_payload(
    req: Request<Body>,
) -> ApiResult<(Vec<u8>, String, String, Option<String>)> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();

    if content_type
        .to_ascii_lowercase()
        .starts_with("multipart/form-data")
    {
        let mut multipart = <Multipart as axum::extract::FromRequest<()>>::from_request(req, &())
            .await
            .map_err(|e| {
                ApiError::bad_request("invalid_request", format!("Invalid multipart body: {e}"))
            })?;

        let mut file_bytes: Option<Vec<u8>> = None;
        let mut mime = String::new();
        let mut file_name = "voice.webm".to_owned();
        let mut lang = None;

        while let Some(field) = multipart.next_field().await.map_err(|e| {
            ApiError::bad_request("invalid_request", format!("Multipart error: {e}"))
        })? {
            let name = field.name().unwrap_or_default().to_owned();
            if name == "language" {
                if let Ok(t) = field.text().await
                    && !t.trim().is_empty()
                {
                    lang = Some(t.trim().to_owned());
                }
            } else if name == "file" || name == "audio" {
                if let Some(ct) = field.content_type() {
                    mime = ct.to_owned();
                }
                if let Some(fnm) = field.file_name() {
                    file_name = fnm.to_owned();
                }
                let bytes = field.bytes().await.map_err(|_| {
                    ApiError::payload_too_large("audio_too_large", "Audio upload too large")
                })?;
                file_bytes = Some(bytes.to_vec());
            }
        }

        let data = file_bytes.ok_or_else(|| {
            ApiError::bad_request("empty_audio", "Multipart upload missing 'file' field")
        })?;
        return Ok((data, mime, file_name, lang));
    }

    // Raw binary audio upload (enforce 25 MiB + 1 byte cap via to_bytes)
    let raw = to_bytes(req.into_body(), MAX_VOICE_NOTE_BYTES + 1)
        .await
        .map_err(|_| {
            ApiError::payload_too_large("audio_too_large", "Audio payload exceeds 25 MiB limit")
        })?;
    Ok((raw.to_vec(), content_type, "voice.wav".to_owned(), None))
}
