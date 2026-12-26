//! Automatic model catalog discovery across all provider protocols (`FP-061`, `FP-062`).
//!
//! Enforces:
//! - Up to 20 pages, 2 MiB per response body, 8s per request timeout, cursor loop guard.
//! - Non-chat model filtering (embedding, whisper, tts, image, moderation, rerank).
//! - `google-ai-ultra`: direct plan catalog (NEVER requests `/v1beta/models`).
//! - `openai-codex`: `models?client_version=1.0.0` filtering `visibility == "list"`.
//! - `openrouter`: `/models/user` checking `output_modalities` includes `"text"` and
//!   `supported_parameters` includes `"tools"`, plus endpoint `max_prompt_tokens` & tiered pricing refresh.

use std::collections::HashSet;
use std::time::Duration;

use botseat_core::inference::{
    BOTSEAT_CLIENT_USER_AGENT, BOTSEAT_NO_AUTH_KEY, InferenceApiFormat, ModelErrorCategory,
    ReasoningLevel, classify_model_error, find_preset, is_opencode_provider, provider_template_id,
    resolve_opencode_models_url, sanitize_error_message,
};
use futures_util::StreamExt;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use serde_json::Value;

use crate::gateway::{DiscoveredModel, GatewayError, ProviderAuthMaterial};

pub const MAX_CATALOG_PAGES: usize = 20;
pub const MAX_CATALOG_BODY_BYTES: usize = 2 * 1024 * 1024;
pub const CATALOG_REQUEST_TIMEOUT_SECS: u64 = 8;

/// Built-in plan model catalog for `google-ai-ultra` (recommended order, `poweredBy: "pi"`).
/// MUST NOT query `/v1beta/models`.
pub fn google_ai_ultra_plan_catalog() -> Vec<DiscoveredModel> {
    let mandatory_reasoning = vec![
        ReasoningLevel::Low,
        ReasoningLevel::Medium,
        ReasoningLevel::High,
    ];
    let optional_reasoning = vec![
        ReasoningLevel::Off,
        ReasoningLevel::Low,
        ReasoningLevel::Medium,
        ReasoningLevel::High,
    ];
    vec![
        DiscoveredModel {
            id: "gemini-4-hydrogen".to_owned(),
            name: "Gemini 4 Hydrogen".to_owned(),
            context_window: Some(1_048_576),
            max_tokens: Some(65_536),
            reasoning_levels: mandatory_reasoning.clone(),
            supports_image_input: true,
            supports_tools: true,
            cost_per_million_input: None,
            cost_per_million_output: None,
            powered_by: Some("pi".to_owned()),
        },
        DiscoveredModel {
            id: "gemini-4-neon".to_owned(),
            name: "Gemini 4 Neon".to_owned(),
            context_window: Some(1_048_576),
            max_tokens: Some(65_536),
            reasoning_levels: mandatory_reasoning.clone(),
            supports_image_input: true,
            supports_tools: true,
            cost_per_million_input: None,
            cost_per_million_output: None,
            powered_by: Some("pi".to_owned()),
        },
        DiscoveredModel {
            id: "gemini-4-carbon".to_owned(),
            name: "Gemini 4 Carbon".to_owned(),
            context_window: Some(1_048_576),
            max_tokens: Some(65_536),
            reasoning_levels: mandatory_reasoning,
            supports_image_input: true,
            supports_tools: true,
            cost_per_million_input: None,
            cost_per_million_output: None,
            powered_by: Some("pi".to_owned()),
        },
        DiscoveredModel {
            id: "gemini-3.5-flash-lite".to_owned(),
            name: "Gemini 3.5 Flash Lite".to_owned(),
            context_window: Some(1_048_576),
            max_tokens: Some(32_768),
            reasoning_levels: optional_reasoning,
            supports_image_input: true,
            supports_tools: true,
            cost_per_million_input: None,
            cost_per_million_output: None,
            powered_by: Some("pi".to_owned()),
        },
    ]
}

