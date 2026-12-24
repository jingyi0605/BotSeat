//! Pure Rust streaming adapters for all 4 LLM wire protocols (+ 2 subscription variants)
//! and Enterprise Hub Fail-Closed gateway forwarding (`FP-060`).
//!
//! Supported protocols:
//! - `openai-completions` (`POST {base}/chat/completions`, split `finish_reason` + trailing `usage` chunk safe)
//! - `openai-responses` & `openai-codex-responses` (`POST {base}/responses`, `output_item.added` name tracking)
//! - `anthropic-messages` (`POST {base}/v1/messages`, `max_tokens > thinking.budget_tokens`, `message_start` usage accumulation)
//! - `google-generative-ai` (`POST {base}/models/{id}:streamGenerateContent?alt=sse`, `systemInstruction` & `tools`)
//! - `google-interactions` (`POST {base}/v1beta/interactions:createPerUserQuota`, RFC 9449 DPoP + `use_dpop_nonce` retry)

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::inference::{
    BOTSEAT_CLIENT_USER_AGENT, BOTSEAT_NO_AUTH_KEY, InferenceApiFormat, InferenceFallbackRecord,
    ModelErrorCategory, OPENCODE_SESSION_HEADER, ReasoningLevel, classify_model_error,
    is_opencode_provider, sanitize_error_message,
};
use botseat_core::tool_contracts::{canonical_json_string, sha256_short_hex};
use futures_util::StreamExt;
use reqwest::header::{
    AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER, USER_AGENT,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::{info, warn};

use crate::catalog::discover_provider_models;
use crate::gateway::{
    ChatMessage, DiscoveredModel, EnterpriseHubLease, GatewayError, InferenceEventStream,
    InferenceRequest, InferenceStreamEvent, ModelStreamGateway, ProviderAuthMaterial, UsageMetrics,
};
use crate::oauth_dpop::sign_dpop_proof;
use crate::stream::SseParser;

const MAX_DPOP_NONCE_RETRIES: usize = 2;

#[derive(Debug, Clone)]
pub struct PureRustGateway {
    client: reqwest::Client,
}

impl Default for PureRustGateway {
    fn default() -> Self {
        Self::new()
    }
}

impl PureRustGateway {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(BOTSEAT_CLIENT_USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .build()
            .expect("build reqwest client");
        Self { client }
    }

    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// Forward an inference request strictly through the Enterprise Hub unified gateway
    /// (`${gateway_url}/v1/chat/completions`), Fail-Closed on any connectivity or lease error.
    /// NEVER emits `OUTCOMEGO_*` / `x-outcomego-*` headers or falls back to personal providers.
    pub async fn stream_enterprise_hub(
        &self,
        lease: &EnterpriseHubLease,
        model_hint: Option<&str>,
        messages: &[ChatMessage],
        reasoning: Option<ReasoningLevel>,
    ) -> Result<InferenceEventStream, GatewayError> {
        if lease.gateway_url.trim().is_empty() || lease.execution_lease.trim().is_empty() {
            return Err(GatewayError::simple(
                ModelErrorCategory::PolicyUnconfirmed,
                "Missing enterprise Hub execution lease or gateway URL",
            ));
        }

        let url = format!(
            "{}/v1/chat/completions",
            lease.gateway_url.trim_end_matches('/')
        );
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        insert_header(
            &mut headers,
            "x-hub-execution-lease",
            &lease.execution_lease,
        );
        insert_header(
            &mut headers,
            "x-botseat-capability-slot",
            &lease.capability_slot,
        );
        insert_header(
            &mut headers,
            "x-botseat-invocation-id",
            &lease.invocation_id,
        );
        insert_header(
            &mut headers,
            "x-botseat-enterprise-id",
            &lease.enterprise_id,
        );
        insert_header(&mut headers, "x-botseat-member-id", &lease.member_id);
        if let Some(tok) = lease.invocation_token.as_deref() {
            insert_header(&mut headers, "authorization", &format!("Bearer {tok}"));
        }

        let mut body = json!({
            "model": model_hint.unwrap_or("hub-managed"),
            "stream": true,
            "stream_options": { "include_usage": true },
            "messages": encode_openai_chat_messages(messages),
        });
        if let Some(r) = reasoning
            && r != ReasoningLevel::Off
        {
            body["reasoning_effort"] = json!(r.as_str());
        }

        let resp = self
            .client
            .post(&url)
            .headers(headers)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                GatewayError::simple(
                    ModelErrorCategory::HubUnreachable,
                    format!("Enterprise Hub gateway unreachable: {e}"),
                )
            })?;

        if !resp.status().is_success() {
            return Err(map_upstream_error(resp, &[]).await);
        }

        Ok(spawn_sse_decoder(
            resp,
            InferenceApiFormat::OpenaiCompletions,
            None,
        ))
    }

    async fn send_google_interactions_with_dpop(
        &self,
        req: &InferenceRequest,
        url: &str,
        body: &Value,
    ) -> Result<reqwest::Response, GatewayError> {
        let access = req.auth.oauth_access_token.as_deref().ok_or_else(|| {
            GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                "google-interactions requires an OAuth access token",
            )
        })?;
        let dpop_key = req.auth.dpop_key.as_ref().ok_or_else(|| {
            GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                "google-interactions requires an ECDSA P-256 dpopKey",
            )
        })?;

        let mut nonce = req.auth.dpop_nonce.clone();
        for attempt in 0..=MAX_DPOP_NONCE_RETRIES {
            let proof = sign_dpop_proof(dpop_key, "POST", url, Some(access), nonce.as_deref())
                .map_err(|e| GatewayError::simple(ModelErrorCategory::AuthInvalid, e))?;

            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            insert_header(&mut headers, "authorization", &format!("DPoP {access}"));
            insert_header(&mut headers, "dpop", &proof);
            for (k, v) in &req.extra_headers {
                insert_header(&mut headers, k, v);
            }

            let resp = self
                .client
                .post(url)
                .headers(headers)
                .json(body)
                .send()
                .await
                .map_err(|e| {
                    GatewayError::simple(
                        ModelErrorCategory::TransientNetwork,
                        format!("Upstream network error: {e}"),
                    )
                })?;

            if resp.status().is_success() {
                return Ok(resp);
            }

            let dpop_nonce_hdr = resp
                .headers()
                .get("dpop-nonce")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let status = resp.status();
            let err_text = resp.text().await.unwrap_or_default();

            if attempt < MAX_DPOP_NONCE_RETRIES
                && err_text.to_ascii_lowercase().contains("use_dpop_nonce")
                && dpop_nonce_hdr.is_some()
            {
                nonce = dpop_nonce_hdr;
                continue;
            }

            let secrets = collect_secrets(&req.auth);
            let cls = classify_model_error(
                Some(status.as_u16()),
                extract_error_code(&err_text).as_deref(),
                &err_text,
                None,
            );
            let safe = sanitize_error_message(&err_text, &secrets);
            return Err(GatewayError::from_classification(cls, safe));
        }

        Err(GatewayError::simple(
            ModelErrorCategory::AuthInvalid,
            "DPoP nonce negotiation exhausted",
        ))
    }
}

