//! Inference provider presets, provider CRUD, model selection, live connectivity test,
//! and 5-state OAuth/API Key auth-session HTTP routes (`FP-060`, `FP-061`, `FP-062`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use botseat_core::inference::{
    BOTSEAT_NO_AUTH_KEY, BUILTIN_CHAT_PROVIDERS, INFERENCE_PROVIDER_PRESETS, InferenceApiFormat,
    ModelErrorCategory, OPENCODE_SESSION_HEADER, ProviderAuthKind, ReasoningLevel,
    find_builtin_provider, find_preset, generic_icon_for_api, is_opencode_provider,
    normalize_and_validate_base_url, provider_template_id, validate_compaction_threshold_percent,
    validate_context_window_limit, validate_reasoning_level,
};
use botseat_core::model_governance::WorkspaceModelGuard;
use botseat_core::models::InferenceProvider;
use botseat_db::{InferenceProviderRepo, InferenceSelectionSettings, ModelSettingsRepo};
use botseat_messaging::{
    AccountHealthState, AccountPool, AccountSlot, AuthMethod, AuthNotice, AuthPrompt,
    AuthSessionStatus, AuthSessionView, ChatMessage, DiscoveredModel, InferenceRequest,
    InferenceStreamEvent, ModelStreamGateway, ProviderAuthMaterial, ResolvedCredential,
    discover_provider_models, merge_refreshed_oauth_credentials, parse_stored_oauth_credentials,
    resolve_credential_ref,
};
use chrono::Utc;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::model_gateway::BridgeOAuthSessionRecord;
use crate::state::AppState;

/// `GET /api/v0/inference-provider-presets`
pub async fn get_inference_provider_presets(State(state): State<AppState>) -> Json<Value> {
    if state.config.is_enterprise() {
        return Json(json!([]));
    }
    Json(serde_json::to_value(INFERENCE_PROVIDER_PRESETS).unwrap_or_else(|_| json!([])))
}

#[derive(Debug, Deserialize)]
pub struct ServerSettingsQuery {
    pub provider: Option<String>,
}

