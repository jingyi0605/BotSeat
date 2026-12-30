//! Server-side Web Provider settings, live connectivity check (with stale-secret discard),
//! advisory-lock runtime dispatch, and enterprise Hub web proxy forwarding (`FP-063`).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::HeaderMap;
use botseat_core::model_governance::WorkspaceModelGuard;
use botseat_core::web_tools::{WebScheduleStrategy, WebToolKind, WebToolSchedule};
use botseat_db::{ModelSettingsRepo, WebProviderCheckRecord, WebProviderSecretMutation};
use botseat_messaging::web_tools::{fetch_with_provider, search_with_provider};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::model_gateway::resolve_internal_enterprise_member_id;
use crate::state::AppState;

/// `GET /api/v0/server-settings/web-providers`
pub async fn get_web_providers(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Ok(Json(json!({
            "enterpriseManaged": true,
            "mode": "hub_proxy",
            "search": { "strategy": "failover", "providers": [], "cursor": 0 },
            "fetch": { "strategy": "failover", "providers": [], "cursor": 0 },
            "searchProviders": [],
            "fetchProviders": [],
        })));
    }
    let repo = ModelSettingsRepo::new(state.pool.clone());
    let view = repo.get_web_providers_public().await?;
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchWebScheduleInput {
    pub strategy: WebScheduleStrategy,
    pub providers: Vec<String>,
    #[serde(default)]
    pub cursor: i64,
    #[serde(default)]
    pub selected: Option<Option<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchWebProviderKeyInput {
    pub tool: WebToolKind,
    pub provider: String,
    pub api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchWebProvidersRequest {
    pub search: Option<PatchWebScheduleInput>,
    pub fetch: Option<PatchWebScheduleInput>,
    #[serde(default)]
    pub keys: Vec<PatchWebProviderKeyInput>,
}

/// `PATCH /api/v0/server-settings/web-providers`
pub async fn patch_web_providers(
    State(state): State<AppState>,
    Json(req): Json<PatchWebProvidersRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "web_providers",
    )?;

    let new_search = req.search.map(|s| {
        (
            WebToolSchedule {
                strategy: s.strategy,
                providers: s.providers,
                cursor: s.cursor,
            },
            s.selected,
        )
    });
    let new_fetch = req.fetch.map(|f| {
        (
            WebToolSchedule {
                strategy: f.strategy,
                providers: f.providers,
                cursor: f.cursor,
            },
            f.selected,
        )
    });
    let mutations: Vec<WebProviderSecretMutation> = req
        .keys
        .into_iter()
        .map(|k| WebProviderSecretMutation {
            tool: k.tool,
            provider: k.provider,
            api_key: k.api_key,
        })
        .collect();

    let repo = ModelSettingsRepo::new(state.pool.clone());
    let view = repo
        .patch_web_providers_atomic(&state.config.auth_secret, new_search, new_fetch, &mutations)
        .await?;
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckWebProviderRequest {
    pub tool: WebToolKind,
    pub provider: String,
    pub query: Option<String>,
    pub url: Option<String>,
}

/// `POST /api/v0/server-settings/web-providers/check`
pub async fn check_web_provider(
    State(state): State<AppState>,
    Json(req): Json<CheckWebProviderRequest>,
) -> ApiResult<Json<Value>> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "web_providers_check",
    )?;

    let repo = ModelSettingsRepo::new(state.pool.clone());
    let (api_key, fp) = repo
        .get_web_provider_credential(req.tool, &req.provider, &state.config.auth_secret)
        .await?;
    if req.tool.provider_requires_key(&req.provider) && api_key.is_none() {
        return Err(ApiError::bad_request(
            "invalid_web_provider_settings",
            format!("Provider '{}' has no stored API key", req.provider),
        ));
    }

    let client = state.model_gateway.hub_client.http_client();
    let check_res: Result<String, String> = match req.tool {
        WebToolKind::Search => {
            let key = api_key.as_deref().unwrap_or_default();
            let q = req.query.as_deref().unwrap_or("botseat connectivity check");
            search_with_provider(
                client,
                &req.provider,
                key,
                q,
                &state.model_gateway.web_search_endpoints,
            )
            .await
            .map(|r| format!("Returned {} results", r.results.len()))
        }
        WebToolKind::Fetch => {
            let target = req.url.as_deref().unwrap_or("https://example.com/");
            fetch_with_provider(
                client,
                &req.provider,
                api_key.as_deref(),
                target,
                &state.model_gateway.web_fetch_endpoints,
            )
            .await
            .map(|r| format!("Fetched {} chars", r.content.len()))
        }
    };

    let record = match check_res {
        Ok(msg) => WebProviderCheckRecord {
            status: "passed".to_owned(),
            message: msg,
            checked_at: Utc::now(),
        },
        Err(err) => WebProviderCheckRecord {
            status: "failed".to_owned(),
            message: err,
            checked_at: Utc::now(),
        },
    };

    let persisted = repo
        .record_web_provider_check_if_fresh(req.tool, &req.provider, fp.as_deref(), record.clone())
        .await?;

    Ok(Json(json!({
        "tool": req.tool,
        "provider": req.provider,
        "status": record.status,
        "message": record.message,
        "checkedAt": record.checked_at,
        "persisted": persisted,
    })))
}

