//! Real streaming `/api/internal/acp-model-proxy/{*path}` implementation (`runtime_ports::LlmGateway`).
//!
//! - True chunk-by-chunk streaming pass-through (`bytes_stream()` -> `Body::from_stream`) with
//!   incremental SSE / JSON usage extraction so streaming latency is preserved.
//! - Personal space: resolves active provider from `system_settings('inference')` + persistent
//!   PG17 `AccountPool` (automatic slot failover on 429/402/401/403) + RFC 9449 DPoP header
//!   signing for `google-interactions`.
//! - Enterprise space: strictly authorizes `acp` capability slot via Hub (`authorize-invocation`),
//!   forwards to `${gatewayUrl}/v1/{subpath}` (Fail-Closed, ZERO personal fallback!).
//! - Derives `task_kind` dynamically from call context headers (`x-botseat-task-kind` or
//!   `classify_usage_task_type`) instead of hardcoding `"cloud_computer"`, and logs structured
//!   `tracing::warn!` on usage persistence errors.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use botseat_core::enums::{AccountingStatus, JobQueueName, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::{
    BOTSEAT_CLIENT_USER_AGENT, BOTSEAT_NO_AUTH_KEY, OPENCODE_SESSION_HEADER, classify_model_error,
    is_opencode_provider,
};
use botseat_core::model_governance::{UsageClassificationInput, classify_usage_task_type};
use botseat_core::models::{EnqueueJob, ModelUsageRecord};
use botseat_db::{InferenceProviderRepo, JobQueueRepo, ModelSettingsRepo, ModelUsageRepo};
use botseat_messaging::{ProviderAuthMaterial, sign_dpop_proof};
use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::model_gateway::hub_client::HubModelClient;
use crate::model_gateway::inference_routes::{
    is_account_pool_failover_category, load_provider_account_pool, persist_account_pool_failure,
    resolve_slot_auth_material,
};
use crate::runtime_ports::LlmGateway;

const MAX_NON_SSE_USAGE_SNIFF_BYTES: usize = 256 * 1024;

pub struct WorkerLlmGateway {
    pool: PgPool,
    config: Arc<ServerConfig>,
    hub_client: Arc<HubModelClient>,
}

impl WorkerLlmGateway {
    pub fn new(pool: PgPool, config: Arc<ServerConfig>, hub_client: Arc<HubModelClient>) -> Self {
        Self {
            pool,
            config,
            hub_client,
        }
    }
}