/// `GET /api/v0/server-settings?provider=<id>`
pub async fn get_server_settings(
    State(state): State<AppState>,
    Query(q): Query<ServerSettingsQuery>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Ok(Json(
            serde_json::to_value(WorkspaceModelGuard::enterprise_server_settings_view())
                .unwrap_or_else(|_| json!({})),
        ));
    }

    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    let settings_repo = ModelSettingsRepo::new(state.pool.clone());

    let stored = provider_repo.list().await?;
    let stored_map: BTreeMap<String, InferenceProvider> =
        stored.into_iter().map(|p| (p.id.clone(), p)).collect();

    let mut providers_view = Vec::new();
    for b in BUILTIN_CHAT_PROVIDERS {
        let rec = stored_map.get(b.id);
        let connected = rec.is_some_and(|r| r.credentials_enc.is_some() && r.enabled);
        providers_view.push(json!({
            "id": b.id,
            "presetId": b.id,
            "configured": rec.is_some(),
            "displayName": b.display_name,
            "apiFormat": b.default_api.as_str(),
            "baseUrl": rec.map(|r| r.base_url.as_str()).unwrap_or(b.base_url),
            "icon": b.icon,
            "authKind": b.auth_kind.as_str(),
            "poweredBy": b.powered_by,
            "isCustom": false,
            "connected": connected,
            "enabled": rec.map(|r| r.enabled).unwrap_or(false),
            "recommendedModels": b.recommended_models,
        }));
    }
    for rec in stored_map.values() {
        if find_builtin_provider(&rec.id).is_some() {
            continue;
        }
        let template_id = provider_template_id(&rec.id);
        let builtin = find_builtin_provider(template_id);
        let preset = find_preset(template_id);
        let api = InferenceApiFormat::parse(&rec.api_format)
            .unwrap_or(InferenceApiFormat::OpenaiCompletions);
        providers_view.push(json!({
            "id": rec.id,
            "presetId": preset.map(|p| p.id).or_else(|| builtin.map(|b| b.id)),
            "configured": true,
            "displayName": rec.display_name,
            "apiFormat": rec.api_format,
            "baseUrl": rec.base_url,
            "icon": preset.map(|p| p.icon).or_else(|| builtin.map(|b| b.icon)).unwrap_or_else(|| generic_icon_for_api(api)),
            "authKind": rec.auth_kind,
            "poweredBy": builtin.and_then(|b| b.powered_by),
            "recommendedModels": builtin.map(|b| b.recommended_models).unwrap_or_default(),
            "isCustom": rec.is_custom,
            "connected": rec.enabled && (rec.credentials_enc.is_some() || rec.auth_kind == "none"),
            "enabled": rec.enabled,
        }));
    }

    let inference = settings_repo.get_inference_selection().await?;
    let model_provider_id = q
        .provider
        .or_else(|| inference.as_ref().map(|i| i.provider_id.clone()))
        .unwrap_or_default();

    let models = if let Some(rec) = stored_map.get(&model_provider_id) {
        rec.models_json.clone()
    } else {
        json!([])
    };

    Ok(Json(json!({
        "inference": inference,
        "providers": providers_view,
        "models": models,
        "modelProviderId": model_provider_id,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddInferenceProviderRequest {
    pub preset_id: Option<String>,
    pub provider_id: Option<String>,
    pub name: Option<String>,
    pub api_format: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    #[serde(default)]
    pub no_auth: bool,
    #[serde(default)]
    pub models: Option<Vec<DiscoveredModel>>,
    #[serde(default)]
    pub skip_discovery: bool,
    #[serde(default)]
    pub account_slots: Option<Vec<AccountSlot>>,
}

fn new_profile_id(template_id: &str) -> String {
    format!("{template_id}.{}", uuid::Uuid::new_v4().simple())
}

async fn discover_catalog(
    state: &AppState,
    id: &str,
    api: InferenceApiFormat,
    url: &str,
    auth: &ProviderAuthMaterial,
) -> ApiResult<Vec<DiscoveredModel>> {
    match discover_provider_models(
        state.model_gateway.hub_client.http_client(),
        id,
        api,
        url,
        auth,
    )
    .await
    {
        Ok(models) => Ok(models),
        Err(e) if e.classification.category == ModelErrorCategory::AuthInvalid => {
            Err(ApiError::bad_request(
                "provider_key_rejected",
                "The provider rejected these credentials",
            ))
        }
        // Compatible endpoints may omit /models. Let the user enter an ID and run a real test.
        Err(_) => Ok(Vec::new()),
    }
}

/// `POST /api/v0/inference-providers`
pub async fn post_inference_provider(
    State(state): State<AppState>,
    Json(req): Json<AddInferenceProviderRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_providers",
    )?;

    let repo = InferenceProviderRepo::new(state.pool.clone());
    let preset = req.preset_id.as_deref().and_then(find_preset);
    let builtin = req.preset_id.as_deref().and_then(find_builtin_provider);
    if req.preset_id.is_some() && preset.is_none() && builtin.is_none() {
        return Err(ApiError::bad_request(
            "unknown_preset",
            "Unknown provider template",
        ));
    }
    let api_format = req
        .api_format
        .as_deref()
        .map(InferenceApiFormat::parse)
        .transpose()?
        .or_else(|| preset.map(|p| p.endpoints.default_api()))
        .or_else(|| builtin.map(|b| b.default_api))
        .unwrap_or(InferenceApiFormat::OpenaiCompletions);
    let default_url = if let Some(p) = preset {
        Some(p.endpoints.url_for(api_format).ok_or_else(|| {
            ApiError::bad_request(
                "unsupported_preset_protocol",
                "Protocol is unavailable for this template",
            )
        })?)
    } else if let Some(b) = builtin {
        if b.auth_kind != ProviderAuthKind::ApiKey || b.default_api != api_format || req.no_auth {
            return Err(ApiError::bad_request(
                "invalid_auth_method",
                "Use the built-in provider's authentication method and protocol",
            ));
        }
        Some(b.base_url)
    } else {
        None
    };
    let display_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| preset.map(|p| p.name))
        .or_else(|| builtin.map(|b| b.display_name))
        .ok_or_else(|| {
            ApiError::bad_request("invalid_provider_name", "Custom provider requires a name")
        })?
        .to_owned();
    let no_auth =
        req.no_auth || preset.is_some_and(|p| p.no_key() && api_format.is_openai_family());
    let raw_url = req.base_url.as_deref().or(default_url).ok_or_else(|| {
        ApiError::bad_request("invalid_base_url", "Custom provider requires 'baseUrl'")
    })?;
    let base_url = normalize_and_validate_base_url(raw_url, api_format, no_auth)?;

    // Only an explicit reconnect may replace an existing profile.
    let provider_id = if let Some(id) = req.provider_id {
        let existing = repo
            .get(&id)
            .await?
            .ok_or_else(|| ApiError::not_found("provider_not_found", "Provider not found"))?;
        let key = provider_template_id(&id);
        let stored_preset = find_preset(key)
            .map(|p| p.id)
            .or_else(|| find_builtin_provider(key).map(|b| b.id));
        if stored_preset != req.preset_id.as_deref() || (!existing.is_custom && builtin.is_none()) {
            return Err(ApiError::bad_request(
                "provider_template_mismatch",
                "Provider template cannot change on reconnect",
            ));
        }
        id
    } else {
        new_profile_id(req.preset_id.as_deref().unwrap_or("custom"))
    };

    let auth_kind = if no_auth {
        ProviderAuthKind::None
    } else {
        ProviderAuthKind::ApiKey
    };

    let effective_key = if no_auth {
        Some(BOTSEAT_NO_AUTH_KEY.to_owned())
    } else {
        req.api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    let discovered_models = if let Some(explicit) = req.models {
        explicit
    } else if req.skip_discovery {
        Vec::new()
    } else {
        let auth_mat = ProviderAuthMaterial {
            api_key: effective_key.clone(),
            ..Default::default()
        };
        discover_catalog(&state, &provider_id, api_format, &base_url, &auth_mat).await?
    };

    let now = Utc::now();
    let mut record = InferenceProvider {
        id: provider_id.clone(),
        display_name: display_name.clone(),
        api_format: api_format.as_str().to_owned(),
        base_url: base_url.clone(),
        auth_kind: auth_kind.as_str().to_owned(),
        credentials_enc: None,
        models_json: serde_json::to_value(&discovered_models).unwrap_or_else(|_| json!([])),
        is_custom: builtin.is_none(),
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    if effective_key.is_some() || req.account_slots.is_some() {
        let mut creds = serde_json::Map::new();
        creds.insert("kind".to_owned(), json!(auth_kind.as_str()));
        if let Some(key) = effective_key {
            creds.insert("apiKey".to_owned(), json!(key));
        }
        if let Some(slots) = req.account_slots {
            creds.insert(
                "accountSlots".to_owned(),
                serde_json::to_value(slots)
                    .map_err(|e| ApiError::bad_request("invalid_account_slots", e.to_string()))?,
            );
        }
        record.credentials_enc = Some(botseat_db::encrypt_secret(
            &state.config.auth_secret,
            Value::Object(creds).to_string().as_bytes(),
        )?);
    }
    let record = repo.upsert(&record).await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": record.id,
            "presetId": req.preset_id,
            "displayName": record.display_name,
            "apiFormat": record.api_format,
            "baseUrl": record.base_url,
            "authKind": record.auth_kind,
            "isCustom": record.is_custom,
            "enabled": record.enabled,
            "models": record.models_json,
        })),
    ))
}