#[async_trait]
impl ModelStreamGateway for PureRustGateway {
    async fn stream_turn(
        &self,
        req: InferenceRequest,
    ) -> Result<InferenceEventStream, GatewayError> {
        let base = req.base_url.trim_end_matches('/');
        let secrets = collect_secrets(&req.auth);

        match req.api_format {
            InferenceApiFormat::GoogleInteractions => {
                let url = if base.ends_with("/v1beta") {
                    format!("{base}/interactions:createPerUserQuota")
                } else {
                    format!("{base}/v1beta/interactions:createPerUserQuota")
                };
                let body = encode_google_body(&req);
                let resp = self
                    .send_google_interactions_with_dpop(&req, &url, &body)
                    .await?;
                Ok(spawn_sse_decoder(
                    resp,
                    req.api_format,
                    req.fallback_record.clone(),
                ))
            }
            _ => {
                let (url, headers, body, injected_cache_ext) =
                    build_wire_request_with_options(&req, base, true);
                let (tools_sha, system_sha) =
                    compute_outbound_request_fingerprint(req.api_format, &body);
                info!(
                    invocation_id = %req.invocation_id,
                    provider_id = %req.provider_id,
                    model_id = %req.model_id,
                    api_format = %req.api_format.as_str(),
                    tools_sha = %tools_sha,
                    system_sha = %system_sha,
                    frozen_prefix_sha = req
                        .cache_hints
                        .as_ref()
                        .and_then(|h| h.frozen_prefix_sha.as_deref())
                        .unwrap_or(""),
                    compaction_epoch = req
                        .cache_hints
                        .as_ref()
                        .and_then(|h| h.compaction_epoch)
                        .unwrap_or(0),
                    cache_ext_injected = injected_cache_ext,
                    "outbound_llm_request_fingerprint"
                );
                let resp = self
                    .client
                    .post(&url)
                    .headers(headers.clone())
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| {
                        GatewayError::simple(
                            ModelErrorCategory::TransientNetwork,
                            sanitize_error_message(
                                &format!("Upstream request failed: {e}"),
                                &secrets,
                            ),
                        )
                    })?;

                let resp = if !resp.status().is_success()
                    && injected_cache_ext
                    && matches!(resp.status().as_u16(), 400 | 422)
                {
                    let status_code = resp.status().as_u16();
                    let err_preview = resp.text().await.unwrap_or_default();
                    warn!(
                        invocation_id = %req.invocation_id,
                        provider_id = %req.provider_id,
                        status = status_code,
                        error_preview = %sanitize_error_message(&err_preview, &secrets),
                        "Compatible proxy rejected prompt cache extension fields; retrying same turn without cache extensions"
                    );
                    let (retry_url, retry_headers, retry_body, _) =
                        build_wire_request_with_options(&req, base, false);
                    let retry_resp = self
                        .client
                        .post(&retry_url)
                        .headers(retry_headers)
                        .json(&retry_body)
                        .send()
                        .await
                        .map_err(|e| {
                            GatewayError::simple(
                                ModelErrorCategory::TransientNetwork,
                                sanitize_error_message(
                                    &format!("Upstream cache-downgrade retry failed: {e}"),
                                    &secrets,
                                ),
                            )
                        })?;
                    if !retry_resp.status().is_success() {
                        return Err(map_upstream_error(retry_resp, &secrets).await);
                    }
                    retry_resp
                } else if !resp.status().is_success() {
                    return Err(map_upstream_error(resp, &secrets).await);
                } else {
                    resp
                };

                Ok(spawn_sse_decoder(
                    resp,
                    req.api_format,
                    req.fallback_record.clone(),
                ))
            }
        }
    }

    async fn list_models(
        &self,
        provider_id: &str,
        api_format: InferenceApiFormat,
        base_url: &str,
        auth: &ProviderAuthMaterial,
    ) -> Result<Vec<DiscoveredModel>, GatewayError> {
        discover_provider_models(&self.client, provider_id, api_format, base_url, auth).await
    }
}

/// Compute `(tools_sha, system_sha)` directly from the actual serialized outbound LLM request body
/// (`Spec 004.2` §5.3).
pub fn compute_outbound_request_fingerprint(
    api_format: InferenceApiFormat,
    body: &Value,
) -> (String, String) {
    let tools_val = body.get("tools").cloned().unwrap_or(Value::Null);
    let tools_sha = sha256_short_hex(&canonical_json_string(&tools_val));

    let system_val = match api_format {
        InferenceApiFormat::OpenaiCompletions => body
            .get("messages")
            .and_then(Value::as_array)
            .map(|arr| {
                let sys: Vec<&Value> = arr
                    .iter()
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
                    .collect();
                json!(sys)
            })
            .unwrap_or(Value::Null),
        InferenceApiFormat::OpenaiResponses | InferenceApiFormat::OpenaiCodexResponses => body
            .get("input")
            .and_then(Value::as_array)
            .map(|arr| {
                let sys: Vec<&Value> = arr
                    .iter()
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
                    .collect();
                json!(sys)
            })
            .unwrap_or(Value::Null),
        InferenceApiFormat::AnthropicMessages => body.get("system").cloned().unwrap_or(Value::Null),
        InferenceApiFormat::GoogleGenerativeAi | InferenceApiFormat::GoogleInteractions => body
            .get("systemInstruction")
            .cloned()
            .unwrap_or(Value::Null),
    };
    let system_sha = sha256_short_hex(&canonical_json_string(&system_val));
    (tools_sha, system_sha)
}

/// Compute `uncached_input_tokens` cleanly across protocol usage accounting semantics:
/// - Anthropic: `input_tokens` is ALREADY uncached (cache read/creation are separate counters).
/// - OpenAI / Google: `input_tokens` includes `cache_read_tokens`, so subtract `cache_read_tokens`.
pub fn compute_uncached_input_tokens(
    api_format: InferenceApiFormat,
    usage: &UsageMetrics,
) -> Option<i64> {
    let input = usage.input_tokens?;
    match api_format {
        InferenceApiFormat::AnthropicMessages => Some(input.max(0)),
        InferenceApiFormat::OpenaiCompletions
        | InferenceApiFormat::OpenaiResponses
        | InferenceApiFormat::OpenaiCodexResponses
        | InferenceApiFormat::GoogleGenerativeAi
        | InferenceApiFormat::GoogleInteractions => Some(
            input
                .saturating_sub(usage.cache_read_tokens.unwrap_or(0))
                .max(0),
        ),
    }
}

fn attach_anthropic_cache_control(msg: &mut Value) -> bool {
    let Some(content) = msg.get_mut("content") else {
        return false;
    };
    match content {
        Value::String(text) => {
            let owned = text.clone();
            *content = json!([{
                "type": "text",
                "text": owned,
                "cache_control": { "type": "ephemeral" }
            }]);
            true
        }
        Value::Array(blocks) => {
            if let Some(last) = blocks.last_mut()
                && let Some(obj) = last.as_object_mut()
            {
                obj.insert("cache_control".to_owned(), json!({ "type": "ephemeral" }));
                return true;
            }
            false
        }
        _ => false,
    }
}

#[cfg(test)]
fn build_wire_request(req: &InferenceRequest, base: &str) -> (String, HeaderMap, Value) {
    let (url, headers, body, _) = build_wire_request_with_options(req, base, true);
    (url, headers, body)
}