#[async_trait]
impl LlmGateway for WorkerLlmGateway {
    async fn proxy_acp_request(
        &self,
        method: Method,
        subpath: &str,
        headers: HeaderMap,
        body: Bytes,
    ) -> ApiResult<Response> {
        let header_bot_id = headers
            .get("x-botseat-bot-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| uuid::Uuid::parse_str(s.trim()).ok());
        let header_run_id = headers
            .get("x-botseat-run-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| uuid::Uuid::parse_str(s.trim()).ok());
        let inv_id = headers
            .get("x-botseat-invocation-id")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| header_run_id.map(|rid| format!("acp-{rid}")))
            .unwrap_or_else(|| format!("acp-{}", new_uuid_v7()));
        let member_id = headers
            .get("x-botseat-member-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                if self.config.is_enterprise() {
                    self.config
                        .enterprise_owner_user_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "local-owner".to_owned());
        let capability = headers
            .get("x-botseat-capability-slot")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("acp")
            .to_owned();
        let task_kind = resolve_acp_task_kind(&headers, &capability);

        let client = self.hub_client.http_client();
        let reqwest_method = reqwest::Method::from_bytes(method.as_str().as_bytes())
            .unwrap_or(reqwest::Method::POST);

        let (upstream, provider_id, model_id, space_mode, space_id) = if self.config.is_enterprise()
        {
            // Enterprise space: Fail-Closed through Hub `acp` capability slot; NEVER read local providers!
            let lease = self
                .hub_client
                .authorize_invocation(&self.config, &capability, &member_id, &inv_id)
                .await?;
            let clean_sub = subpath.trim_start_matches('/').trim_start_matches("v1/");
            let url = format!("{}/v1/{clean_sub}", lease.gateway_url.trim_end_matches('/'));
            let mut h = HubModelClient::build_lease_headers(&lease);
            if let Some(ct) = headers.get("content-type")
                && let Ok(val) = reqwest::header::HeaderValue::from_bytes(ct.as_bytes())
            {
                h.insert(reqwest::header::CONTENT_TYPE, val);
            }
            let resp = client
                .request(reqwest_method, &url)
                .headers(h)
                .body(body.to_vec())
                .send()
                .await
                .map_err(|e| {
                    ApiError::unavailable(
                        "hub_unreachable",
                        format!("Enterprise Hub ACP proxy unreachable: {e}"),
                    )
                })?;
            (
                resp,
                "hub-managed".to_owned(),
                String::new(),
                SpaceType::Enterprise,
                self.config.effective_space_id(),
            )
        } else {
            let settings_repo = ModelSettingsRepo::new(self.pool.clone());
            let provider_repo = InferenceProviderRepo::new(self.pool.clone());
            let sel = settings_repo
                .get_inference_selection()
                .await?
                .ok_or_else(|| {
                    ApiError::unavailable(
                        "acp_model_proxy_not_configured",
                        "No active personal inference model configured for ACP proxy",
                    )
                })?;
            let prov = provider_repo.get(&sel.provider_id).await?.ok_or_else(|| {
                ApiError::unavailable(
                    "provider_not_connected",
                    format!("Active provider '{}' not found", sel.provider_id),
                )
            })?;

            let clean_sub = subpath.trim_start_matches('/');
            let base = prov.base_url.trim_end_matches('/');
            let url = if base.ends_with("/v1") && clean_sub.starts_with("v1/") {
                format!("{base}/{}", clean_sub.trim_start_matches("v1/"))
            } else {
                format!("{base}/{clean_sub}")
            };

            let (mut account_pool, base_auth) =
                load_provider_account_pool(&self.config.auth_secret, &prov)?;
            let mut tried = HashSet::new();
            let mut chosen_resp: Option<reqwest::Response> = None;
            let mut last_resp: Option<reqwest::Response> = None;

            while let Some(slot) =
                account_pool.select_slot(&prov.id, Some(&capability), false, &tried, Utc::now())
            {
                tried.insert(slot.profile_id.clone());
                let auth = match resolve_slot_auth_material(&base_auth, &slot) {
                    Ok(a) => a,
                    Err(_) => continue,
                };
                let fallback_session_id = if let Some(bot_id) = header_bot_id {
                    format!("botseat-bot-{bot_id}")
                } else if let Some(run_id) = header_run_id {
                    format!("botseat-run-{run_id}")
                } else {
                    format!("botseat-{inv_id}")
                };
                let fwd_headers = build_personal_acp_headers(
                    &headers,
                    &prov.id,
                    &prov.base_url,
                    &prov.api_format,
                    reqwest_method.as_str(),
                    &url,
                    &fallback_session_id,
                    &auth,
                )?;

                let resp = client
                    .request(reqwest_method.clone(), &url)
                    .headers(fwd_headers)
                    .body(body.to_vec())
                    .send()
                    .await
                    .map_err(|e| {
                        ApiError::unavailable(
                            "acp_upstream_unreachable",
                            format!("ACP upstream request failed: {e}"),
                        )
                    })?;

                let code = resp.status().as_u16();
                if matches!(code, 401 | 402 | 403 | 429) {
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    let err_cat = classify_model_error(Some(code), None, "", retry_after).category;
                    if is_account_pool_failover_category(err_cat) {
                        persist_account_pool_failure(
                            &provider_repo,
                            &prov.id,
                            &self.config.auth_secret,
                            &mut account_pool,
                            &slot.profile_id,
                            err_cat,
                            retry_after,
                            &format!("ACP upstream HTTP {code}"),
                        )
                        .await;
                        // Check if another healthy slot exists before discarding response
                        if account_pool
                            .select_slot(&prov.id, Some(&capability), false, &tried, Utc::now())
                            .is_some()
                        {
                            continue;
                        }
                    }
                    last_resp = Some(resp);
                    break;
                }

                chosen_resp = Some(resp);
                break;
            }

            let resp = chosen_resp.or(last_resp).ok_or_else(|| {
                ApiError::unavailable(
                    "acp_no_healthy_account",
                    format!(
                        "No healthy account slot available for provider '{}'",
                        sel.provider_id
                    ),
                )
            })?;

            (
                resp,
                sel.provider_id,
                sel.model_id,
                SpaceType::Personal,
                self.config.effective_space_id(),
            )
        };

        let status =
            StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let resp_ct = upstream
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        let is_sse = resp_ct.to_ascii_lowercase().contains("text/event-stream");

        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
        let pool_for_usage = self.pool.clone();
        let inv_id_bg = inv_id.clone();

        // Spawn true streaming pass-through task: forwards every chunk immediately and extracts
        // usage incrementally without buffering the whole response before sending headers/chunks.
        tokio::spawn(async move {
            let mut byte_stream = upstream.bytes_stream();
            let mut sniffer = IncrementalUsageSniffer::new(is_sse);

            while let Some(item) = byte_stream.next().await {
                match item {
                    Ok(chunk) => {
                        sniffer.observe(&chunk);
                        if tx.send(Ok(chunk)).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                        break;
                    }
                }
            }

            let extracted = sniffer.finish();
            let now = Utc::now();
            let mut ownership_epoch = 1_i32;
            if let Some(rid) = header_run_id
                && let Ok(Some(ep)) =
                    sqlx::query_scalar::<_, i32>("SELECT ownership_epoch FROM runs WHERE id = $1")
                        .bind(rid)
                        .fetch_optional(&pool_for_usage)
                        .await
            {
                ownership_epoch = ep;
            } else if let Some(bid) = header_bot_id
                && let Ok(Some(ep)) =
                    sqlx::query_scalar::<_, i32>("SELECT ownership_epoch FROM bots WHERE id = $1")
                        .bind(bid)
                        .fetch_optional(&pool_for_usage)
                        .await
            {
                ownership_epoch = ep;
            }
            let usage_repo = ModelUsageRepo::new(pool_for_usage.clone());
            if let Err(err) = usage_repo
                .record_usage_idempotent(&ModelUsageRecord {
                    id: new_uuid_v7(),
                    invocation_id: inv_id_bg.clone(),
                    space_mode,
                    space_id: space_id.clone(),
                    owner_user_id: member_id.clone(),
                    bot_id: header_bot_id,
                    ownership_epoch,
                    run_id: header_run_id,
                    subagent_id: None,
                    capability: capability.clone(),
                    task_kind,
                    runtime_engine: "acp".to_owned(),
                    adapter_id: Some("acp-model-proxy".to_owned()),
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                    accounting_status: extracted.status,
                    input_tokens: extracted.input_tokens,
                    output_tokens: extracted.output_tokens,
                    cache_read_tokens: extracted.cache_read_tokens,
                    cache_write_tokens: extracted.cache_write_tokens,
                    reasoning_tokens: extracted.reasoning_tokens,
                    cost_micros: None,
                    reported_to_hub_at: None,
                    created_at: now,
                })
                .await
            {
                tracing::warn!(
                    invocation_id = %inv_id_bg,
                    error = %err,
                    "Failed recording ACP proxy model usage"
                );
            }
            let mut usage_job = EnqueueJob::new(
                JobQueueName::TranscriptProject,
                serde_json::json!({
                    "event": "usage.reported",
                    "payload": {
                        "invocationId": inv_id_bg,
                        "spaceMode": space_mode.as_str(),
                        "spaceId": space_id,
                        "ownerUserId": member_id,
                        "botId": header_bot_id,
                        "runId": header_run_id,
                        "subagentId": null,
                        "capability": capability,
                        "runtimeEngine": "acp",
                        "adapterId": "acp-model-proxy",
                        "providerId": provider_id,
                        "modelId": model_id,
                        "accountingStatus": extracted.status.as_str(),
                        "inputTokens": extracted.input_tokens,
                        "outputTokens": extracted.output_tokens,
                        "cacheReadTokens": extracted.cache_read_tokens,
                        "cacheWriteTokens": extracted.cache_write_tokens,
                        "reasoningTokens": extracted.reasoning_tokens,
                        "costMicros": null,
                        "createdAt": now,
                    }
                }),
            );
            usage_job.dedupe_key = Some(format!("usage:{inv_id_bg}"));
            let _ = JobQueueRepo::new(pool_for_usage)
                .enqueue_deduped(&usage_job)
                .await;
        });

        let mut builder = Response::builder().status(status);
        if let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(b"content-type"),
            HeaderValue::from_str(&resp_ct),
        ) {
            builder = builder.header(n, v);
        }
        if is_sse {
            builder = builder.header("cache-control", "no-cache");
        }
        builder
            .body(Body::from_stream(ReceiverStream::new(rx)))
            .map_err(|e| ApiError::unavailable("response_build_error", e.to_string()))
    }
}