/// `DELETE /api/v0/inference-custom-providers/:id`
pub async fn delete_custom_inference_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_providers",
    )?;
    let repo = InferenceProviderRepo::new(state.pool.clone());
    let deleted = repo.delete_custom(&id).await?;
    if !deleted {
        return Err(ApiError::not_found(
            "provider_not_found",
            format!("Custom inference provider '{id}' not found"),
        ));
    }
    Ok(Json(json!({ "deleted": true, "providerId": id })))
}

/// `DELETE /api/v0/inference-providers/:id`
pub async fn disconnect_inference_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_providers",
    )?;
    let repo = InferenceProviderRepo::new(state.pool.clone());
    let ok = repo.disconnect(&id).await?;
    Ok(Json(json!({ "disconnected": ok, "providerId": id })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchInferenceSettingsRequest {
    pub provider_id: String,
    pub model_id: String,
    #[serde(default = "default_reasoning_str")]
    pub reasoning: String,
    pub context_window_limit: Option<i64>,
    pub compaction_threshold_percent: Option<i32>,
}

fn default_reasoning_str() -> String {
    "medium".to_owned()
}

/// `PATCH /api/v0/server-settings/inference`
pub async fn patch_inference_settings(
    State(state): State<AppState>,
    Json(req): Json<PatchInferenceSettingsRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_settings",
    )?;

    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    let provider = provider_repo.get(&req.provider_id).await?.ok_or_else(|| {
        ApiError::bad_request(
            "provider_not_connected",
            format!("Inference provider '{}' is not connected", req.provider_id),
        )
    })?;
    if !provider.enabled || (provider.credentials_enc.is_none() && provider.auth_kind != "none") {
        return Err(ApiError::bad_request(
            "provider_not_connected",
            format!(
                "Inference provider '{}' has no active credentials",
                req.provider_id
            ),
        ));
    }

    let models: Vec<DiscoveredModel> =
        serde_json::from_value(provider.models_json.clone()).unwrap_or_default();
    let matched_model = if models.is_empty() {
        None
    } else {
        let found = models.iter().find(|m| m.id == req.model_id);
        if found.is_none() {
            return Err(ApiError::bad_request(
                "model_not_in_catalog",
                format!(
                    "Model '{}' not found in provider '{}' catalog",
                    req.model_id, req.provider_id
                ),
            ));
        }
        found
    };

    let reasoning_level = ReasoningLevel::parse(&req.reasoning)?;
    if let Some(m) = matched_model {
        let _ = validate_reasoning_level(reasoning_level, &m.reasoning_levels, &m.id)?;
    }

    let context_window_limit = match req.context_window_limit {
        Some(lim) => Some(validate_context_window_limit(
            lim,
            matched_model.and_then(|m| m.context_window),
        )?),
        None => None,
    };

    let compaction_threshold_percent = match req.compaction_threshold_percent {
        Some(pct) => Some(validate_compaction_threshold_percent(pct)?),
        None => Some(90),
    };

    let selection = InferenceSelectionSettings {
        provider_id: req.provider_id,
        model_id: req.model_id,
        reasoning: reasoning_level.as_str().to_owned(),
        context_window_limit,
        compaction_threshold_percent,
    };
    let settings_repo = ModelSettingsRepo::new(state.pool.clone());
    settings_repo.save_inference_selection(&selection).await?;

    Ok(Json(
        serde_json::to_value(&selection).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestInferenceRequest {
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning: Option<String>,
}

/// `POST /api/v0/server-settings/inference/test`
pub async fn test_inference_settings(
    State(state): State<AppState>,
    body: Option<Json<TestInferenceRequest>>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_test",
    )?;

    let req = body.map(|Json(v)| v).unwrap_or_default();
    let settings_repo = ModelSettingsRepo::new(state.pool.clone());
    let saved = settings_repo.get_inference_selection().await?;

    let provider_id = req
        .provider_id
        .or_else(|| saved.as_ref().map(|s| s.provider_id.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "inference_configuration",
                "No inference provider specified or saved",
            )
        })?;
    let model_id = req
        .model_id
        .or_else(|| saved.as_ref().map(|s| s.model_id.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "inference_configuration",
                "No inference model specified or saved",
            )
        })?;

    let provider_repo = InferenceProviderRepo::new(state.pool.clone());
    let mut provider = provider_repo.get(&provider_id).await?.ok_or_else(|| {
        ApiError::bad_request(
            "provider_not_connected",
            format!("Inference provider '{provider_id}' not found"),
        )
    })?;

    let api_format = InferenceApiFormat::parse(&provider.api_format)?;
    let mut refreshed_oauth = false;
    let proactive_auth =
        maybe_refresh_provider_oauth(&state, &provider_repo, &mut provider, false).await;
    let (mut pool, mut base_auth) =
        load_provider_account_pool(&state.config.auth_secret, &provider)?;
    if let Some(fresh_auth) = proactive_auth {
        refreshed_oauth = true;
        base_auth = fresh_auth;
        recover_default_slots_after_oauth_refresh(
            &provider_repo,
            &provider_id,
            &state.config.auth_secret,
            &mut pool,
        )
        .await;
    }
    let reasoning = req
        .reasoning
        .as_deref()
        .and_then(|r| ReasoningLevel::parse(r).ok());

    let started = Instant::now();
    let gw = &state.model_gateway.routed_gateway;
    let mut tried = HashSet::new();
    let mut last_err: Option<String> = None;
    let mut rejected = false;

    while let Some(slot) = pool.select_slot(&provider_id, Some("chat"), false, &tried, Utc::now()) {
        tried.insert(slot.profile_id.clone());
        let is_default_slot =
            slot.credential_ref.trim().is_empty() || slot.credential_ref.trim() == "default";
        let auth = match resolve_slot_auth_material(&base_auth, &slot) {
            Ok(mat) => mat,
            Err(err) => {
                last_err = Some(err);
                continue;
            }
        };

        let mut extra_headers = BTreeMap::new();
        if is_opencode_provider(&provider_id, &provider.base_url) {
            extra_headers.insert(
                OPENCODE_SESSION_HEADER.to_owned(),
                format!("botseat-probe-{provider_id}"),
            );
        }

        let res = gw
            .stream_turn(InferenceRequest {
                invocation_id: format!("probe-{}", botseat_core::new_uuid_v7()),
                provider_id: provider_id.clone(),
                api_format,
                base_url: provider.base_url.clone(),
                model_id: model_id.clone(),
                reasoning,
                max_tokens: Some(16),
                messages: vec![ChatMessage {
                    role: "user".to_owned(),
                    content: "Reply OK".to_owned(),
                    thinking: None,
                    thinking_signature: None,
                    source_provider: None,
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: Vec::new(),
                    images: Vec::new(),
                }],
                tools: Vec::new(),
                auth,
                extra_headers,
                fallback_record: None,
                cache_hints: None,
            })
            .await;

        match res {
            Ok(mut stream) => {
                let mut replied = false;
                let mut completed = false;
                let mut stream_err: Option<(ModelErrorCategory, Option<u64>, String)> = None;
                while let Some(ev) = stream.next().await {
                    match ev {
                        Ok(InferenceStreamEvent::TextDelta { delta }) => {
                            replied |= !delta.trim().is_empty();
                        }
                        Ok(InferenceStreamEvent::Done { finish_reason, .. }) => {
                            completed =
                                finish_reason.is_some_and(|reason| !reason.trim().is_empty());
                            break;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            stream_err = Some((
                                e.classification.category,
                                e.classification.retry_after_secs,
                                e.message,
                            ));
                            break;
                        }
                    }
                }
                if let Some((cat, retry_after, msg)) = stream_err {
                    if cat == ModelErrorCategory::AuthInvalid && is_default_slot && !refreshed_oauth
                    {
                        refreshed_oauth = true;
                        if let Some(fresh_auth) = maybe_refresh_provider_oauth(
                            &state,
                            &provider_repo,
                            &mut provider,
                            true,
                        )
                        .await
                        {
                            base_auth = fresh_auth;
                            tried.remove(&slot.profile_id);
                            continue;
                        }
                    }
                    if is_account_pool_failover_category(cat) {
                        persist_account_pool_failure(
                            &provider_repo,
                            &provider_id,
                            &state.config.auth_secret,
                            &mut pool,
                            &slot.profile_id,
                            cat,
                            retry_after,
                            &msg,
                        )
                        .await;
                        rejected = cat == ModelErrorCategory::AuthInvalid;
                        last_err = Some(msg);
                        continue;
                    }
                    return Ok(Json(json!({
                        "ok": false,
                        "providerId": provider_id,
                        "modelId": model_id,
                        "profileId": slot.profile_id,
                        "error": msg,
                    })));
                }
                if !replied || !completed {
                    return Ok(Json(json!({
                        "ok": false,
                        "providerId": provider_id,
                        "modelId": model_id,
                        "error": "The model returned an empty or incomplete reply",
                    })));
                }
                let latency_ms = started.elapsed().as_millis() as u64;
                return Ok(Json(json!({
                    "ok": true,
                    "providerId": provider_id,
                    "modelId": model_id,
                    "profileId": slot.profile_id,
                    "latencyMs": latency_ms,
                })));
            }
            Err(err) => {
                if err.classification.category == ModelErrorCategory::AuthInvalid
                    && is_default_slot
                    && !refreshed_oauth
                {
                    refreshed_oauth = true;
                    if let Some(fresh_auth) =
                        maybe_refresh_provider_oauth(&state, &provider_repo, &mut provider, true)
                            .await
                    {
                        base_auth = fresh_auth;
                        tried.remove(&slot.profile_id);
                        continue;
                    }
                }
                if is_account_pool_failover_category(err.classification.category) {
                    persist_account_pool_failure(
                        &provider_repo,
                        &provider_id,
                        &state.config.auth_secret,
                        &mut pool,
                        &slot.profile_id,
                        err.classification.category,
                        err.classification.retry_after_secs,
                        &err.message,
                    )
                    .await;
                    rejected = err.classification.category == ModelErrorCategory::AuthInvalid;
                    last_err = Some(err.message);
                    continue;
                }
                return Ok(Json(json!({
                    "ok": false,
                    "providerId": provider_id,
                    "modelId": model_id,
                    "profileId": slot.profile_id,
                    "error": err.message,
                })));
            }
        }
    }

    Ok(Json(json!({
        "ok": false,
        "providerId": provider_id,
        "modelId": model_id,
        "rejected": rejected,
        "error": last_err.unwrap_or_else(|| "No healthy account slots available for provider".to_owned()),
    })))
}

// ---- 5-State Auth Sessions (`FP-062`) ----

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartAuthSessionRequest {
    #[serde(default = "default_auth_method")]
    pub method: String,
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub create_profile: bool,
}

fn default_auth_method() -> String {
    "api_key".to_owned()
}

/// `POST /api/v0/inference-providers/:id/auth-sessions`
pub async fn start_auth_session(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
    body: Option<Json<StartAuthSessionRequest>>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_auth_sessions",
    )?;
    let req = body.map(|Json(v)| v).unwrap_or(StartAuthSessionRequest {
        method: default_auth_method(),
        redirect_uri: None,
        create_profile: false,
    });
    let method = match req.method.trim().to_ascii_lowercase().as_str() {
        "api_key" => AuthMethod::ApiKey,
        "oauth" => AuthMethod::Oauth,
        other => {
            return Err(ApiError::bad_request(
                "invalid_auth_method",
                format!("Unsupported auth method '{other}'"),
            ));
        }
    };

    let provider_id = if req.create_profile {
        let template = find_builtin_provider(&provider_id)
            .ok_or_else(|| ApiError::bad_request("unknown_preset", "Unknown built-in provider"))?;
        if template.auth_kind.as_str() != req.method.trim().to_ascii_lowercase() {
            return Err(ApiError::bad_request(
                "invalid_auth_method",
                "Unsupported authentication method for this template",
            ));
        }
        new_profile_id(template.id)
    } else {
        provider_id
    };

    if method == AuthMethod::Oauth
        && provider_template_id(&provider_id) == "google-ai-ultra"
        && let Some(pi_bridge) = state.model_gateway.routed_gateway.pi_bridge()
    {
        let (raw, lease) = pi_bridge
            .oauth_session_start(&provider_id)
            .await
            .map_err(|e| ApiError::bad_request("auth_session_error", e.message))?;
        let bridge_session_id = raw
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiError::custom(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "pi_bridge_error",
                    "pi-model-bridge oauth session start missing sessionId",
                    false,
                )
            })?
            .to_owned();
        let session_id = format!("pi-auth-{}", botseat_core::new_uuid_v7());
        let view = map_bridge_oauth_session_view(&session_id, &provider_id, &raw);
        let is_terminal = view.status.is_terminal();
        let mut sessions = state.model_gateway.bridge_oauth_sessions.lock().await;
        prune_bridge_oauth_sessions(&mut sessions);
        sessions.insert(
            session_id,
            BridgeOAuthSessionRecord {
                provider_id,
                bridge_session_id,
                profile_name: None,
                created_at: Utc::now(),
                persisted: false,
                lease: if is_terminal { None } else { lease },
            },
        );
        return Ok((
            StatusCode::CREATED,
            Json(serde_json::to_value(&view).unwrap_or_else(|_| json!({}))),
        ));
    }

    let view = state
        .model_gateway
        .auth_sessions
        .start_session(&provider_id, method, req.redirect_uri.as_deref())
        .await
        .map_err(|e| ApiError::conflict("auth_session_conflict", e))?;

    Ok((
        StatusCode::CREATED,
        Json(serde_json::to_value(&view).unwrap_or_else(|_| json!({}))),
    ))
}