fn build_wire_request_with_options(
    req: &InferenceRequest,
    base: &str,
    include_cache_extensions: bool,
) -> (String, HeaderMap, Value, bool) {
    let mut headers = HeaderMap::new();
    let mut cache_ext_injected = false;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    for (k, v) in &req.extra_headers {
        insert_header(&mut headers, k, v);
    }
    if !headers.contains_key(USER_AGENT) {
        insert_header(&mut headers, USER_AGENT.as_str(), BOTSEAT_CLIENT_USER_AGENT);
    }
    let is_opencode = is_opencode_provider(&req.provider_id, base);
    if is_opencode && !headers.contains_key(OPENCODE_SESSION_HEADER) {
        insert_header(
            &mut headers,
            OPENCODE_SESSION_HEADER,
            &format!("botseat-{}", req.invocation_id),
        );
    }

    match req.api_format {
        InferenceApiFormat::OpenaiCompletions => {
            let token = req
                .auth
                .oauth_access_token
                .as_deref()
                .or(req.auth.api_key.as_deref())
                .unwrap_or(BOTSEAT_NO_AUTH_KEY);
            insert_header(
                &mut headers,
                AUTHORIZATION.as_str(),
                &format!("Bearer {token}"),
            );

            let mut body = json!({
                "model": req.model_id,
                "stream": true,
                "stream_options": { "include_usage": true },
                "messages": encode_openai_chat_messages(&req.messages),
            });
            if let Some(r) = req.reasoning
                && r != ReasoningLevel::Off
            {
                body["reasoning_effort"] = json!(r.as_str());
            }
            if let Some(mt) = req.max_tokens {
                body["max_tokens"] = json!(mt);
            }
            if !req.tools.is_empty() {
                body["tools"] = Value::Array(
                    req.tools
                        .iter()
                        .map(|t| {
                            json!({
                                "type": "function",
                                "function": {
                                    "name": t.name,
                                    "description": t.description,
                                    "parameters": t.parameters,
                                }
                            })
                        })
                        .collect(),
                );
            }
            if include_cache_extensions
                && let Some(key) = req
                    .cache_hints
                    .as_ref()
                    .and_then(|h| h.cache_key.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                body["prompt_cache_key"] = json!(key);
                cache_ext_injected = true;
            }
            (
                format!("{base}/chat/completions"),
                headers,
                body,
                cache_ext_injected,
            )
        }
        InferenceApiFormat::OpenaiResponses | InferenceApiFormat::OpenaiCodexResponses => {
            let token = req
                .auth
                .oauth_access_token
                .as_deref()
                .or(req.auth.api_key.as_deref())
                .unwrap_or(BOTSEAT_NO_AUTH_KEY);
            insert_header(
                &mut headers,
                AUTHORIZATION.as_str(),
                &format!("Bearer {token}"),
            );
            if let Some(acct) = req.auth.chatgpt_account_id.as_deref() {
                insert_header(&mut headers, "chatgpt-account-id", acct);
            }

            let mut input: Vec<Value> = Vec::new();
            for m in &req.messages {
                if m.role == "tool" {
                    let output_val = if m.images.is_empty() {
                        json!(m.content)
                    } else {
                        let mut parts = vec![json!({ "type": "input_text", "text": m.content })];
                        for img in &m.images {
                            parts.push(json!({
                                "type": "input_image",
                                "image_url": format!("data:{};base64,{}", img.mime_type, img.data_base64),
                            }));
                        }
                        Value::Array(parts)
                    };
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": m.tool_call_id.as_deref().unwrap_or("call_0"),
                        "output": output_val,
                    }));
                } else if m.role == "assistant" && !m.tool_calls.is_empty() {
                    if !m.content.is_empty() {
                        input.push(json!({ "role": "assistant", "content": m.content }));
                    }
                    for tc in &m.tool_calls {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": tc.arguments,
                        }));
                    }
                } else if m.images.is_empty() {
                    input.push(json!({ "role": m.role, "content": m.content }));
                } else {
                    let mut parts = vec![json!({ "type": "input_text", "text": m.content })];
                    for img in &m.images {
                        parts.push(json!({
                            "type": "input_image",
                            "image_url": format!("data:{};base64,{}", img.mime_type, img.data_base64),
                        }));
                    }
                    input.push(json!({ "role": m.role, "content": parts }));
                }
            }

            let mut body = json!({
                "model": req.model_id,
                "stream": true,
                "input": input,
            });
            if let Some(r) = req.reasoning
                && r != ReasoningLevel::Off
            {
                body["reasoning"] = json!({ "effort": r.as_str() });
            }
            if let Some(mt) = req.max_tokens {
                body["max_output_tokens"] = json!(mt);
            }
            if !req.tools.is_empty() {
                body["tools"] = Value::Array(
                    req.tools
                        .iter()
                        .map(|t| {
                            json!({
                                "type": "function",
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.parameters,
                            })
                        })
                        .collect(),
                );
            }
            if include_cache_extensions
                && let Some(key) = req
                    .cache_hints
                    .as_ref()
                    .and_then(|h| h.cache_key.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                body["prompt_cache_key"] = json!(key);
                cache_ext_injected = true;
            }
            (
                format!("{base}/responses"),
                headers,
                body,
                cache_ext_injected,
            )
        }
        InferenceApiFormat::AnthropicMessages => {
            insert_header(&mut headers, "anthropic-version", "2023-06-01");
            if let Some(oauth) = req.auth.oauth_access_token.as_deref() {
                insert_header(
                    &mut headers,
                    AUTHORIZATION.as_str(),
                    &format!("Bearer {oauth}"),
                );
                insert_header(&mut headers, "anthropic-beta", "oauth-2025-04-20");
            } else if let Some(key) = req.auth.api_key.as_deref() {
                insert_header(&mut headers, "x-api-key", key);
                if is_opencode {
                    insert_header(
                        &mut headers,
                        AUTHORIZATION.as_str(),
                        &format!("Bearer {key}"),
                    );
                }
            }

            let system_text: String = req
                .messages
                .iter()
                .filter(|m| m.role == "system")
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");

            let mut msgs: Vec<Value> = req
                .messages
                .iter()
                .filter(|m| m.role != "system")
                .map(|m| {
                    if m.role == "tool" {
                        let content_val = if m.images.is_empty() {
                            json!(m.content)
                        } else {
                            let mut blocks = vec![json!({ "type": "text", "text": m.content })];
                            for img in &m.images {
                                blocks.push(json!({
                                    "type": "image",
                                    "source": {
                                        "type": "base64",
                                        "media_type": img.mime_type,
                                        "data": img.data_base64,
                                    }
                                }));
                            }
                            Value::Array(blocks)
                        };
                        return json!({
                            "role": "user",
                            "content": [{
                                "type": "tool_result",
                                "tool_use_id": m.tool_call_id.as_deref().unwrap_or("call_0"),
                                "content": content_val,
                            }]
                        });
                    }
                    if m.role == "assistant" && (!m.tool_calls.is_empty() || m.thinking.is_some()) {
                        let mut blocks = Vec::new();
                        if let Some(th) = m.thinking.as_deref() {
                            let mut tb = json!({ "type": "thinking", "thinking": th });
                            if let Some(sig) = m.thinking_signature.as_deref() {
                                tb["signature"] = json!(sig);
                            }
                            blocks.push(tb);
                        }
                        if !m.content.is_empty() {
                            blocks.push(json!({ "type": "text", "text": m.content }));
                        }
                        for tc in &m.tool_calls {
                            let input_val: Value =
                                serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": tc.id,
                                "name": tc.name,
                                "input": input_val,
                            }));
                        }
                        return json!({ "role": "assistant", "content": blocks });
                    }
                    if !m.images.is_empty() {
                        let mut blocks: Vec<Value> = m
                            .images
                            .iter()
                            .map(|img| {
                                json!({
                                    "type": "image",
                                    "source": {
                                        "type": "base64",
                                        "media_type": img.mime_type,
                                        "data": img.data_base64,
                                    }
                                })
                            })
                            .collect();
                        blocks.push(json!({ "type": "text", "text": m.content }));
                        json!({ "role": m.role, "content": blocks })
                    } else {
                        json!({ "role": m.role, "content": m.content })
                    }
                })
                .collect();

            // P1-1: Anthropic strictly requires `max_tokens > thinking.budget_tokens`!
            let thinking_budget: Option<u32> = req.reasoning.and_then(|r| match r {
                ReasoningLevel::Off => None,
                ReasoningLevel::Minimal => Some(1024),
                ReasoningLevel::Low => Some(2048),
                ReasoningLevel::Medium => Some(8192),
                ReasoningLevel::High => Some(16384),
                ReasoningLevel::Xhigh => Some(24576),
                ReasoningLevel::Max => Some(32768),
            });
            let effective_max_tokens = match thinking_budget {
                Some(budget) => req.max_tokens.unwrap_or(budget + 4096).max(budget + 1024),
                None => req.max_tokens.unwrap_or(4096),
            };

            let enable_ant_cache = include_cache_extensions
                && req
                    .cache_hints
                    .as_ref()
                    .is_some_and(|h| h.enable_breakpoints);
            let mut breakpoints_used = 0usize;

            let mut system_value: Option<Value> = None;
            if !system_text.is_empty() {
                if enable_ant_cache {
                    let split_at = req
                        .cache_hints
                        .as_ref()
                        .and_then(|h| h.layer0_system_chars)
                        .filter(|&idx| {
                            idx > 0 && idx < system_text.len() && system_text.is_char_boundary(idx)
                        });
                    if let Some(idx) = split_at {
                        let (layer0, rest) = system_text.split_at(idx);
                        let layer1 = rest.trim_start_matches('\n');
                        if !layer1.is_empty() {
                            system_value = Some(json!([
                                {
                                    "type": "text",
                                    "text": layer0,
                                    "cache_control": { "type": "ephemeral" }
                                },
                                {
                                    "type": "text",
                                    "text": layer1,
                                    "cache_control": { "type": "ephemeral" }
                                }
                            ]));
                            breakpoints_used += 2;
                            cache_ext_injected = true;
                        } else {
                            system_value = Some(json!([{
                                "type": "text",
                                "text": system_text,
                                "cache_control": { "type": "ephemeral" }
                            }]));
                            breakpoints_used += 1;
                            cache_ext_injected = true;
                        }
                    } else {
                        system_value = Some(json!([{
                            "type": "text",
                            "text": system_text,
                            "cache_control": { "type": "ephemeral" }
                        }]));
                        breakpoints_used += 1;
                        cache_ext_injected = true;
                    }
                } else {
                    system_value = Some(json!(system_text));
                }
            }

            if enable_ant_cache && !msgs.is_empty() {
                if msgs.len() >= 2 && breakpoints_used < 4 {
                    let hist_idx = msgs.len() - 2;
                    if attach_anthropic_cache_control(&mut msgs[hist_idx]) {
                        breakpoints_used += 1;
                        cache_ext_injected = true;
                    }
                }
                if breakpoints_used < 4 {
                    let tail_idx = msgs.len() - 1;
                    if attach_anthropic_cache_control(&mut msgs[tail_idx]) {
                        cache_ext_injected = true;
                    }
                }
            }

            let mut body = json!({
                "model": req.model_id,
                "max_tokens": effective_max_tokens,
                "stream": true,
                "messages": msgs,
            });
            if let Some(sv) = system_value {
                body["system"] = sv;
            }
            if let Some(budget) = thinking_budget {
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
            }
            if !req.tools.is_empty() {
                body["tools"] = Value::Array(
                    req.tools
                        .iter()
                        .map(|t| {
                            json!({
                                "name": t.name,
                                "description": t.description,
                                "input_schema": t.parameters,
                            })
                        })
                        .collect(),
                );
            }
            let url = if base.ends_with("/v1") {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            };
            (url, headers, body, cache_ext_injected)
        }
        InferenceApiFormat::GoogleGenerativeAi | InferenceApiFormat::GoogleInteractions => {
            if let Some(key) = req.auth.api_key.as_deref() {
                insert_header(&mut headers, "x-goog-api-key", key);
                if is_opencode {
                    insert_header(
                        &mut headers,
                        AUTHORIZATION.as_str(),
                        &format!("Bearer {key}"),
                    );
                }
            }
            let body = encode_google_body(req);
            let encoded_model = percent_encoding::utf8_percent_encode(
                &req.model_id,
                percent_encoding::NON_ALPHANUMERIC,
            );
            let url = format!("{base}/models/{encoded_model}:streamGenerateContent?alt=sse");
            (url, headers, body, false)
        }
    }
}

