//! Three image generation & edit adapters: OpenAI, OpenRouter, and Codex OAuth (`FP-064`).
//!
//! Strictly enforces:
//! - 300s tool timeout (or caller-specified 120s test timeout)
//! - ZERO automatic retry on upstream failure (prevent duplicate billing)
//! - Output validation: `<= 20 MiB` and PNG/JPEG/WEBP magic bytes (both `b64_json` and safe HTTP(S) `url`)

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::image_generation::{
    IMAGE_GENERATION_MAX_BYTES, IMAGE_TOOL_TIMEOUT_SECS, ImageMagicFormat, detect_image_magic,
};
use botseat_core::inference::{BOTSEAT_NO_AUTH_KEY, InferenceApiFormat, sanitize_error_message};
use botseat_core::web_tools::validate_http_url_no_creds;
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::image_generation::input_images::ValidatedInputImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageAdapterKind {
    Openai,
    Openrouter,
    Codex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageCandidateModel {
    pub id: String,
    pub name: String,
    pub text_to_image: bool,
    pub editing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_input_images: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct ImageProviderAuth {
    pub api_key: Option<String>,
    pub oauth_access_token: Option<String>,
    pub chatgpt_account_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImageAdapterRequest {
    pub adapter: ImageAdapterKind,
    pub base_url: String,
    pub model_id: String,
    pub prompt: String,
    pub size: Option<String>,
    pub input_images: Vec<ValidatedInputImage>,
    pub auth: ImageProviderAuth,
    pub timeout_secs: u64,
    pub supports_editing: bool,
    pub max_input_images: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct ImageGenerationResult {
    pub bytes: Vec<u8>,
    pub format: ImageMagicFormat,
    pub revised_prompt: Option<String>,
}

/// Resolve which image adapter handles `(provider_id, api_format)`.
pub fn resolve_adapter_kind(
    provider_id: &str,
    api_format: InferenceApiFormat,
) -> Option<ImageAdapterKind> {
    match provider_id {
        "openrouter" => Some(ImageAdapterKind::Openrouter),
        "openai-codex" => Some(ImageAdapterKind::Codex),
        "openai" => Some(ImageAdapterKind::Openai),
        _ if api_format.is_openai_family() => Some(ImageAdapterKind::Openai),
        _ => None,
    }
}

/// Discover image-capable candidate models for a supported provider (`FP-064` §4.2).
pub async fn discover_image_models(
    client: &reqwest::Client,
    adapter: ImageAdapterKind,
    base_url: &str,
    auth: &ImageProviderAuth,
) -> Result<Vec<ImageCandidateModel>, String> {
    let base = base_url.trim_end_matches('/');
    match adapter {
        ImageAdapterKind::Codex => Ok(vec![ImageCandidateModel {
            id: "gpt-image-2".to_owned(),
            name: "GPT Image 2".to_owned(),
            text_to_image: true,
            editing: true,
            max_input_images: Some(16),
        }]),
        ImageAdapterKind::Openrouter => {
            let tok = auth.api_key.as_deref().unwrap_or(BOTSEAT_NO_AUTH_KEY);
            let resp = client
                .get(format!("{base}/images/models"))
                .bearer_auth(tok)
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .map_err(|e| format!("OpenRouter image models error: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "OpenRouter image models returned HTTP {}",
                    resp.status().as_u16()
                ));
            }
            let val: Value = resp
                .json()
                .await
                .map_err(|e| format!("Invalid OpenRouter image models JSON: {e}"))?;
            let items = val
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut out = Vec::new();
            for item in items {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                // Filter out pure SVG generators
                if let Some(formats) = item.get("output_formats").and_then(Value::as_array) {
                    let only_svg = !formats.is_empty()
                        && formats
                            .iter()
                            .all(|f| f.as_str().is_some_and(|s| s.eq_ignore_ascii_case("svg")));
                    if only_svg {
                        continue;
                    }
                }
                let max_refs = item
                    .get("input_references")
                    .and_then(|r| r.get("max"))
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                out.push(ImageCandidateModel {
                    id: id.to_owned(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned(),
                    text_to_image: true,
                    editing: max_refs.is_some_and(|m| m > 0),
                    max_input_images: max_refs,
                });
            }
            Ok(out)
        }
        ImageAdapterKind::Openai => {
            let tok = auth.api_key.as_deref().unwrap_or(BOTSEAT_NO_AUTH_KEY);
            // Try `/models?kind=image` first, fall back to `/models`
            let primary = client
                .get(format!("{base}/models?kind=image"))
                .bearer_auth(tok)
                .timeout(Duration::from_secs(10))
                .send()
                .await;
            let resp = match primary {
                Ok(r) if r.status().is_success() => r,
                _ => client
                    .get(format!("{base}/models"))
                    .bearer_auth(tok)
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await
                    .map_err(|e| format!("OpenAI image models error: {e}"))?,
            };
            if !resp.status().is_success() {
                return Err(format!(
                    "OpenAI image models returned HTTP {}",
                    resp.status().as_u16()
                ));
            }
            let val: Value = resp
                .json()
                .await
                .map_err(|e| format!("Invalid OpenAI models JSON: {e}"))?;
            let items = val
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut out = Vec::new();
            for item in items {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let lc = id.to_ascii_lowercase();
                if lc.contains("image")
                    || lc.contains("dall-e")
                    || lc.contains("flux")
                    || lc.contains("imagen")
                {
                    out.push(ImageCandidateModel {
                        id: id.to_owned(),
                        name: id.to_owned(),
                        text_to_image: true,
                        editing: !lc.contains("dall-e-3"),
                        max_input_images: Some(16),
                    });
                }
            }
            Ok(out)
        }
    }
}

/// Execute a single image generation or edit request (ZERO automatic retries on failure!).
pub async fn generate_or_edit_image(
    client: &reqwest::Client,
    req: &ImageAdapterRequest,
) -> Result<ImageGenerationResult, String> {
    let is_edit = !req.input_images.is_empty();
    if is_edit {
        if !req.supports_editing {
            return Err(format!(
                "Model '{}' does not support image editing; refusing to drop input_images",
                req.model_id
            ));
        }
        if let Some(max_inputs) = req.max_input_images
            && req.input_images.len() > max_inputs
        {
            return Err(format!(
                "Model '{}' supports at most {} input images, got {}",
                req.model_id,
                max_inputs,
                req.input_images.len()
            ));
        }
    }

    let timeout = Duration::from_secs(if req.timeout_secs == 0 {
        IMAGE_TOOL_TIMEOUT_SECS
    } else {
        req.timeout_secs
    });
    let base = req.base_url.trim_end_matches('/');
    let secrets: Vec<&str> = [
        req.auth.api_key.as_deref(),
        req.auth.oauth_access_token.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();

    let resp = match req.adapter {
        ImageAdapterKind::Openai => {
            let tok = req
                .auth
                .api_key
                .as_deref()
                .or(req.auth.oauth_access_token.as_deref())
                .unwrap_or(BOTSEAT_NO_AUTH_KEY);
            if !is_edit {
                let mut body = json!({
                    "model": req.model_id,
                    "prompt": req.prompt,
                    "n": 1,
                    "response_format": "b64_json",
                });
                if let Some(size) = &req.size {
                    body["size"] = json!(size);
                }
                client
                    .post(format!("{base}/images/generations"))
                    .bearer_auth(tok)
                    .json(&body)
                    .timeout(timeout)
                    .send()
                    .await
            } else {
                let mut form = Form::new()
                    .text("model", req.model_id.clone())
                    .text("prompt", req.prompt.clone())
                    .text("n", "1");
                if let Some(size) = &req.size {
                    form = form.text("size", size.clone());
                }
                let field_name = if req.input_images.len() == 1 {
                    "image"
                } else {
                    "image[]"
                };
                for img in &req.input_images {
                    let part = Part::bytes(img.bytes.clone())
                        .file_name(img.file_name.clone())
                        .mime_str(img.format.mime_type())
                        .map_err(|e| format!("Invalid image MIME: {e}"))?;
                    form = form.part(field_name, part);
                }
                client
                    .post(format!("{base}/images/edits"))
                    .bearer_auth(tok)
                    .multipart(form)
                    .timeout(timeout)
                    .send()
                    .await
            }
        }
        ImageAdapterKind::Openrouter => {
            let tok = req.auth.api_key.as_deref().unwrap_or(BOTSEAT_NO_AUTH_KEY);
            let mut body = json!({
                "model": req.model_id,
                "prompt": req.prompt,
                "n": 1,
            });
            if let Some(size) = &req.size {
                body["size"] = json!(size);
            }
            if is_edit {
                let refs: Vec<Value> = req
                    .input_images
                    .iter()
                    .map(|img| {
                        json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{}", img.format.mime_type(), STANDARD.encode(&img.bytes)),
                            }
                        })
                    })
                    .collect();
                body["input_references"] = Value::Array(refs);
            }
            client
                .post(format!("{base}/images"))
                .bearer_auth(tok)
                .json(&body)
                .timeout(timeout)
                .send()
                .await
        }
        ImageAdapterKind::Codex => {
            let tok = req
                .auth
                .oauth_access_token
                .as_deref()
                .or(req.auth.api_key.as_deref())
                .ok_or_else(|| "Codex image adapter requires OAuth access token".to_owned())?;
            let path = if is_edit {
                format!("{base}/images/edits")
            } else {
                format!("{base}/images/generations")
            };
            let mut body = json!({
                "model": req.model_id,
                "prompt": req.prompt,
                "n": 1,
            });
            if let Some(size) = &req.size {
                body["size"] = json!(size);
            }
            if is_edit {
                let imgs: Vec<Value> = req
                    .input_images
                    .iter()
                    .map(|img| {
                        json!({
                            "mime_type": img.format.mime_type(),
                            "b64_json": STANDARD.encode(&img.bytes),
                        })
                    })
                    .collect();
                body["images"] = Value::Array(imgs);
            }
            let mut builder = client
                .post(path)
                .bearer_auth(tok)
                .header("x-codex-image-turn-id", Uuid::new_v4().to_string())
                .json(&body)
                .timeout(timeout);
            if let Some(acct) = req.auth.chatgpt_account_id.as_deref() {
                builder = builder.header("chatgpt-account-id", acct);
            }
            builder.send().await
        }
    }
    .map_err(|e| sanitize_error_message(&format!("Image upstream request failed: {e}"), &secrets))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(sanitize_error_message(
            &format!("Image upstream HTTP {status}: {text}"),
            &secrets,
        ));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid image upstream JSON: {e}"))?;

    let item = val
        .get("data")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .unwrap_or(&val);

    let revised_prompt = item
        .get("revised_prompt")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let raw_bytes = if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
        let decoded = STANDARD
            .decode(b64.trim().as_bytes())
            .map_err(|_| "Upstream returned invalid base64 image data".to_owned())?;
        if decoded.len() > IMAGE_GENERATION_MAX_BYTES {
            return Err("Generated image exceeds 20 MiB limit".to_owned());
        }
        decoded
    } else if let Some(url) = item.get("url").and_then(Value::as_str) {
        let safe_url = validate_http_url_no_creds(url).map_err(|e| e.to_string())?;
        download_bounded_image(client, &safe_url, timeout).await?
    } else {
        return Err("Upstream image response contained neither b64_json nor url".to_owned());
    };

    let format = detect_image_magic(&raw_bytes)
        .ok_or_else(|| "Generated image failed PNG/JPEG/WEBP magic byte validation".to_owned())?;

    Ok(ImageGenerationResult {
        bytes: raw_bytes,
        format,
        revised_prompt,
    })
}

async fn download_bounded_image(
    client: &reqwest::Client,
    url: &str,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let resp = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| format!("Failed downloading generated image URL: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Generated image URL returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Image download stream error: {e}"))?;
        if out.len().saturating_add(chunk.len()) > IMAGE_GENERATION_MAX_BYTES {
            return Err("Downloaded generated image exceeded 20 MiB limit".to_owned());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}