/// `GET /api/v0/inference-provider-auth-sessions/:sid`
pub async fn get_auth_session(
    State(state): State<AppState>,
    Path(sid): Path<String>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_auth_sessions",
    )?;
    if let Some((provider_id, bridge_sid, profile_name, already_persisted)) = {
        let mut sessions = state.model_gateway.bridge_oauth_sessions.lock().await;
        prune_bridge_oauth_sessions(&mut sessions);
        sessions.get(&sid).map(|r| {
            (
                r.provider_id.clone(),
                r.bridge_session_id.clone(),
                r.profile_name.clone(),
                r.persisted,
            )
        })
    } {
        let pi_bridge = state
            .model_gateway
            .routed_gateway
            .pi_bridge()
            .ok_or_else(|| {
                ApiError::custom(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "pi_bridge_unavailable",
                    "pi-model-bridge unavailable for active OAuth session",
                    true,
                )
            })?;
        let raw = pi_bridge
            .oauth_session_get(&bridge_sid)
            .await
            .map_err(|e| ApiError::not_found("auth_session_not_found", e.message))?;
        let view = finalize_bridge_oauth_session_if_connected(
            &state,
            &sid,
            &provider_id,
            profile_name.as_deref(),
            already_persisted,
            false,
            &raw,
        )
        .await?;
        return Ok(Json(
            serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
        ));
    }
    let view = state
        .model_gateway
        .auth_sessions
        .get_session(&sid)
        .await
        .ok_or_else(|| ApiError::not_found("auth_session_not_found", "Auth session not found"))?;
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespondAuthSessionRequest {
    #[serde(default)]
    pub value: String,
    pub credentials: Option<Value>,
    #[serde(default)]
    pub discover_models: bool,
    pub profile_name: Option<String>,
}