fn encode_openai_chat_messages(messages: &[ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    let mut pending_tool_images: Vec<&crate::gateway::MessageImage> = Vec::new();

    let flush_tool_images =
        |out: &mut Vec<Value>, pending: &mut Vec<&crate::gateway::MessageImage>| {
            if pending.is_empty() {
                return;
            }
            let mut parts = vec![json!({
                "type": "text",
                "text": "Image(s) returned by the preceding tool call(s):"
            })];
            for img in pending.drain(..) {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:{};base64,{}", img.mime_type, img.data_base64),
                    }
                }));
            }
            out.push(json!({
                "role": "user",
                "content": parts,
            }));
        };

    for m in messages {
        if m.role != "tool" {
            flush_tool_images(&mut out, &mut pending_tool_images);
        }

        let content = if m.role == "tool" {
            if !m.images.is_empty() {
                pending_tool_images.extend(m.images.iter());
            }
            json!(m.content)
        } else if m.images.is_empty() {
            json!(m.content)
        } else {
            let mut parts = vec![json!({ "type": "text", "text": m.content })];
            for img in &m.images {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:{};base64,{}", img.mime_type, img.data_base64),
                    }
                }));
            }
            Value::Array(parts)
        };
        let mut msg = json!({ "role": m.role, "content": content });
        if let Some(tc_id) = &m.tool_call_id {
            msg["tool_call_id"] = json!(tc_id);
        }
        if !m.tool_calls.is_empty() {
            msg["tool_calls"] = Value::Array(
                m.tool_calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": tc.arguments,
                            }
                        })
                    })
                    .collect(),
            );
        }
        out.push(msg);
    }

    flush_tool_images(&mut out, &mut pending_tool_images);
    out
}

fn encode_google_body(req: &InferenceRequest) -> Value {
    let contents: Vec<Value> = req
        .messages
        .iter()
        .filter(|m| m.role != "system")
        .map(|m| {
            if m.role == "tool" {
                let mut parts = vec![json!({
                    "functionResponse": {
                        "name": m.tool_name.as_deref().unwrap_or("tool"),
                        "response": { "result": m.content }
                    }
                })];
                for img in &m.images {
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": img.mime_type,
                            "data": img.data_base64,
                        }
                    }));
                }
                return json!({
                    "role": "user",
                    "parts": parts,
                });
            }
            let role = if m.role == "assistant" {
                "model"
            } else {
                "user"
            };
            let mut parts: Vec<Value> = m
                .images
                .iter()
                .map(|img| {
                    json!({
                        "inlineData": {
                            "mimeType": img.mime_type,
                            "data": img.data_base64,
                        }
                    })
                })
                .collect();
            if !m.content.is_empty() {
                parts.push(json!({ "text": m.content }));
            }
            for tc in &m.tool_calls {
                let args: Value = serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                parts.push(json!({
                    "functionCall": {
                        "name": tc.name,
                        "args": args,
                    }
                }));
            }
            json!({ "role": role, "parts": parts })
        })
        .collect();

    let mut body = json!({ "contents": contents });
    if req.api_format == InferenceApiFormat::GoogleInteractions {
        body["model"] = json!(req.model_id);
    }
    let system_parts: Vec<Value> = req
        .messages
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| json!({ "text": m.content }))
        .collect();
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({ "parts": system_parts });
    }
    if let Some(r) = req.reasoning
        && r != ReasoningLevel::Off
    {
        body["generationConfig"] = json!({
            "thinkingConfig": { "thinkingLevel": r.as_str() }
        });
    }
    if !req.tools.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": req.tools.iter().map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            }).collect::<Vec<_>>()
        }]);
    }
    body
}

#[derive(Default)]
struct SseDecodeState {
    emitted_done: bool,
    pending_finish_reason: Option<String>,
    last_usage: Option<UsageMetrics>,
    anthropic_input_tokens: Option<i64>,
    anthropic_cache_read: Option<i64>,
    anthropic_cache_write: Option<i64>,
    /// OpenAI Chat Completions: maps streaming `tool_calls[].index` -> canonical `call_id`.
    openai_tool_ids_by_index: HashMap<i64, String>,
    /// Anthropic Messages: maps streaming `content_block` `index` -> canonical `tool_use.id`.
    anthropic_tool_ids_by_index: HashMap<i64, String>,
    /// OpenAI Responses: maps `item.id` / `item.call_id` -> `(canonical_call_id, tool_name)`.
    responses_items: HashMap<String, (String, String)>,
    /// OpenAI Responses: tracks canonical `call_id`s that already received non-empty argument deltas.
    responses_emitted_args: HashSet<String>,
}