/// Discover chat-capable models for a provider across paginated `/models` endpoints.
pub async fn discover_provider_models(
    client: &reqwest::Client,
    provider_id: &str,
    api_format: InferenceApiFormat,
    base_url: &str,
    auth: &ProviderAuthMaterial,
) -> Result<Vec<DiscoveredModel>, GatewayError> {
    let provider_id = provider_template_id(provider_id);
    // Hard requirement: `google-ai-ultra` reads plan catalog directly and NEVER queries `/v1beta/models`
    if provider_id == "google-ai-ultra" || api_format == InferenceApiFormat::GoogleInteractions {
        return Ok(google_ai_ultra_plan_catalog());
    }

    let base = base_url.trim_end_matches('/');
    let is_opencode = is_opencode_provider(provider_id, base);
    let mut headers = HeaderMap::new();
    insert_hdr(&mut headers, USER_AGENT.as_str(), BOTSEAT_CLIENT_USER_AGENT);
    match api_format {
        InferenceApiFormat::AnthropicMessages => {
            insert_hdr(&mut headers, "anthropic-version", "2023-06-01");
            if let Some(oauth) = auth.oauth_access_token.as_deref() {
                insert_hdr(
                    &mut headers,
                    AUTHORIZATION.as_str(),
                    &format!("Bearer {oauth}"),
                );
                insert_hdr(&mut headers, "anthropic-beta", "oauth-2025-04-20");
            } else if let Some(key) = auth.api_key.as_deref() {
                insert_hdr(&mut headers, "x-api-key", key);
                if is_opencode {
                    insert_hdr(
                        &mut headers,
                        AUTHORIZATION.as_str(),
                        &format!("Bearer {key}"),
                    );
                }
            }
        }
        InferenceApiFormat::GoogleGenerativeAi => {
            if let Some(key) = auth.api_key.as_deref() {
                insert_hdr(&mut headers, "x-goog-api-key", key);
                if is_opencode {
                    insert_hdr(
                        &mut headers,
                        AUTHORIZATION.as_str(),
                        &format!("Bearer {key}"),
                    );
                }
            }
        }
        _ => {
            let tok = auth
                .oauth_access_token
                .as_deref()
                .or(auth.api_key.as_deref())
                .unwrap_or(BOTSEAT_NO_AUTH_KEY);
            insert_hdr(
                &mut headers,
                AUTHORIZATION.as_str(),
                &format!("Bearer {tok}"),
            );
            if let Some(acct) = auth.chatgpt_account_id.as_deref() {
                insert_hdr(&mut headers, "chatgpt-account-id", acct);
            }
        }
    }

    let borrowed_catalog = find_preset(provider_id).and_then(|p| p.catalog);
    let mut results = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;

    for _page in 0..MAX_CATALOG_PAGES {
        let url = build_models_page_url(provider_id, api_format, base, cursor.as_deref());
        let resp = client
            .get(&url)
            .headers(headers.clone())
            .timeout(Duration::from_secs(CATALOG_REQUEST_TIMEOUT_SECS))
            .send()
            .await
            .map_err(|e| {
                GatewayError::simple(
                    ModelErrorCategory::TransientNetwork,
                    format!("Model discovery request failed: {e}"),
                )
            })?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let cls = classify_model_error(Some(status), None, &text, None);
            return Err(GatewayError::from_classification(
                cls,
                sanitize_error_message(&text, &[]),
            ));
        }

        let body_bytes = read_bounded_bytes(resp, MAX_CATALOG_BODY_BYTES).await?;
        let val: Value = serde_json::from_slice(&body_bytes).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid model catalog JSON: {e}"),
            )
        })?;

        let items = val
            .get("data")
            .or_else(|| val.get("models"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        for item in items {
            if let Some(model) = parse_catalog_item(provider_id, borrowed_catalog, &item)
                && seen_ids.insert(model.id.clone())
            {
                results.push(model);
            }
        }

        let next_cursor = extract_next_cursor(&val);
        match next_cursor {
            Some(c) if !c.is_empty() && seen_cursors.insert(c.clone()) => {
                cursor = Some(c);
            }
            _ => break,
        }
    }

    Ok(results)
}