/// `POST /api/v0/inference-provider-auth-sessions/:sid/respond`
pub async fn respond_auth_session(
    State(state): State<AppState>,
    Path(sid): Path<String>,
    Json(req): Json<RespondAuthSessionRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_auth_sessions",
    )?;
    if let Some((provider_id, bridge_sid, profile_name, already_persisted)) = {
        let mut sessions = state.model_gateway.bridge_oauth_sessions.lock().await;
        if let Some(rec) = sessions.get_mut(&sid) {
            if req.profile_name.is_some() {
                rec.profile_name = req.profile_name.clone();
            }
            Some((
                rec.provider_id.clone(),
                rec.bridge_session_id.clone(),
                rec.profile_name.clone(),
                rec.persisted,
            ))
        } else {
            None
        }
    } {
        let pi_bridge = state
            .model_gateway
            .routed_gateway
            .pi_bridge()
            .ok_or_else(|| {
                ApiError::custom(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "pi_bridge_unavailable",
                    "pi-model-bridge unavailable for active OAuth session",
                    true,
                )
            })?;
        let raw = pi_bridge
            .oauth_session_respond(&bridge_sid, &req.value)
            .await
            .map_err(|e| ApiError::bad_request("auth_session_error", e.message))?;
        let view = finalize_bridge_oauth_session_if_connected(
            &state,
            &sid,
            &provider_id,
            profile_name.as_deref(),
            already_persisted,
            req.discover_models,
            &raw,
        )
        .await?;
        return Ok(Json(json!(view)));
    }
    let sessions = &state.model_gateway.auth_sessions;
    let outcome = sessions
        .prepare_response_at(&sid, &req.value, Utc::now())
        .await
        .map_err(|e| ApiError::bad_request("auth_session_error", e))?;
    let mut view = outcome.view;
    if let Some(creds) = outcome.credentials {
        let prepared = prepare_session_provider(
            &state,
            &view.provider_id,
            creds,
            req.discover_models,
            req.profile_name.as_deref(),
        )
        .await;
        let _completion = sessions.lock_completion(&sid).await.ok_or_else(|| {
            ApiError::not_found("auth_session_not_found", "Auth session not found")
        })?;
        if let Some(cancelled) = sessions.get_session(&sid).await
            && cancelled.status == botseat_messaging::AuthSessionStatus::Cancelled
        {
            return Ok(Json(json!(cancelled)));
        }
        let result = match prepared {
            Ok(record) => InferenceProviderRepo::new(state.pool.clone())
                .upsert(&record)
                .await
                .map_err(ApiError::from),
            Err(e) => Err(e),
        };
        view = sessions
            .finish_response(&sid, result.is_ok())
            .await
            .map_err(|e| ApiError::bad_request("auth_session_error", e))?;
        result?;
    }
    Ok(Json(json!(view)))
}