fn spawn_sse_decoder(
    resp: reqwest::Response,
    api_format: InferenceApiFormat,
    fallback: Option<InferenceFallbackRecord>,
) -> InferenceEventStream {
    let (tx, rx) = mpsc::channel::<Result<InferenceStreamEvent, GatewayError>>(64);
    tokio::spawn(async move {
        let mut parser = SseParser::new();
        let mut bytes_stream = resp.bytes_stream();
        let mut st = SseDecodeState::default();

        while let Some(chunk_res) = bytes_stream.next().await {
            let chunk = match chunk_res {
                Ok(b) => b,
                Err(e) => {
                    let _ = tx
                        .send(Err(GatewayError::simple(
                            ModelErrorCategory::TransientNetwork,
                            format!("Stream interrupted: {e}"),
                        )))
                        .await;
                    return;
                }
            };
            let text = String::from_utf8_lossy(&chunk);
            for frame in parser.push(&text) {
                for ev in decode_sse_frame(api_format, &frame.data, &mut st, &fallback) {
                    if matches!(ev, InferenceStreamEvent::Done { .. }) {
                        st.emitted_done = true;
                    }
                    if tx.send(Ok(ev)).await.is_err() {
                        return;
                    }
                }
            }
        }

        if let Some(frame) = parser.finish() {
            for ev in decode_sse_frame(api_format, &frame.data, &mut st, &fallback) {
                if matches!(ev, InferenceStreamEvent::Done { .. }) {
                    st.emitted_done = true;
                }
                let _ = tx.send(Ok(ev)).await;
            }
        }

        if !st.emitted_done {
            let _ = tx
                .send(Ok(InferenceStreamEvent::Done {
                    // EOF without a finish marker is not an explicit provider stop.
                    finish_reason: st.pending_finish_reason,
                    usage: st.last_usage,
                    fallback,
                }))
                .await;
        }
    });

    Box::pin(ReceiverStream::new(rx))
}