#[allow(clippy::too_many_arguments)]
fn build_personal_acp_headers(
    incoming: &HeaderMap,
    provider_id: &str,
    base_url: &str,
    api_format: &str,
    method: &str,
    target_url: &str,
    fallback_session_id: &str,
    auth: &ProviderAuthMaterial,
) -> ApiResult<reqwest::header::HeaderMap> {
    let mut h = reqwest::header::HeaderMap::new();
    if let Some(ct) = incoming.get("content-type")
        && let Ok(val) = reqwest::header::HeaderValue::from_bytes(ct.as_bytes())
    {
        h.insert(reqwest::header::CONTENT_TYPE, val);
    }

    if let Some(ua) = incoming
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Ok(val) = reqwest::header::HeaderValue::from_str(ua)
    {
        h.insert(reqwest::header::USER_AGENT, val);
    } else if let Ok(val) = reqwest::header::HeaderValue::from_str(BOTSEAT_CLIENT_USER_AGENT) {
        h.insert(reqwest::header::USER_AGENT, val);
    }

    let is_opencode = is_opencode_provider(provider_id, base_url);
    if is_opencode {
        let session_val = incoming
            .get(OPENCODE_SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_session_id);
        if let Ok(val) = reqwest::header::HeaderValue::from_str(session_val) {
            h.insert(
                reqwest::header::HeaderName::from_static(OPENCODE_SESSION_HEADER),
                val,
            );
        }
    }

    if api_format == "anthropic-messages" {
        h.insert(
            reqwest::header::HeaderName::from_static("anthropic-version"),
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
        if let Some(tok) = auth.oauth_access_token.as_deref() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {tok}")) {
                h.insert(reqwest::header::AUTHORIZATION, v);
            }
            h.insert(
                reqwest::header::HeaderName::from_static("anthropic-beta"),
                reqwest::header::HeaderValue::from_static("oauth-2025-04-20"),
            );
        } else if let Some(key) = auth.api_key.as_deref() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(key) {
                h.insert(reqwest::header::HeaderName::from_static("x-api-key"), v);
            }
            if is_opencode
                && let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
            {
                h.insert(reqwest::header::AUTHORIZATION, v);
            }
        }
    } else if api_format == "google-interactions" {
        if let Some(tok) = auth.oauth_access_token.as_deref() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("DPoP {tok}")) {
                h.insert(reqwest::header::AUTHORIZATION, v);
            }
            if let Some(dpop_key) = auth.dpop_key.as_ref() {
                let proof = sign_dpop_proof(
                    dpop_key,
                    method,
                    target_url,
                    auth.dpop_nonce.as_deref(),
                    Some(tok),
                )
                .map_err(|e| {
                    ApiError::bad_request(
                        "dpop_signing_failed",
                        format!("Failed signing DPoP proof for ACP proxy: {e}"),
                    )
                })?;
                if let Ok(v) = reqwest::header::HeaderValue::from_str(&proof) {
                    h.insert(reqwest::header::HeaderName::from_static("dpop"), v);
                }
            }
        } else if let Some(key) = auth.api_key.as_deref()
            && let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
        {
            h.insert(reqwest::header::AUTHORIZATION, v);
        }
    } else {
        let tok = auth
            .oauth_access_token
            .as_deref()
            .or(auth.api_key.as_deref())
            .unwrap_or(BOTSEAT_NO_AUTH_KEY);
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {tok}")) {
            h.insert(reqwest::header::AUTHORIZATION, v);
        }
        if let Some(acct) = auth.chatgpt_account_id.as_deref()
            && let Ok(v) = reqwest::header::HeaderValue::from_str(acct)
        {
            h.insert(
                reqwest::header::HeaderName::from_static("chatgpt-account-id"),
                v,
            );
        }
    }
    Ok(h)
}