async fn prepare_session_provider(
    state: &AppState,
    provider_id: &str,
    creds: Value,
    discover_models: bool,
    profile_name: Option<&str>,
) -> ApiResult<InferenceProvider> {
    let repo = InferenceProviderRepo::new(state.pool.clone());
    let mut record = match repo.get(provider_id).await? {
        Some(mut record) => {
            if !record.is_custom
                && record.id == "opencode"
                && record.base_url.trim_end_matches('/') == "https://opencode.ai/zen/v1"
                && let Some(builtin) = find_builtin_provider(provider_id)
            {
                record.base_url = builtin.base_url.to_owned();
            }
            record
        }
        None => {
            let builtin = find_builtin_provider(provider_template_id(provider_id))
                .ok_or_else(|| ApiError::not_found("provider_not_found", "Provider not found"))?;
            let now = Utc::now();
            InferenceProvider {
                id: provider_id.to_owned(),
                display_name: profile_name
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(builtin.display_name)
                    .to_owned(),
                api_format: builtin.default_api.as_str().to_owned(),
                base_url: builtin.base_url.to_owned(),
                auth_kind: builtin.auth_kind.as_str().to_owned(),
                credentials_enc: None,
                models_json: if builtin.id == "google-ai-ultra" {
                    json!(botseat_messaging::google_ai_ultra_plan_catalog())
                } else {
                    json!([])
                },
                is_custom: false,
                enabled: true,
                created_at: now,
                updated_at: now,
            }
        }
    };
    record.credentials_enc = Some(botseat_db::encrypt_secret(
        &state.config.auth_secret,
        creds.to_string().as_bytes(),
    )?);
    record.enabled = true;
    if discover_models {
        let auth = extract_provider_auth(&state.config.auth_secret, &record)?;
        let models = discover_catalog(
            state,
            &record.id,
            InferenceApiFormat::parse(&record.api_format)?,
            &record.base_url,
            &auth,
        )
        .await?;
        if !models.is_empty() {
            record.models_json = json!(models);
        }
    }
    Ok(record)
}

/// `DELETE /api/v0/inference-provider-auth-sessions/:sid`
pub async fn cancel_auth_session(
    State(state): State<AppState>,
    Path(sid): Path<String>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "inference_auth_sessions",
    )?;
    let bridge_rec = {
        let mut sessions = state.model_gateway.bridge_oauth_sessions.lock().await;
        sessions.remove(&sid)
    };
    if let Some(rec) = bridge_rec {
        let raw = if let Some(pi_bridge) = state.model_gateway.routed_gateway.pi_bridge() {
            pi_bridge
                .oauth_session_cancel(&rec.bridge_session_id)
                .await
                .unwrap_or_else(|_| json!({ "status": "cancelled" }))
        } else {
            json!({ "status": "cancelled" })
        };
        let mut view = map_bridge_oauth_session_view(&sid, &rec.provider_id, &raw);
        view.status = AuthSessionStatus::Cancelled;
        return Ok(Json(
            serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
        ));
    }
    let view = state
        .model_gateway
        .auth_sessions
        .cancel(&sid)
        .await
        .ok_or_else(|| ApiError::not_found("auth_session_not_found", "Auth session not found"))?;
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
    ))
}

fn prune_bridge_oauth_sessions(sessions: &mut HashMap<String, BridgeOAuthSessionRecord>) {
    let cutoff = Utc::now() - chrono::Duration::minutes(30);
    sessions.retain(|_, rec| rec.created_at > cutoff);
}