fn decode_sse_frame(
    api_format: InferenceApiFormat,
    raw_data: &str,
    st: &mut SseDecodeState,
    fallback: &Option<InferenceFallbackRecord>,
) -> Vec<InferenceStreamEvent> {
    let trimmed = raw_data.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed == "[DONE]" {
        if !st.emitted_done {
            st.emitted_done = true;
            return vec![InferenceStreamEvent::Done {
                finish_reason: st
                    .pending_finish_reason
                    .clone()
                    .or_else(|| Some("stop".to_owned())),
                usage: st.last_usage.clone(),
                fallback: fallback.clone(),
            }];
        }
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let mut out = Vec::new();

    match api_format {
        InferenceApiFormat::OpenaiCompletions => {
            if let Some(u) = val.get("usage")
                && !u.is_null()
            {
                st.last_usage = Some(UsageMetrics {
                    input_tokens: u.get("prompt_tokens").and_then(Value::as_i64),
                    output_tokens: u.get("completion_tokens").and_then(Value::as_i64),
                    cache_read_tokens: u
                        .get("prompt_tokens_details")
                        .and_then(|d| d.get("cached_tokens"))
                        .and_then(Value::as_i64),
                    cache_write_tokens: None,
                    reasoning_tokens: u
                        .get("completion_tokens_details")
                        .and_then(|d| d.get("reasoning_tokens"))
                        .and_then(Value::as_i64),
                });
            }

            if let Some(choice) = val
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            {
                if let Some(delta) = choice.get("delta") {
                    if let Some(text) = delta.get("content").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        out.push(InferenceStreamEvent::TextDelta {
                            delta: text.to_owned(),
                        });
                    }
                    if let Some(think) = delta
                        .get("reasoning_content")
                        .or_else(|| delta.get("reasoning"))
                        .and_then(Value::as_str)
                        && !think.is_empty()
                    {
                        out.push(InferenceStreamEvent::ThinkingDelta {
                            delta: think.to_owned(),
                        });
                    }
                    if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                        for tc in tcs {
                            let idx = tc.get("index").and_then(Value::as_i64).unwrap_or(0);
                            let explicit_id = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            let id = match explicit_id {
                                Some(eid) => {
                                    st.openai_tool_ids_by_index.insert(idx, eid.clone());
                                    eid
                                }
                                None => st
                                    .openai_tool_ids_by_index
                                    .get(&idx)
                                    .cloned()
                                    .unwrap_or_else(|| idx.to_string()),
                            };
                            let func = tc.get("function");
                            out.push(InferenceStreamEvent::ToolCallDelta {
                                id,
                                name: func
                                    .and_then(|f| f.get("name"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned),
                                arguments_delta: func
                                    .and_then(|f| f.get("arguments"))
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            });
                        }
                    }
                }
                // P1-1: Record `finish_reason` WITHOUT emitting `Done` early when `usage` arrives
                // in a separate trailing chunk (standard OpenAI `stream_options.include_usage`).
                if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
                    && !reason.is_empty()
                {
                    st.pending_finish_reason = Some(reason.to_owned());
                    if st.last_usage.is_some() && !st.emitted_done {
                        st.emitted_done = true;
                        out.push(InferenceStreamEvent::Done {
                            finish_reason: st.pending_finish_reason.clone(),
                            usage: st.last_usage.clone(),
                            fallback: fallback.clone(),
                        });
                    }
                }
            } else if st.last_usage.is_some()
                && st.pending_finish_reason.is_some()
                && !st.emitted_done
            {
                // Separate trailing usage-only chunk (`choices: []`, `usage: {...}`)
                st.emitted_done = true;
                out.push(InferenceStreamEvent::Done {
                    finish_reason: st.pending_finish_reason.clone(),
                    usage: st.last_usage.clone(),
                    fallback: fallback.clone(),
                });
            }
        }
        InferenceApiFormat::OpenaiResponses | InferenceApiFormat::OpenaiCodexResponses => {
            match val.get("type").and_then(Value::as_str) {
                Some("response.output_item.added") => {
                    // Associate `item.id` & `item.call_id` -> `(canonical call_id, name)` and
                    // register the tool call immediately so zero-arg calls are never dropped.
                    if let Some(item) = val.get("item")
                        && item.get("type").and_then(Value::as_str) == Some("function_call")
                        && let Some(name) = item
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    {
                        let item_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .or(item_id)
                            .unwrap_or("0")
                            .to_owned();
                        if let Some(iid) = item_id {
                            st.responses_items
                                .insert(iid.to_owned(), (call_id.clone(), name.to_owned()));
                        }
                        st.responses_items
                            .insert(call_id.clone(), (call_id.clone(), name.to_owned()));
                        let initial_args = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        if !initial_args.is_empty() {
                            st.responses_emitted_args.insert(call_id.clone());
                        }
                        out.push(InferenceStreamEvent::ToolCallDelta {
                            id: call_id,
                            name: Some(name.to_owned()),
                            arguments_delta: initial_args,
                        });
                    }
                }
                Some("response.output_text.delta") => {
                    if let Some(d) = val.get("delta").and_then(Value::as_str) {
                        out.push(InferenceStreamEvent::TextDelta {
                            delta: d.to_owned(),
                        });
                    }
                }
                Some("response.reasoning_summary_text.delta") => {
                    if let Some(d) = val.get("delta").and_then(Value::as_str) {
                        out.push(InferenceStreamEvent::ThinkingDelta {
                            delta: d.to_owned(),
                        });
                    }
                }
                Some("response.function_call_arguments.delta") => {
                    let raw_id = val
                        .get("call_id")
                        .or_else(|| val.get("item_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("0");
                    let item_id_lookup = val.get("item_id").and_then(Value::as_str);
                    let resolved = st
                        .responses_items
                        .get(raw_id)
                        .or_else(|| item_id_lookup.and_then(|iid| st.responses_items.get(iid)))
                        .cloned();
                    let (id, known_name) = match resolved {
                        Some((cid, nm)) => (cid, Some(nm)),
                        None => (raw_id.to_owned(), None),
                    };
                    let name = val
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or(known_name);
                    let arguments_delta = val
                        .get("delta")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if !arguments_delta.is_empty() {
                        st.responses_emitted_args.insert(id.clone());
                    }
                    out.push(InferenceStreamEvent::ToolCallDelta {
                        id,
                        name,
                        arguments_delta,
                    });
                }
                Some("response.function_call_arguments.done") => {
                    let raw_id = val
                        .get("call_id")
                        .or_else(|| val.get("item_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("0");
                    let item_id_lookup = val.get("item_id").and_then(Value::as_str);
                    let resolved = st
                        .responses_items
                        .get(raw_id)
                        .or_else(|| item_id_lookup.and_then(|iid| st.responses_items.get(iid)))
                        .cloned();
                    let (id, known_name) = match resolved {
                        Some((cid, nm)) => (cid, Some(nm)),
                        None => (raw_id.to_owned(), None),
                    };
                    if !st.responses_emitted_args.contains(&id)
                        && let Some(full_args) = val
                            .get("arguments")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    {
                        st.responses_emitted_args.insert(id.clone());
                        let name = val
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or(known_name);
                        out.push(InferenceStreamEvent::ToolCallDelta {
                            id,
                            name,
                            arguments_delta: full_args.to_owned(),
                        });
                    }
                }
                Some("response.output_item.done") => {
                    if let Some(item) = val.get("item")
                        && item.get("type").and_then(Value::as_str) == Some("function_call")
                    {
                        let item_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .or(item_id)
                            .unwrap_or("0")
                            .to_owned();
                        if !st.responses_emitted_args.contains(&call_id)
                            && let Some(full_args) = item
                                .get("arguments")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        {
                            st.responses_emitted_args.insert(call_id.clone());
                            let name = item
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .or_else(|| {
                                    st.responses_items.get(&call_id).map(|(_, nm)| nm.clone())
                                });
                            out.push(InferenceStreamEvent::ToolCallDelta {
                                id: call_id,
                                name,
                                arguments_delta: full_args.to_owned(),
                            });
                        }
                    }
                }
                Some("response.completed") => {
                    let resp_obj = val.get("response");
                    let u = resp_obj.and_then(|r| r.get("usage"));
                    let usage = u.map(|u| UsageMetrics {
                        input_tokens: u.get("input_tokens").and_then(Value::as_i64),
                        output_tokens: u.get("output_tokens").and_then(Value::as_i64),
                        cache_read_tokens: u
                            .get("input_tokens_details")
                            .and_then(|d| d.get("cached_tokens"))
                            .and_then(Value::as_i64),
                        cache_write_tokens: None,
                        reasoning_tokens: u
                            .get("output_tokens_details")
                            .and_then(|d| d.get("reasoning_tokens"))
                            .and_then(Value::as_i64),
                    });
                    st.last_usage = usage.clone();
                    st.emitted_done = true;
                    out.push(InferenceStreamEvent::Done {
                        finish_reason: resp_obj
                            .and_then(|r| r.get("status"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        usage,
                        fallback: fallback.clone(),
                    });
                }
                _ => {}
            }
        }
        InferenceApiFormat::AnthropicMessages => match val.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                    st.anthropic_input_tokens = u.get("input_tokens").and_then(Value::as_i64);
                    st.anthropic_cache_read =
                        u.get("cache_read_input_tokens").and_then(Value::as_i64);
                    st.anthropic_cache_write =
                        u.get("cache_creation_input_tokens").and_then(Value::as_i64);
                }
            }
            Some("content_block_start") => {
                if let Some(cb) = val.get("content_block")
                    && cb.get("type").and_then(Value::as_str) == Some("tool_use")
                {
                    let idx = val.get("index").and_then(Value::as_i64).unwrap_or(0);
                    let tool_id = cb
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| idx.to_string());
                    st.anthropic_tool_ids_by_index.insert(idx, tool_id.clone());
                    out.push(InferenceStreamEvent::ToolCallDelta {
                        id: tool_id,
                        name: cb.get("name").and_then(Value::as_str).map(str::to_owned),
                        arguments_delta: String::new(),
                    });
                }
            }
            Some("content_block_delta") => {
                if let Some(delta) = val.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                out.push(InferenceStreamEvent::TextDelta {
                                    delta: t.to_owned(),
                                });
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str) {
                                out.push(InferenceStreamEvent::ThinkingDelta {
                                    delta: t.to_owned(),
                                });
                            }
                        }
                        Some("input_json_delta") => {
                            let idx = val.get("index").and_then(Value::as_i64).unwrap_or(0);
                            let tool_id = st
                                .anthropic_tool_ids_by_index
                                .get(&idx)
                                .cloned()
                                .unwrap_or_else(|| idx.to_string());
                            out.push(InferenceStreamEvent::ToolCallDelta {
                                id: tool_id,
                                name: None,
                                arguments_delta: delta
                                    .get("partial_json")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            });
                        }
                        _ => {}
                    }
                }
            }
            Some("message_delta") => {
                let u = val.get("usage");
                let usage = UsageMetrics {
                    input_tokens: u
                        .and_then(|u| u.get("input_tokens"))
                        .and_then(Value::as_i64)
                        .or(st.anthropic_input_tokens),
                    output_tokens: u
                        .and_then(|u| u.get("output_tokens"))
                        .and_then(Value::as_i64),
                    cache_read_tokens: u
                        .and_then(|u| u.get("cache_read_input_tokens"))
                        .and_then(Value::as_i64)
                        .or(st.anthropic_cache_read),
                    cache_write_tokens: u
                        .and_then(|u| u.get("cache_creation_input_tokens"))
                        .and_then(Value::as_i64)
                        .or(st.anthropic_cache_write),
                    reasoning_tokens: None,
                };
                st.last_usage = Some(usage.clone());
                st.emitted_done = true;
                out.push(InferenceStreamEvent::Done {
                    finish_reason: val
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    usage: Some(usage),
                    fallback: fallback.clone(),
                });
            }
            _ => {}
        },
        InferenceApiFormat::GoogleGenerativeAi | InferenceApiFormat::GoogleInteractions => {
            if let Some(cand) = val
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            {
                if let Some(parts) = cand
                    .get("content")
                    .and_then(|c| c.get("parts"))
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        let is_thought = part
                            .get("thought")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if let Some(text) = part.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            if is_thought {
                                out.push(InferenceStreamEvent::ThinkingDelta {
                                    delta: text.to_owned(),
                                });
                            } else {
                                out.push(InferenceStreamEvent::TextDelta {
                                    delta: text.to_owned(),
                                });
                            }
                        } else if let Some(fc) = part.get("functionCall") {
                            let name = fc.get("name").and_then(Value::as_str).map(str::to_owned);
                            let id = fc
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .or_else(|| name.clone())
                                .unwrap_or_else(|| "0".to_owned());
                            let args = fc
                                .get("args")
                                .map(|a| a.to_string())
                                .unwrap_or_else(|| "{}".to_owned());
                            out.push(InferenceStreamEvent::ToolCallDelta {
                                id,
                                name,
                                arguments_delta: args,
                            });
                        }
                    }
                }
                let usage = val.get("usageMetadata").map(|u| UsageMetrics {
                    input_tokens: u.get("promptTokenCount").and_then(Value::as_i64),
                    output_tokens: u.get("candidatesTokenCount").and_then(Value::as_i64),
                    cache_read_tokens: u.get("cachedContentTokenCount").and_then(Value::as_i64),
                    cache_write_tokens: None,
                    reasoning_tokens: u.get("thoughtsTokenCount").and_then(Value::as_i64),
                });
                if usage.is_some() {
                    st.last_usage = usage.clone();
                }
                if let Some(reason) = cand.get("finishReason").and_then(Value::as_str)
                    && !reason.is_empty()
                {
                    st.emitted_done = true;
                    out.push(InferenceStreamEvent::Done {
                        finish_reason: Some(reason.to_owned()),
                        usage: st.last_usage.clone(),
                        fallback: fallback.clone(),
                    });
                }
            }
        }
    }

    out
}