fn resolve_acp_task_kind(headers: &HeaderMap, capability: &str) -> String {
    if let Some(explicit) = headers
        .get("x-botseat-task-kind")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| matches!(*s, "chat" | "routine" | "cloud_computer" | "other"))
    {
        return explicit.to_owned();
    }
    let run_origin = headers
        .get("x-botseat-run-origin")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_routine_origin = headers
        .get("x-botseat-routine-origin")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));
    let used_cloud_computer_tool = headers
        .get("x-botseat-used-cloud-computer")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));
    let has_chat = headers.get("x-botseat-bot-id").is_some()
        || run_origin.is_some_and(|o| matches!(o, "dm" | "chat" | "group" | "channel"));

    classify_usage_task_type(&UsageClassificationInput {
        capability,
        run_origin,
        has_routine_origin,
        used_cloud_computer_tool,
        has_chat_channel_or_bot: has_chat || (!used_cloud_computer_tool && !has_routine_origin),
    })
    .as_str()
    .to_owned()
}

#[derive(Debug)]
struct ExtractedUsage {
    status: AccountingStatus,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cache_read_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
}

struct IncrementalUsageSniffer {
    is_sse: bool,
    sse_line_buf: String,
    json_buf: Vec<u8>,
    json_overflowed: bool,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cache_read_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
}