#[derive(Debug, Deserialize)]
pub struct RuntimePlanQuery {
    pub tool: WebToolKind,
}

/// `GET /api/internal/web-providers/runtime?tool=search|fetch`
pub async fn get_internal_web_runtime(
    State(state): State<AppState>,
    Query(q): Query<RuntimePlanQuery>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Ok(Json(json!({
            "mode": "hub_proxy",
            "tool": q.tool,
            "proxyPath": format!("/api/internal/web-providers/hub-proxy/{}", q.tool.as_str()),
        })));
    }
    let repo = ModelSettingsRepo::new(state.pool.clone());
    let plan = repo
        .acquire_web_runtime_plan(q.tool, &state.config.auth_secret)
        .await?;
    let providers: Vec<Value> = plan
        .providers
        .into_iter()
        .map(|p| {
            json!({
                "provider": p.provider,
                "apiKey": p.api_key,
            })
        })
        .collect();
    Ok(Json(json!({
        "mode": "direct",
        "strategy": plan.strategy,
        "cursorAfter": plan.cursor_after,
        "providers": providers,
    })))
}

/// `POST /api/internal/web-providers/hub-proxy/{tool}` — Enterprise Hub web search/fetch proxy (Fail-Closed).
pub async fn post_internal_web_hub_proxy(
    State(state): State<AppState>,
    Path(tool): Path<String>,
    headers: HeaderMap,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if !state.config.is_enterprise() {
        return Err(ApiError::bad_request(
            "invalid_space_mode",
            "Hub web proxy is only available in enterprise spaces",
        ));
    }
    let subpath = match tool.as_str() {
        "search" => "web/search",
        "fetch" => "web/fetch",
        other => {
            return Err(ApiError::bad_request(
                "invalid_web_tool",
                format!("Unsupported web tool '{other}'"),
            ));
        }
    };
    let member_id = resolve_internal_enterprise_member_id(
        &state,
        &headers,
        auth.as_ref().map(|Extension(a)| a),
        body.get("memberId").and_then(Value::as_str),
    )
    .await?;
    let inv_id = format!("web-{}", botseat_core::new_uuid_v7());
    let lease = state
        .model_gateway
        .hub_client
        .authorize_invocation(&state.config, "chat", &member_id, &inv_id)
        .await?;
    let out = state
        .model_gateway
        .hub_client
        .forward_gateway_json(&lease, subpath, &body)
        .await?;
    Ok(Json(out))
}