async fn map_upstream_error(resp: reqwest::Response, secrets: &[&str]) -> GatewayError {
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let body = resp.text().await.unwrap_or_default();
    let code = extract_error_code(&body);
    let cls = classify_model_error(Some(status), code.as_deref(), &body, retry_after);
    let fallback_msg = format!("Upstream HTTP {status}");
    let raw_msg = if body.trim().is_empty() {
        fallback_msg.as_str()
    } else {
        body.as_str()
    };
    let msg = sanitize_error_message(raw_msg, secrets);
    GatewayError::from_classification(cls, msg)
}

fn extract_error_code(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("error")
        .and_then(|e| e.get("code").or_else(|| e.get("type")))
        .or_else(|| val.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn collect_secrets(auth: &ProviderAuthMaterial) -> Vec<&str> {
    let mut s = Vec::new();
    if let Some(k) = auth.api_key.as_deref() {
        s.push(k);
    }
    if let Some(t) = auth.oauth_access_token.as_deref() {
        s.push(t);
    }
    s
}

fn insert_header(headers: &mut HeaderMap, name: &str, value: &str) {
    if let (Ok(n), Ok(v)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        headers.insert(n, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_tool_calls(
        format: InferenceApiFormat,
        frames: &[&str],
    ) -> HashMap<String, (Option<String>, String)> {
        let mut st = SseDecodeState::default();
        let mut acc: HashMap<String, (Option<String>, String)> = HashMap::new();
        for f in frames {
            for ev in decode_sse_frame(format, f, &mut st, &None) {
                if let InferenceStreamEvent::ToolCallDelta {
                    id,
                    name,
                    arguments_delta,
                } = ev
                {
                    let entry = acc.entry(id).or_insert((None, String::new()));
                    if let Some(n) = name.filter(|s| !s.is_empty()) {
                        entry.0 = Some(n);
                    }
                    entry.1.push_str(&arguments_delta);
                }
            }
        }
        acc
    }

    #[test]
    fn openai_completions_reassembles_split_index_only_argument_chunks() {
        let frames = [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_create_1","type":"function","function":{"name":"CreateAgent","arguments":""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"name\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_list_2","type":"function","function":{"name":"ListAgents","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"","function":{"arguments":"\"青禾\"}"}}]}}]}"#,
        ];
        let calls = collect_tool_calls(InferenceApiFormat::OpenaiCompletions, &frames);
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls.get("call_create_1"),
            Some(&(
                Some("CreateAgent".to_owned()),
                r#"{"name":"青禾"}"#.to_owned()
            ))
        );
        assert_eq!(
            calls.get("call_list_2"),
            Some(&(Some("ListAgents".to_owned()), "{}".to_owned()))
        );
    }

    #[test]
    fn anthropic_messages_reassembles_input_json_delta_by_block_index() {
        let frames = [
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01abc","name":"CreateAgent","input":{}}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"name\":"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"青禾\"}"}}"#,
        ];
        let calls = collect_tool_calls(InferenceApiFormat::AnthropicMessages, &frames);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls.get("toolu_01abc"),
            Some(&(
                Some("CreateAgent".to_owned()),
                r#"{"name":"青禾"}"#.to_owned()
            ))
        );
    }

    #[test]
    fn openai_responses_maps_item_id_to_canonical_call_id_and_handles_done_fallback() {
        let frames = [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_001","call_id":"call_resp_1","name":"CreateAgent","arguments":""}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_001","delta":"{\"name\":"}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_001","delta":"\"青禾\"}"}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_001","arguments":"{\"name\":\"青禾\"}"}"#,
            // Second tool call delivered only via done event without deltas
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_002","call_id":"call_resp_2","name":"ListAgents","arguments":""}}"#,
            r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"fc_002","call_id":"call_resp_2","name":"ListAgents","arguments":"{}"}}"#,
        ];
        let calls = collect_tool_calls(InferenceApiFormat::OpenaiResponses, &frames);
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls.get("call_resp_1"),
            Some(&(
                Some("CreateAgent".to_owned()),
                r#"{"name":"青禾"}"#.to_owned()
            ))
        );
        assert_eq!(
            calls.get("call_resp_2"),
            Some(&(Some("ListAgents".to_owned()), "{}".to_owned()))
        );
    }

    #[test]
    fn encodes_tool_result_images_safely_across_all_four_protocols() {
        let sample_img = crate::gateway::MessageImage {
            mime_type: "image/png".to_owned(),
            data_base64: "iVBORw0KGgo=".to_owned(),
        };
        let messages = vec![
            ChatMessage {
                role: "user".to_owned(),
                content: "Change your avatar".to_owned(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            },
            ChatMessage {
                role: "assistant".to_owned(),
                content: String::new(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: vec![crate::gateway::MessageToolCall {
                    id: "call_img_1".to_owned(),
                    name: "ReadFile".to_owned(),
                    arguments: r#"{"path":"coach.png"}"#.to_owned(),
                }],
                images: Vec::new(),
            },
            ChatMessage {
                role: "tool".to_owned(),
                content: "Read image file: coach.png (image/png, 800x1200, 12345 bytes)".to_owned(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: Some("call_img_1".to_owned()),
                tool_name: Some("ReadFile".to_owned()),
                tool_calls: Vec::new(),
                images: vec![sample_img],
            },
        ];

        let make_req = |api_format: InferenceApiFormat| InferenceRequest {
            invocation_id: "inv-test".to_owned(),
            provider_id: "test".to_owned(),
            api_format,
            base_url: "https://api.example.com/v1".to_owned(),
            model_id: "test-model".to_owned(),
            reasoning: None,
            max_tokens: Some(1024),
            messages: messages.clone(),
            tools: Vec::new(),
            auth: ProviderAuthMaterial::default(),
            extra_headers: std::collections::BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        };

        let base = "https://api.example.com/v1";

        // 1. OpenAI Chat Completions: role=tool stays string, followed by synthetic user image_url turn
        let (_, _, oai_body) =
            build_wire_request(&make_req(InferenceApiFormat::OpenaiCompletions), base);
        let oai_msgs = oai_body["messages"].as_array().unwrap();
        assert_eq!(oai_msgs.len(), 4);
        assert_eq!(oai_msgs[2]["role"], "tool");
        assert!(oai_msgs[2]["content"].is_string());
        assert_eq!(oai_msgs[3]["role"], "user");
        assert_eq!(oai_msgs[3]["content"][1]["type"], "image_url");

        // 2. OpenAI Responses: function_call_output carries input_text + input_image
        let (_, _, resp_body) =
            build_wire_request(&make_req(InferenceApiFormat::OpenaiResponses), base);
        let resp_input = resp_body["input"].as_array().unwrap();
        let fn_out = resp_input
            .iter()
            .find(|v| v["type"] == "function_call_output")
            .unwrap();
        assert_eq!(fn_out["output"][0]["type"], "input_text");
        assert_eq!(fn_out["output"][1]["type"], "input_image");

        // 3. Anthropic Messages: tool_result carries text + base64 image block
        let (_, _, ant_body) =
            build_wire_request(&make_req(InferenceApiFormat::AnthropicMessages), base);
        let ant_msgs = ant_body["messages"].as_array().unwrap();
        let tool_res = &ant_msgs[2]["content"][0];
        assert_eq!(tool_res["type"], "tool_result");
        assert_eq!(tool_res["content"][1]["type"], "image");
        assert_eq!(tool_res["content"][1]["source"]["media_type"], "image/png");

        // 4. Google Generative AI: functionResponse + inlineData in parts
        let (_, _, goog_body) =
            build_wire_request(&make_req(InferenceApiFormat::GoogleGenerativeAi), base);
        let goog_parts = goog_body["contents"][2]["parts"].as_array().unwrap();
        assert!(goog_parts[0]["functionResponse"].is_object());
        assert_eq!(goog_parts[1]["inlineData"]["mimeType"], "image/png");
    }

    #[test]
    fn prompt_cache_hints_respect_protocol_rules_and_max_four_breakpoints() {
        use crate::gateway::PromptCacheHints;

        let layer0 = "Layer 0 static platform guidance.";
        let layer1 = "Layer 1 frozen bot identity and catalog.";
        let combined_sys = format!("{layer0}\n\n{layer1}");
        let msgs = vec![
            ChatMessage {
                role: "system".to_owned(),
                content: combined_sys,
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            },
            ChatMessage {
                role: "user".to_owned(),
                content: "Turn 1 user message".to_owned(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            },
            ChatMessage {
                role: "assistant".to_owned(),
                content: "Turn 1 assistant reply".to_owned(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            },
            ChatMessage {
                role: "user".to_owned(),
                content: "Turn 2 user message".to_owned(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            },
        ];

        let hints = PromptCacheHints {
            cache_key: Some("botseat:bot1:ch1:e0".to_owned()),
            layer0_system_chars: Some(layer0.len()),
            enable_breakpoints: true,
            compaction_epoch: Some(0),
            frozen_prefix_sha: Some("deadbeef".to_owned()),
        };

        let make_req = |api_format: InferenceApiFormat| InferenceRequest {
            invocation_id: "inv-cache".to_owned(),
            provider_id: "test".to_owned(),
            api_format,
            base_url: "https://api.example.com/v1".to_owned(),
            model_id: "test-model".to_owned(),
            reasoning: None,
            max_tokens: Some(1024),
            messages: msgs.clone(),
            tools: Vec::new(),
            auth: ProviderAuthMaterial::default(),
            extra_headers: std::collections::BTreeMap::new(),
            fallback_record: None,
            cache_hints: Some(hints.clone()),
        };
        let base = "https://api.example.com/v1";

        // Anthropic: <= 4 ephemeral breakpoints (Layer 0, Layer 1, history boundary, latest tail)
        let (_, _, ant_body, injected) = build_wire_request_with_options(
            &make_req(InferenceApiFormat::AnthropicMessages),
            base,
            true,
        );
        assert!(injected);
        let serialized_ant = ant_body.to_string();
        assert_eq!(serialized_ant.matches("cache_control").count(), 4);
        assert_eq!(ant_body["system"][0]["text"], layer0);
        assert_eq!(ant_body["system"][1]["text"], layer1);
        assert!(ant_body.get("prompt_cache_key").is_none());

        // OpenAI Completions & Responses: emit prompt_cache_key, no Anthropic cache_control
        let (_, _, oai_body, oai_inj) = build_wire_request_with_options(
            &make_req(InferenceApiFormat::OpenaiCompletions),
            base,
            true,
        );
        assert!(oai_inj);
        assert_eq!(oai_body["prompt_cache_key"], "botseat:bot1:ch1:e0");
        assert!(!oai_body.to_string().contains("cache_control"));

        let (_, _, resp_body, resp_inj) = build_wire_request_with_options(
            &make_req(InferenceApiFormat::OpenaiResponses),
            base,
            true,
        );
        assert!(resp_inj);
        assert_eq!(resp_body["prompt_cache_key"], "botseat:bot1:ch1:e0");

        // Google: zero leakage of OpenAI or Anthropic cache extension fields
        let (_, _, goog_body, goog_inj) = build_wire_request_with_options(
            &make_req(InferenceApiFormat::GoogleGenerativeAi),
            base,
            true,
        );
        assert!(!goog_inj);
        assert!(!goog_body.to_string().contains("prompt_cache_key"));
        assert!(!goog_body.to_string().contains("cache_control"));

        // Fingerprints & protocol uncached input calculations
        let (t_sha, s_sha) =
            compute_outbound_request_fingerprint(InferenceApiFormat::OpenaiCompletions, &oai_body);
        assert_eq!(t_sha.len(), 16);
        assert_eq!(s_sha.len(), 16);

        let oai_usage = UsageMetrics {
            input_tokens: Some(1000),
            output_tokens: Some(50),
            cache_read_tokens: Some(850),
            cache_write_tokens: None,
            reasoning_tokens: None,
        };
        assert_eq!(
            compute_uncached_input_tokens(InferenceApiFormat::OpenaiCompletions, &oai_usage),
            Some(150)
        );
        let ant_usage = UsageMetrics {
            input_tokens: Some(150),
            output_tokens: Some(50),
            cache_read_tokens: Some(850),
            cache_write_tokens: Some(200),
            reasoning_tokens: None,
        };
        assert_eq!(
            compute_uncached_input_tokens(InferenceApiFormat::AnthropicMessages, &ant_usage),
            Some(150)
        );
    }

    #[tokio::test]
    async fn compatible_proxy_rejecting_prompt_cache_key_downgrades_same_turn_and_replies() {
        use crate::gateway::PromptCacheHints;
        use std::sync::{Arc, Mutex};

        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen_srv = Arc::clone(&seen);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 16384];
                let n = sock.read(&mut buf).await.unwrap();
                let raw = String::from_utf8_lossy(&buf[..n]);
                let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("{}");
                let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                let has_key = parsed.get("prompt_cache_key").is_some();
                seen_srv.lock().unwrap().push(parsed);

                if has_key {
                    let err_body = r#"{"error":{"message":"Unknown parameter: 'prompt_cache_key'","type":"invalid_request_error"}}"#;
                    let resp = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        err_body.len(),
                        err_body
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                } else {
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Downgraded reply OK\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                }
            }
        });

        let gw = PureRustGateway::new();
        let req = InferenceRequest {
            invocation_id: "inv-downgrade".to_owned(),
            provider_id: "compat-proxy".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions,
            base_url: format!("http://{addr}/v1"),
            model_id: "proxy-gpt".to_owned(),
            reasoning: None,
            max_tokens: Some(256),
            messages: vec![ChatMessage {
                role: "user".to_owned(),
                content: "Hello".to_owned(),
                thinking: None,
                thinking_signature: None,
                source_provider: None,
                tool_call_id: None,
                tool_name: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            tools: Vec::new(),
            auth: ProviderAuthMaterial::default(),
            extra_headers: std::collections::BTreeMap::new(),
            fallback_record: None,
            cache_hints: Some(PromptCacheHints {
                cache_key: Some("botseat:b:c:e0".to_owned()),
                layer0_system_chars: None,
                enable_breakpoints: true,
                compaction_epoch: Some(0),
                frozen_prefix_sha: None,
            }),
        };

        let mut stream = gw
            .stream_turn(req)
            .await
            .expect("downgrade retry must succeed");
        let mut text = String::new();
        while let Some(ev) = stream.next().await {
            if let Ok(InferenceStreamEvent::TextDelta { delta }) = ev {
                text.push_str(&delta);
            }
        }
        assert_eq!(text, "Downgraded reply OK");
        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert!(recorded[0].get("prompt_cache_key").is_some());
        assert!(recorded[1].get("prompt_cache_key").is_none());
    }
}