impl IncrementalUsageSniffer {
    fn new(is_sse: bool) -> Self {
        Self {
            is_sse,
            sse_line_buf: String::new(),
            json_buf: Vec::new(),
            json_overflowed: false,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
        }
    }

    fn observe(&mut self, chunk: &[u8]) {
        if self.is_sse {
            let text = String::from_utf8_lossy(chunk);
            self.sse_line_buf.push_str(&text);
            while let Some(pos) = self.sse_line_buf.find('\n') {
                let line = self.sse_line_buf[..pos].trim_end_matches('\r').to_owned();
                self.sse_line_buf.drain(..=pos);
                if let Some(data) = line.strip_prefix("data:") {
                    let trimmed = data.trim();
                    if !trimmed.is_empty()
                        && trimmed != "[DONE]"
                        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                    {
                        self.merge_json_usage(&val);
                    }
                }
            }
        } else if !self.json_overflowed {
            if self.json_buf.len() + chunk.len() <= MAX_NON_SSE_USAGE_SNIFF_BYTES {
                self.json_buf.extend_from_slice(chunk);
            } else {
                self.json_overflowed = true;
                self.json_buf.clear();
            }
        }
    }

    fn merge_json_usage(&mut self, val: &Value) {
        // Direct `usage`, Responses `response.usage`, Anthropic `message.usage`, Google `usageMetadata`
        let candidates = [
            val.get("usage"),
            val.pointer("/response/usage"),
            val.pointer("/message/usage"),
            val.get("usageMetadata"),
        ];
        for cand in candidates.into_iter().flatten() {
            if let Some(inp) = cand
                .get("prompt_tokens")
                .or_else(|| cand.get("input_tokens"))
                .or_else(|| cand.get("promptTokenCount"))
                .and_then(Value::as_i64)
            {
                self.input_tokens = Some(inp);
            }
            if let Some(out) = cand
                .get("completion_tokens")
                .or_else(|| cand.get("output_tokens"))
                .or_else(|| cand.get("candidatesTokenCount"))
                .and_then(Value::as_i64)
            {
                self.output_tokens = Some(out);
            }
            if let Some(cr) = cand
                .pointer("/prompt_tokens_details/cached_tokens")
                .or_else(|| cand.pointer("/input_tokens_details/cached_tokens"))
                .or_else(|| cand.get("cache_read_input_tokens"))
                .or_else(|| cand.get("cachedContentTokenCount"))
                .and_then(Value::as_i64)
            {
                self.cache_read_tokens = Some(cr);
            }
            if let Some(cw) = cand
                .get("cache_creation_input_tokens")
                .and_then(Value::as_i64)
            {
                self.cache_write_tokens = Some(cw);
            }
            if let Some(rt) = cand
                .pointer("/completion_tokens_details/reasoning_tokens")
                .or_else(|| cand.pointer("/output_tokens_details/reasoning_tokens"))
                .or_else(|| cand.get("thoughtsTokenCount"))
                .and_then(Value::as_i64)
            {
                self.reasoning_tokens = Some(rt);
            }
        }
    }