fn map_bridge_oauth_session_view(
    session_id: &str,
    provider_id: &str,
    raw: &Value,
) -> AuthSessionView {
    let status = match raw
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("waiting")
    {
        "running" => AuthSessionStatus::Running,
        "connected" => AuthSessionStatus::Connected,
        "failed" => AuthSessionStatus::Failed,
        "cancelled" => AuthSessionStatus::Cancelled,
        _ => AuthSessionStatus::Waiting,
    };
    let authorization_url = raw
        .get("authorizationUrl")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let device_code = raw
        .get("deviceCode")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let prompt = raw
        .get("prompt")
        .and_then(Value::as_object)
        .map(|p| AuthPrompt {
            kind: p
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("manual_code")
                .to_owned(),
            message: p
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            options: p
                .get("options")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        });
    let notices = raw
        .get("notices")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|n| {
                    let title = n
                        .get("title")
                        .or_else(|| n.get("message"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    let url = n.get("url").and_then(Value::as_str).map(str::to_owned);
                    Some(AuthNotice { title, url })
                })
                .collect()
        })
        .unwrap_or_default();
    let messages = raw
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let powered_by = raw
        .get("poweredBy")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            if provider_template_id(provider_id) == "google-ai-ultra" {
                Some("pi".to_owned())
            } else {
                None
            }
        });
    let error = raw.get("error").and_then(Value::as_str).map(str::to_owned);
    let now = Utc::now();
    AuthSessionView {
        session_id: session_id.to_owned(),
        provider_id: provider_id.to_owned(),
        method: AuthMethod::Oauth,
        status,
        authorization_url,
        device_code,
        prompt,
        notices,
        messages,
        powered_by,
        error,
        created_at: now,
        updated_at: now,
    }
}

async fn finalize_bridge_oauth_session_if_connected(
    state: &AppState,
    session_id: &str,
    provider_id: &str,
    profile_name: Option<&str>,
    already_persisted: bool,
    discover_models: bool,
    raw: &Value,
) -> ApiResult<AuthSessionView> {
    let view = map_bridge_oauth_session_view(session_id, provider_id, raw);
    if view.status == AuthSessionStatus::Connected
        && !already_persisted
        && let Some(creds) = raw.get("credentials").cloned()
    {
        let record =
            prepare_session_provider(state, provider_id, creds, discover_models, profile_name)
                .await?;
        InferenceProviderRepo::new(state.pool.clone())
            .upsert(&record)
            .await?;
        let mut sessions = state.model_gateway.bridge_oauth_sessions.lock().await;
        if let Some(rec) = sessions.get_mut(session_id) {
            rec.persisted = true;
            rec.lease = None;
        }
    } else if view.status.is_terminal() {
        let mut sessions = state.model_gateway.bridge_oauth_sessions.lock().await;
        if let Some(rec) = sessions.get_mut(session_id) {
            rec.lease = None;
        }
    }
    Ok(view)
}