/// Refresh OpenRouter per-model endpoint constraints: lowest `max_prompt_tokens` and tiered pricing (`FP-061`).
pub async fn refresh_openrouter_model_endpoints(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &mut DiscoveredModel,
) -> Result<(), GatewayError> {
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/models/{}/endpoints", model.id);
    let resp = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .timeout(Duration::from_secs(CATALOG_REQUEST_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("OpenRouter endpoint refresh failed: {e}"),
            )
        })?;

    if !resp.status().is_success() {
        return Ok(());
    }
    let body = read_bounded_bytes(resp, MAX_CATALOG_BODY_BYTES).await?;
    let val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(endpoints) = val
        .get("data")
        .and_then(|d| d.get("endpoints"))
        .or_else(|| val.get("endpoints"))
        .and_then(Value::as_array)
    else {
        return Ok(());
    };

    let mut min_prompt_tokens: Option<i64> = None;
    let mut best_input_price: Option<f64> = None;
    let mut best_output_price: Option<f64> = None;

    for ep in endpoints {
        if let Some(mpt) = ep
            .get("max_prompt_tokens")
            .or_else(|| ep.get("context_length"))
            .and_then(Value::as_i64)
            && mpt > 0
        {
            min_prompt_tokens = Some(match min_prompt_tokens {
                Some(cur) => cur.min(mpt),
                None => mpt,
            });
        }
        if let Some(pricing) = ep.get("pricing") {
            if let Some(p_in) = parse_price_per_token(pricing.get("prompt")) {
                let per_m = p_in * 1_000_000.0;
                best_input_price = Some(match best_input_price {
                    Some(cur) => cur.min(per_m),
                    None => per_m,
                });
            }
            if let Some(p_out) = parse_price_per_token(pricing.get("completion")) {
                let per_m = p_out * 1_000_000.0;
                best_output_price = Some(match best_output_price {
                    Some(cur) => cur.min(per_m),
                    None => per_m,
                });
            }
        }
    }

    if let Some(mpt) = min_prompt_tokens {
        model.context_window = Some(match model.context_window {
            Some(existing) => existing.min(mpt),
            None => mpt,
        });
    }
    if best_input_price.is_some() {
        model.cost_per_million_input = best_input_price;
    }
    if best_output_price.is_some() {
        model.cost_per_million_output = best_output_price;
    }
    Ok(())
}

fn build_models_page_url(
    provider_id: &str,
    api_format: InferenceApiFormat,
    base: &str,
    cursor: Option<&str>,
) -> String {
    if provider_id == "openai-codex" {
        return match cursor {
            Some(c) => format!("{base}/models?client_version=1.0.0&after={c}"),
            None => format!("{base}/models?client_version=1.0.0"),
        };
    }
    if provider_id == "openrouter" {
        return match cursor {
            Some(c) => format!("{base}/models/user?after={c}"),
            None => format!("{base}/models/user"),
        };
    }
    if is_opencode_provider(provider_id, base)
        && let Some(endpoint) = resolve_opencode_models_url(base)
    {
        return match cursor {
            Some(c) => format!("{endpoint}?after={c}"),
            None => endpoint,
        };
    }
    if api_format == InferenceApiFormat::AnthropicMessages {
        let endpoint = if base.ends_with("/v1") {
            format!("{base}/models")
        } else {
            format!("{base}/v1/models")
        };
        return match cursor {
            Some(c) => format!("{endpoint}?limit=1000&after_id={c}"),
            None => format!("{endpoint}?limit=1000"),
        };
    }
    match cursor {
        Some(c) => format!("{base}/models?after={c}"),
        None => format!("{base}/models"),
    }
}