    fn finish(mut self) -> ExtractedUsage {
        if self.is_sse {
            let rem = self.sse_line_buf.trim().to_owned();
            if let Some(data) = rem.strip_prefix("data:")
                && let Ok(val) = serde_json::from_str::<Value>(data.trim())
            {
                self.merge_json_usage(&val);
            }
        } else if !self.json_overflowed
            && !self.json_buf.is_empty()
            && let Ok(val) = serde_json::from_slice::<Value>(&self.json_buf)
        {
            self.merge_json_usage(&val);
        }

        let status = if self.input_tokens.is_some() || self.output_tokens.is_some() {
            AccountingStatus::Known
        } else {
            AccountingStatus::Unknown
        };
        ExtractedUsage {
            status,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_acp_headers_preserve_and_populate_opencode_headers() {
        let auth = ProviderAuthMaterial {
            api_key: Some("oc_sk_proxy".to_owned()),
            ..Default::default()
        };

        // 1. Preserves incoming User-Agent and x-opencode-session and adds Bearer on Anthropic Messages
        let mut incoming = HeaderMap::new();
        incoming.insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        incoming.insert(
            axum::http::header::USER_AGENT,
            HeaderValue::from_static("MyHarness/2.0"),
        );
        incoming.insert(
            HeaderName::from_static(OPENCODE_SESSION_HEADER),
            HeaderValue::from_static("ses_existing_123"),
        );

        let out = build_personal_acp_headers(
            &incoming,
            "opencode-go-api-anthropic",
            "https://opencode.ai/inference/go/anthropic",
            "anthropic-messages",
            "POST",
            "https://opencode.ai/inference/go/anthropic/v1/messages",
            "botseat-bot-fallback",
            &auth,
        )
        .unwrap();

        assert_eq!(
            out.get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some("MyHarness/2.0")
        );
        assert_eq!(
            out.get(OPENCODE_SESSION_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("ses_existing_123")
        );
        assert_eq!(
            out.get("x-api-key").and_then(|v| v.to_str().ok()),
            Some("oc_sk_proxy")
        );
        assert_eq!(
            out.get(reqwest::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer oc_sk_proxy")
        );

        // 2. Falls back to BotSeat UA and stable fallback session when incoming headers omit them
        let empty_in = HeaderMap::new();
        let fallback = build_personal_acp_headers(
            &empty_in,
            "opencode",
            "https://opencode.ai/inference/openai/v1",
            "openai-completions",
            "POST",
            "https://opencode.ai/inference/openai/v1/chat/completions",
            "botseat-bot-42",
            &auth,
        )
        .unwrap();
        assert_eq!(
            fallback
                .get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some(BOTSEAT_CLIENT_USER_AGENT)
        );
        assert_eq!(
            fallback
                .get(OPENCODE_SESSION_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("botseat-bot-42")
        );
    }
}