pub fn extract_provider_auth(
    auth_secret: &[u8],
    provider: &InferenceProvider,
) -> ApiResult<ProviderAuthMaterial> {
    let creds = InferenceProviderRepo::decrypt_credentials_json(auth_secret, provider)?;
    let mut mat = ProviderAuthMaterial::default();
    if let Some(val) = creds {
        mat.api_key = val.get("apiKey").and_then(Value::as_str).map(str::to_owned);
        mat.oauth_access_token = val
            .get("access")
            .or_else(|| val.get("accessToken"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        mat.chatgpt_account_id = val
            .get("chatgptAccountId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(dpop_val) = val.get("dpopKey") {
            mat.dpop_key = serde_json::from_value(dpop_val.clone()).ok();
        }
        mat.dpop_nonce = val
            .get("dpopNonce")
            .and_then(Value::as_str)
            .map(str::to_owned);
    } else if provider.auth_kind == "none" {
        mat.api_key = Some(BOTSEAT_NO_AUTH_KEY.to_owned());
    }
    Ok(mat)
}

pub fn is_account_pool_failover_category(cat: ModelErrorCategory) -> bool {
    matches!(
        cat,
        ModelErrorCategory::RateLimited
            | ModelErrorCategory::AccountQuotaExhausted
            | ModelErrorCategory::AuthInvalid
    )
}

/// Load a provider's persistent `AccountPool` from encrypted `inference_providers.credentials_enc`,
/// seamlessly wrapping legacy single-account credentials as `priority = 0` `"default"` slot.
pub fn load_provider_account_pool(
    auth_secret: &[u8],
    provider: &InferenceProvider,
) -> ApiResult<(AccountPool, ProviderAuthMaterial)> {
    let base_auth = extract_provider_auth(auth_secret, provider)?;
    if let Some(slots_val) =
        InferenceProviderRepo::decrypt_account_slots_json(auth_secret, provider)?
        && let Ok(mut slots) = serde_json::from_value::<Vec<AccountSlot>>(slots_val)
        && !slots.is_empty()
    {
        for s in &mut slots {
            if s.provider_id.is_empty() {
                s.provider_id = provider.id.clone();
            }
        }
        return Ok((AccountPool::new(slots), base_auth));
    }

    let default_ref = if base_auth.oauth_access_token.is_some() || base_auth.api_key.is_some() {
        "default".to_owned()
    } else {
        format!("api_key:{BOTSEAT_NO_AUTH_KEY}")
    };
    Ok((
        AccountPool::from_legacy_single(provider.id.clone(), default_ref),
        base_auth,
    ))
}

/// Resolve an `AccountSlot`'s `credential_ref` into a `ProviderAuthMaterial`, preserving
/// subscription metadata (`chatgpt_account_id`, `dpop_key`, `dpop_nonce`).
pub fn resolve_slot_auth_material(
    base_auth: &ProviderAuthMaterial,
    slot: &AccountSlot,
) -> Result<ProviderAuthMaterial, String> {
    if slot.credential_ref.trim().is_empty() || slot.credential_ref.trim() == "default" {
        return Ok(base_auth.clone());
    }
    let default_secret = base_auth
        .oauth_access_token
        .as_deref()
        .or(base_auth.api_key.as_deref());
    let auth_store = HashMap::new();
    let resolved = resolve_credential_ref(&slot.credential_ref, default_secret, &auth_store)?;
    let mut out = base_auth.clone();
    match resolved {
        ResolvedCredential::ApiKey(k) => {
            out.api_key = Some(k);
            out.oauth_access_token = None;
        }
        ResolvedCredential::OAuthToken(tok) => {
            out.oauth_access_token = Some(tok);
        }
    }
    Ok(out)
}

/// Record a slot failure in `pool` and persist the updated health/cooldown state back to
/// `inference_providers.credentials_enc` in PostgreSQL 17.
#[allow(clippy::too_many_arguments)]
pub async fn persist_account_pool_failure(
    repo: &InferenceProviderRepo,
    provider_id: &str,
    auth_secret: &[u8],
    pool: &mut AccountPool,
    profile_id: &str,
    category: ModelErrorCategory,
    retry_after_secs: Option<u64>,
    error_msg: &str,
) {
    pool.record_failure(
        provider_id,
        profile_id,
        category,
        retry_after_secs,
        error_msg,
        Utc::now(),
    );
    match serde_json::to_value(pool.slots()) {
        Ok(slots_val) => {
            if let Err(err) = repo
                .save_account_slots_json(provider_id, auth_secret, slots_val)
                .await
            {
                tracing::warn!(
                    provider_id,
                    profile_id,
                    error = %err,
                    "Failed persisting AccountPool slot health update to PostgreSQL"
                );
            }
        }
        Err(err) => {
            tracing::warn!(
                provider_id,
                profile_id,
                error = %err,
                "Failed serializing AccountPool slots"
            );
        }
    }
}

async fn maybe_refresh_provider_oauth(
    state: &AppState,
    provider_repo: &InferenceProviderRepo,
    provider: &mut InferenceProvider,
    force_refresh: bool,
) -> Option<ProviderAuthMaterial> {
    let creds =
        InferenceProviderRepo::decrypt_credentials_json(&state.config.auth_secret, provider)
            .ok()
            .flatten()?;
    let stored = parse_stored_oauth_credentials(&creds)?;
    if !force_refresh && !stored.needs_proactive_refresh(Utc::now()) {
        return None;
    }

    if provider_template_id(&provider.id) == "google-ai-ultra"
        && let Some(pi_bridge) = state.model_gateway.routed_gateway.pi_bridge()
    {
        match pi_bridge
            .oauth_refresh(&json!({
                "providerId": "google-ai-ultra",
                "credentials": creds,
            }))
            .await
        {
            Ok(resp) => {
                let refreshed = resp.get("credentials").unwrap_or(&resp);
                let mut merged_map = creds.as_object().cloned().unwrap_or_default();
                if let Some(obj) = refreshed.as_object() {
                    for (k, v) in obj {
                        merged_map.insert(k.clone(), v.clone());
                    }
                    merged_map.remove("expiresAt");
                }
                let merged = Value::Object(merged_map);
                if let Ok(updated) = provider_repo
                    .save_credentials_json(&provider.id, &state.config.auth_secret, &merged)
                    .await
                {
                    *provider = updated;
                }
                return extract_provider_auth(&state.config.auth_secret, provider).ok();
            }
            Err(err) => {
                tracing::warn!(
                    provider_id = %provider.id,
                    force_refresh,
                    error = %err.message,
                    "Pi bridge OAuth token refresh failed"
                );
                return None;
            }
        }
    }

    match state
        .model_gateway
        .auth_sessions
        .refresh_provider_oauth(&provider.id, &stored.bundle)
        .await
    {
        Ok(refreshed) => {
            let merged = merge_refreshed_oauth_credentials(&creds, &refreshed);
            match provider_repo
                .save_credentials_json(&provider.id, &state.config.auth_secret, &merged)
                .await
            {
                Ok(updated) => {
                    *provider = updated;
                }
                Err(err) => {
                    tracing::warn!(
                        provider_id = %provider.id,
                        error = %err,
                        "Refreshed OAuth token but failed persisting updated credentials"
                    );
                }
            }
            let mut mat =
                extract_provider_auth(&state.config.auth_secret, provider).unwrap_or_default();
            mat.oauth_access_token = Some(refreshed.access);
            if refreshed.chatgpt_account_id.is_some() {
                mat.chatgpt_account_id = refreshed.chatgpt_account_id;
            }
            if refreshed.dpop_key.is_some() {
                mat.dpop_key = refreshed.dpop_key;
            }
            if refreshed.dpop_nonce.is_some() {
                mat.dpop_nonce = refreshed.dpop_nonce;
            }
            Some(mat)
        }
        Err(err) => {
            tracing::warn!(
                provider_id = %provider.id,
                force_refresh,
                error = %err,
                "Automatic OAuth token refresh failed"
            );
            None
        }
    }
}

async fn recover_default_slots_after_oauth_refresh(
    repo: &InferenceProviderRepo,
    provider_id: &str,
    auth_secret: &[u8],
    pool: &mut AccountPool,
) {
    let mut updated_slots = pool.slots().to_vec();
    let mut changed = false;
    for slot in &mut updated_slots {
        let is_default =
            slot.credential_ref.trim().is_empty() || slot.credential_ref.trim() == "default";
        if is_default && slot.health_state != AccountHealthState::Healthy {
            slot.health_state = AccountHealthState::Healthy;
            slot.cooldown_until = None;
            slot.last_error = None;
            changed = true;
        }
    }
    if changed {
        *pool = AccountPool::new(updated_slots.clone());
        if let Ok(slots_val) = serde_json::to_value(&updated_slots) {
            let _ = repo
                .save_account_slots_json(provider_id, auth_secret, slots_val)
                .await;
        }
    }
}