fn extract_next_cursor(val: &Value) -> Option<String> {
    let has_more = val
        .get("has_more")
        .or_else(|| val.get("hasMore"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if let Some(tok) = val
        .get("next_page_token")
        .or_else(|| val.get("next_cursor"))
        .or_else(|| val.get("nextCursor"))
        .and_then(Value::as_str)
        && !tok.trim().is_empty()
    {
        return Some(tok.trim().to_owned());
    }
    if has_more
        && let Some(last_id) = val.get("last_id").and_then(Value::as_str)
        && !last_id.trim().is_empty()
    {
        return Some(last_id.trim().to_owned());
    }
    None
}

fn parse_catalog_item(
    provider_id: &str,
    borrowed_catalog: Option<&str>,
    item: &Value,
) -> Option<DiscoveredModel> {
    let raw_id = item
        .get("id")
        .or_else(|| item.get("slug"))
        .or_else(|| item.get("name"))
        .and_then(Value::as_str)?
        .trim();
    if raw_id.is_empty() {
        return None;
    }

    // Codex requires visibility == "list"
    if provider_id == "openai-codex"
        && let Some(vis) = item.get("visibility").and_then(Value::as_str)
        && vis != "list"
    {
        return None;
    }

    // OpenRouter requires output_modalities includes "text" and supported_parameters includes "tools"
    if provider_id == "openrouter" {
        if let Some(mods) = item
            .get("architecture")
            .and_then(|a| a.get("output_modalities"))
            .or_else(|| item.get("output_modalities"))
            .and_then(Value::as_array)
        {
            let has_text = mods.iter().any(|m| m.as_str() == Some("text"));
            if !has_text {
                return None;
            }
        }
        if let Some(params) = item.get("supported_parameters").and_then(Value::as_array) {
            let has_tools = params.iter().any(|p| p.as_str() == Some("tools"));
            if !has_tools {
                return None;
            }
        }
    }

    if is_non_chat_model(raw_id) {
        return None;
    }

    let name = item
        .get("display_name")
        .or_else(|| item.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(raw_id)
        .to_owned();

    let context_window = first_positive_i64(&[
        item.get("context_length"),
        item.get("context_window"),
        item.get("contextWindow"),
        item.get("input_token_limit"),
        item.get("inputTokenLimit"),
        item.get("max_input_tokens"),
        item.get("maxInputTokens"),
        item.get("top_provider")
            .and_then(|t| t.get("context_length")),
    ]);

    let max_tokens = first_positive_i64(&[
        item.get("max_output_tokens"),
        item.get("maxOutputTokens"),
        item.get("max_completion_tokens"),
        item.get("maxCompletionTokens"),
        item.get("max_tokens"),
        item.get("maxTokens"),
        item.get("output_token_limit"),
        item.get("outputTokenLimit"),
        item.get("top_provider")
            .and_then(|t| t.get("max_completion_tokens")),
        item.get("top_provider")
            .and_then(|t| t.get("max_output_tokens")),
        item.get("top_provider").and_then(|t| t.get("max_tokens")),
    ]);

    let supports_image_input = item
        .get("supports_image_input")
        .or_else(|| item.get("supportsImageInput"))
        .or_else(|| item.get("vision"))
        .and_then(Value::as_bool)
        .or_else(|| {
            item.get("architecture")
                .and_then(|a| a.get("input_modalities"))
                .or_else(|| item.get("input_modalities"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().any(|m| m.as_str() == Some("image")))
        })
        .unwrap_or_else(|| {
            raw_id.contains("vision")
                || raw_id.contains("gpt-4")
                || raw_id.contains("gpt-5")
                || raw_id.contains("claude-3")
                || raw_id.contains("claude-4")
                || raw_id.contains("gemini")
        });

    let supports_tools = item
        .get("supports_tools")
        .or_else(|| item.get("supportsTools"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let reasoning_levels = parse_upstream_reasoning_levels(item)
        .unwrap_or_else(|| infer_reasoning_levels(raw_id, borrowed_catalog));

    let cost_per_million_input = item
        .get("pricing")
        .and_then(|p| parse_price_per_token(p.get("prompt")))
        .map(|p| p * 1_000_000.0)
        .or_else(|| {
            parse_price_per_token(
                item.get("costPerMillionInput")
                    .or_else(|| item.get("cost_per_million_input")),
            )
        });
    let cost_per_million_output = item
        .get("pricing")
        .and_then(|p| parse_price_per_token(p.get("completion")))
        .map(|p| p * 1_000_000.0)
        .or_else(|| {
            parse_price_per_token(
                item.get("costPerMillionOutput")
                    .or_else(|| item.get("cost_per_million_output")),
            )
        });

    Some(DiscoveredModel {
        id: raw_id.to_owned(),
        name,
        context_window,
        max_tokens,
        reasoning_levels,
        supports_image_input,
        supports_tools,
        cost_per_million_input,
        cost_per_million_output,
        powered_by: None,
    })
}

fn first_positive_i64(candidates: &[Option<&Value>]) -> Option<i64> {
    candidates
        .iter()
        .flatten()
        .find_map(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .filter(|&n| n > 0)
}

fn parse_upstream_reasoning_levels(item: &Value) -> Option<Vec<ReasoningLevel>> {
    let arr = item
        .get("reasoning_levels")
        .or_else(|| item.get("reasoningLevels"))
        .and_then(Value::as_array)?;
    let parsed: Vec<ReasoningLevel> = arr
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|s| ReasoningLevel::parse(s).ok())
        .collect();
    Some(parsed)
}

/// Filter out non-chat models (embeddings, STT, TTS, image generation, moderation, rerank).
pub fn is_non_chat_model(model_id: &str) -> bool {
    let lc = model_id.to_ascii_lowercase();
    let patterns = [
        "embedding",
        "embed-",
        "text-embedding",
        "whisper",
        "tts-",
        "-tts",
        "gpt-transcribe",
        "transcribe",
        "dall-e",
        "gpt-image",
        "imagen",
        "flux",
        "stable-diffusion",
        "moderation",
        "omni-moderation",
        "rerank",
        "bge-",
        "realtime-audio",
    ];
    patterns.iter().any(|p| lc.contains(p))
}

fn infer_reasoning_levels(model_id: &str, borrowed_catalog: Option<&str>) -> Vec<ReasoningLevel> {
    let lc = model_id.to_ascii_lowercase();
    if lc.starts_with("gemini-4") {
        return vec![
            ReasoningLevel::Low,
            ReasoningLevel::Medium,
            ReasoningLevel::High,
        ];
    }
    if lc.contains("reasoner")
        || lc.contains("-r1")
        || lc.starts_with("o1")
        || lc.starts_with("o3")
        || lc.starts_with("o4")
        || lc.starts_with("gpt-5")
        || lc.contains("claude-sonnet-4")
        || lc.contains("claude-opus-4")
        || lc.contains("thinking")
        || borrowed_catalog == Some("deepseek") && lc.contains("r1")
    {
        return vec![
            ReasoningLevel::Off,
            ReasoningLevel::Low,
            ReasoningLevel::Medium,
            ReasoningLevel::High,
        ];
    }
    Vec::new()
}

fn parse_price_per_token(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if let Some(f) = v.as_f64() {
        return Some(f);
    }
    v.as_str().and_then(|s| s.trim().parse::<f64>().ok())
}

async fn read_bounded_bytes(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, GatewayError> {
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Failed reading model catalog body: {e}"),
            )
        })?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Model catalog response exceeded {max_bytes} byte limit"),
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn insert_hdr(headers: &mut HeaderMap, name: &str, value: &str) {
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
    use serde_json::json;

    #[test]
    fn parses_upstream_model_metadata_fields_directly() {
        let item = json!({
            "id": "auto/deepseek-v4.1-flash",
            "name": "Deepseek-V4.1-Flash-Auto",
            "contextWindow": 1048576,
            "maxTokens": 384000,
            "supportsImageInput": false,
            "supportsTools": true,
            "reasoningLevels": ["off", "high"],
            "costPerMillionInput": 0.15,
            "costPerMillionOutput": 0.6
        });
        let parsed = parse_catalog_item("magpie-local", None, &item).expect("parsed model");
        assert_eq!(parsed.context_window, Some(1_048_576));
        assert_eq!(parsed.max_tokens, Some(384_000));
        assert!(!parsed.supports_image_input);
        assert!(parsed.supports_tools);
        assert_eq!(
            parsed.reasoning_levels,
            vec![ReasoningLevel::Off, ReasoningLevel::High]
        );
        assert_eq!(parsed.cost_per_million_input, Some(0.15));
        assert_eq!(parsed.cost_per_million_output, Some(0.6));
    }
}
