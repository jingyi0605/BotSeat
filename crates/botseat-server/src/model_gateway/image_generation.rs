//! Server-side Image Generation & Edit settings, live generate/edit test, and `assets` SHA-256
//! delivery helper (`FP-064`).

use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::{AccountingStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::image_generation::{
    IMAGE_TEST_SERVER_TIMEOUT_SECS, IMAGE_TEST_UPSTREAM_TIMEOUT_SECS, ImageGenerationSettings,
    ImageMagicFormat, ImageModelRef, detect_image_magic,
};
use botseat_core::inference::InferenceApiFormat;
use botseat_core::model_governance::WorkspaceModelGuard;
use botseat_core::models::ModelUsageRecord;
use botseat_db::{InferenceProviderRepo, ModelSettingsRepo, ModelUsageRepo};
use botseat_messaging::image_generation::{
    ImageAdapterRequest, ImageProviderAuth, ValidatedInputImage, discover_image_models,
    generate_or_edit_image, parse_openai_image_models_payload, resolve_adapter_kind,
};
use bytes::Bytes;
use chrono::Utc;
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assets::store::AssetMetadataView;
use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::model_gateway::inference_routes::extract_provider_auth;
use crate::model_gateway::resolve_internal_enterprise_member_id;
use crate::state::AppState;

/// Minimal valid 1x1 PNG used for `mode = "edit"` connectivity tests.
const SAMPLE_1X1_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

async fn build_personal_image_generation_view(
    state: &AppState,
    cfg: &ImageGenerationSettings,
) -> ApiResult<Value> {
    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    let all_providers = provider_repo.list().await?;

    let mut supported_providers = Vec::new();
    for p in all_providers {
        let api = InferenceApiFormat::parse(&p.api_format)
            .unwrap_or(InferenceApiFormat::OpenaiCompletions);
        if resolve_adapter_kind(&p.id, api).is_some()
            && p.enabled
            && (p.credentials_enc.is_some() || p.auth_kind == "none")
        {
            supported_providers.push(json!({
                "id": p.id,
                "displayName": p.display_name,
                "apiFormat": p.api_format,
            }));
        }
    }

    Ok(json!({
        "enterpriseManaged": false,
        "enabled": cfg.enabled,
        "model": cfg.model,
        "editModel": cfg.edit_model,
        "effectiveEditModel": cfg.effective_edit_model(),
        "maxCallsPerTurn": cfg.max_calls_per_turn,
        "providers": supported_providers,
    }))
}

/// `GET /api/v0/server-settings/image-generation`
pub async fn get_image_generation_settings(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        let policy = state
            .model_gateway
            .hub_client
            .get_workspace_policy(&state.config, false)
            .await;
        let gen_enabled = policy.enabled_capabilities.iter().any(|c| c == "image_gen");
        let edit_enabled = policy
            .enabled_capabilities
            .iter()
            .any(|c| c == "image_edit");
        return Ok(Json(
            serde_json::to_value(WorkspaceModelGuard::enterprise_image_generation_view(
                gen_enabled,
                edit_enabled,
            ))
            .unwrap_or_else(|_| json!({})),
        ));
    }

    let settings_repo = ModelSettingsRepo::new(state.pool.clone());
    let cfg = settings_repo.get_image_generation().await?;
    Ok(Json(
        build_personal_image_generation_view(&state, &cfg).await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutImageGenerationRequest {
    pub enabled: Option<bool>,
    pub model: Option<ImageModelRef>,
    pub edit_model: Option<ImageModelRef>,
    pub max_calls_per_turn: Option<i32>,
}

/// `PUT /api/v0/server-settings/image-generation`
pub async fn put_image_generation_settings(
    State(state): State<AppState>,
    Json(req): Json<PutImageGenerationRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "image_generation_settings",
    )?;

    let settings_repo = ModelSettingsRepo::new(state.pool.clone());
    let existing = settings_repo.get_image_generation().await?;

    let enabled = req.enabled.unwrap_or_else(|| req.model.is_some());
    // Clearing `model` automatically clears `edit_model` unless caller explicitly sent an editModel with null model
    let next = if req.model.is_none() && req.edit_model.is_none() {
        ImageGenerationSettings {
            enabled,
            model: None,
            edit_model: None,
            max_calls_per_turn: req.max_calls_per_turn,
        }
    } else {
        ImageGenerationSettings {
            enabled,
            model: req.model,
            edit_model: req.edit_model,
            max_calls_per_turn: req.max_calls_per_turn,
        }
    };
    next.validate()?;

    // Verify provider exists & is supported ONLY when model/editModel is added or changed
    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    for (target, prev) in [
        (next.model.as_ref(), existing.model.as_ref()),
        (next.edit_model.as_ref(), existing.edit_model.as_ref()),
    ] {
        if let Some(m) = target
            && prev != Some(m)
        {
            let prov = provider_repo.get(&m.provider_id).await?.ok_or_else(|| {
                ApiError::bad_request(
                    "image_provider_unavailable",
                    format!("Image provider '{}' is not connected", m.provider_id),
                )
            })?;
            let api = InferenceApiFormat::parse(&prov.api_format)?;
            if resolve_adapter_kind(&prov.id, api).is_none() {
                return Err(ApiError::bad_request(
                    "image_provider_unavailable",
                    format!("Provider '{}' does not support image generation", prov.id),
                ));
            }
        }
    }

    let saved = settings_repo.save_image_generation(&next).await?;
    Ok(Json(
        build_personal_image_generation_view(&state, &saved).await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListImageModelsQuery {
    pub provider_id: String,
}

/// `GET /api/v0/server-settings/image-generation/models?providerId=<id>`
pub async fn list_image_generation_models(
    State(state): State<AppState>,
    Query(query): Query<ListImageModelsQuery>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "image_generation_models",
    )?;

    let provider_id = query.provider_id.trim();
    if provider_id.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_image_generation_settings",
            "providerId is required",
        ));
    }

    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    let prov = provider_repo.get(provider_id).await?.ok_or_else(|| {
        ApiError::bad_request(
            "image_provider_unavailable",
            format!("Image provider '{provider_id}' is not connected"),
        )
    })?;
    let api = InferenceApiFormat::parse(&prov.api_format)?;
    let adapter = resolve_adapter_kind(&prov.id, api).ok_or_else(|| {
        ApiError::bad_request(
            "image_provider_unavailable",
            format!("Provider '{}' does not support image generation", prov.id),
        )
    })?;
    let auth_mat = extract_provider_auth(&state.config.auth_secret, &prov)?;
    let mut models = discover_image_models(
        state.model_gateway.hub_client.http_client(),
        adapter,
        &prov.base_url,
        &ImageProviderAuth {
            api_key: auth_mat.api_key,
            oauth_access_token: auth_mat.oauth_access_token,
            chatgpt_account_id: auth_mat.chatgpt_account_id,
        },
    )
    .await
    .map_err(|msg| ApiError::bad_request("image_model_discovery_failed", msg))?;

    if models.is_empty() && !prov.models_json.is_null() {
        models = parse_openai_image_models_payload(&prov.models_json);
    }

    Ok(Json(json!({
        "providerId": prov.id,
        "models": models,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestImageGenerationRequest {
    #[serde(default = "default_mode")]
    pub mode: String,
    pub model: Option<ImageModelRef>,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
}

fn default_mode() -> String {
    "generate".to_owned()
}

/// `POST /api/v0/server-settings/image-generation/test`
pub async fn test_image_generation(
    State(state): State<AppState>,
    Json(req): Json<TestImageGenerationRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "image_generation_test",
    )?;

    let is_edit = match req.mode.trim().to_ascii_lowercase().as_str() {
        "generate" => false,
        "edit" => true,
        other => {
            return Err(ApiError::bad_request(
                "invalid_image_generation_settings",
                format!("Unsupported test mode '{other}'; expected 'generate' or 'edit'"),
            ));
        }
    };

    let settings_repo = ModelSettingsRepo::new(state.pool.clone());
    let saved = settings_repo.get_image_generation().await?;
    let inline_model = match (req.provider_id, req.model_id) {
        (Some(p), Some(m)) if !p.trim().is_empty() && !m.trim().is_empty() => Some(ImageModelRef {
            provider_id: p.trim().to_owned(),
            model_id: m.trim().to_owned(),
        }),
        _ => None,
    };
    let target = req
        .model
        .or(inline_model)
        .or_else(|| {
            if is_edit {
                saved.effective_edit_model().cloned()
            } else {
                saved.model.clone()
            }
        })
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_image_generation_settings",
                "No image model configured or supplied for testing",
            )
        })?;

    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    let prov = provider_repo
        .get(&target.provider_id)
        .await?
        .ok_or_else(|| {
            ApiError::bad_request(
                "image_provider_unavailable",
                format!("Image provider '{}' is not connected", target.provider_id),
            )
        })?;
    let api = InferenceApiFormat::parse(&prov.api_format)?;
    let adapter = resolve_adapter_kind(&prov.id, api).ok_or_else(|| {
        ApiError::bad_request(
            "image_provider_unavailable",
            format!("Provider '{}' does not support image generation", prov.id),
        )
    })?;

    let auth_mat = extract_provider_auth(&state.config.auth_secret, &prov)?;
    let input_images = if is_edit {
        vec![ValidatedInputImage {
            canonical_path: std::path::PathBuf::from("sample.png"),
            file_name: "sample.png".to_owned(),
            format: ImageMagicFormat::Png,
            bytes: SAMPLE_1X1_PNG.to_vec(),
        }]
    } else {
        Vec::new()
    };

    let started = Instant::now();
    let exec = tokio::time::timeout(
        Duration::from_secs(IMAGE_TEST_SERVER_TIMEOUT_SECS),
        generate_or_edit_image(
            state.model_gateway.hub_client.http_client(),
            &ImageAdapterRequest {
                adapter,
                base_url: prov.base_url.clone(),
                model_id: target.model_id.clone(),
                prompt: if is_edit {
                    "Make the sample image slightly brighter".to_owned()
                } else {
                    "A simple blue square icon on white background".to_owned()
                },
                size: Some("1024x1024".to_owned()),
                input_images,
                auth: ImageProviderAuth {
                    api_key: auth_mat.api_key,
                    oauth_access_token: auth_mat.oauth_access_token,
                    chatgpt_account_id: auth_mat.chatgpt_account_id,
                },
                timeout_secs: IMAGE_TEST_UPSTREAM_TIMEOUT_SECS,
                supports_editing: true,
                max_input_images: Some(16),
            },
        ),
    )
    .await;

    let duration_ms = started.elapsed().as_millis() as u64;
    match exec {
        Ok(Ok(img)) => Ok(Json(json!({
            "ok": true,
            "message": format!("Image {} succeeded ({} bytes, {})", req.mode, img.bytes.len(), img.format.mime_type()),
            "durationMs": duration_ms,
        }))),
        Ok(Err(err)) => Ok(Json(json!({
            "ok": false,
            "message": err,
            "durationMs": duration_ms,
        }))),
        Err(_) => Ok(Json(json!({
            "ok": false,
            "message": "Image test timed out",
            "durationMs": duration_ms,
        }))),
    }
}

/// Store a generated image into the SHA-256 content-addressed `assets` table for deduplicated delivery.
pub async fn store_generated_image_as_asset(
    state: &AppState,
    bytes: Vec<u8>,
    format: ImageMagicFormat,
    original_name: &str,
) -> ApiResult<AssetMetadataView> {
    let one_chunk = stream::once(async move { Ok::<Bytes, std::io::Error>(Bytes::from(bytes)) });
    state
        .assets
        .store_stream(
            &state.pool,
            Box::pin(one_chunk),
            format.mime_type(),
            Some(original_name),
        )
        .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteImageGenerationRequest {
    pub prompt: String,
    pub size: Option<String>,
    #[serde(default)]
    pub input_images_base64: Vec<String>,
    pub member_id: Option<String>,
}

/// Execute enterprise-space image generation or editing strictly through Hub
/// `/v1/images/generations` or `/v1/images/edits` (Fail-Closed, ZERO personal fallback!)
/// and record idempotent usage into `model_usage_records`.
pub async fn execute_enterprise_image_generation(
    state: &AppState,
    member_id: &str,
    prompt: &str,
    size: Option<&str>,
    input_images_base64: &[String],
) -> ApiResult<Value> {
    if !state.config.is_enterprise() {
        return Err(ApiError::bad_request(
            "invalid_space_mode",
            "Enterprise Hub image execution is only available in enterprise space",
        ));
    }
    let is_edit = !input_images_base64.is_empty();
    let capability_slot = if is_edit { "image_edit" } else { "image_gen" };
    let subpath = if is_edit {
        "images/edits"
    } else {
        "images/generations"
    };
    let inv_id = format!("img-{}", new_uuid_v7());

    let lease = state
        .model_gateway
        .hub_client
        .authorize_invocation(&state.config, capability_slot, member_id, &inv_id)
        .await?;

    let mut payload = json!({
        "prompt": prompt,
        "response_format": "b64_json",
    });
    if let Some(sz) = size {
        payload["size"] = json!(sz);
    }
    if is_edit {
        payload["inputImages"] = json!(input_images_base64);
    }

    let out = state
        .model_gateway
        .hub_client
        .forward_gateway_json(&lease, subpath, &payload)
        .await?;

    // Validate magic bytes when Hub returns base64 image data
    let mut stored_asset: Option<AssetMetadataView> = None;
    if let Some(b64) = out
        .pointer("/data/0/b64_json")
        .or_else(|| out.get("b64_json"))
        .and_then(Value::as_str)
        && let Ok(bytes) = STANDARD.decode(b64)
        && let Some(fmt) = detect_image_magic(&bytes)
    {
        stored_asset = Some(
            store_generated_image_as_asset(
                state,
                bytes,
                fmt,
                &format!("hub-image.{}", fmt.extension()),
            )
            .await?,
        );
    }

    let usage_repo = ModelUsageRepo::new(state.pool.clone());
    if let Err(err) = usage_repo
        .record_usage_idempotent(&ModelUsageRecord {
            id: new_uuid_v7(),
            invocation_id: inv_id.clone(),
            space_mode: SpaceType::Enterprise,
            space_id: state.config.effective_space_id(),
            owner_user_id: member_id.to_owned(),
            bot_id: None,
            ownership_epoch: 1,
            run_id: None,
            subagent_id: None,
            capability: capability_slot.to_owned(),
            task_kind: "chat".to_owned(),
            runtime_engine: "native".to_owned(),
            adapter_id: Some("hub-image-gateway".to_owned()),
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
            "Failed recording enterprise image generation usage"
        );
    }

    Ok(json!({
        "invocationId": inv_id,
        "capabilitySlot": capability_slot,
        "endpoint": subpath,
        "asset": stored_asset,
        "raw": out,
    }))
}

/// `POST /api/internal/image-generation/execute`
///
/// Worker/internal endpoint executing enterprise Hub `images/generations` or `images/edits`.
pub async fn post_internal_image_generation_execute(
    State(state): State<AppState>,
    headers: HeaderMap,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<ExecuteImageGenerationRequest>,
) -> ApiResult<Json<Value>> {
    let member_id = resolve_internal_enterprise_member_id(
        &state,
        &headers,
        auth.as_ref().map(|Extension(a)| a),
        req.member_id.as_deref(),
    )
    .await?;
    let res = execute_enterprise_image_generation(
        &state,
        &member_id,
        &req.prompt,
        req.size.as_deref(),
        &req.input_images_base64,
    )
    .await?;
    Ok(Json(res))
}
