//! Contract & validation for `botseat-computer` `POST /v1/infer/stream` (`FP-070`).

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::inference::ReasoningLevel;

pub const STREAM_INFER_MAX_INSTRUCTIONS_CHARS: usize = 20_000;
pub const STREAM_INFER_MAX_MESSAGES: usize = 40;
pub const STREAM_INFER_MAX_TOTAL_TEXT_CHARS: usize = 200_000;
pub const STREAM_INFER_MAX_IMAGES: usize = 2;
pub const STREAM_INFER_MAX_IMAGE_BASE64_LEN: usize = 4_000_000;
pub const STREAM_INFER_MIN_TOKENS: u32 = 64;
pub const STREAM_INFER_MAX_TOKENS: u32 = 8_192;
pub const STREAM_INFER_DEFAULT_MAX_TOKENS: u32 = 1_024;
pub const STREAM_INFER_MIN_TIMEOUT_MS: u64 = 1_000;
pub const STREAM_INFER_MAX_TIMEOUT_MS: u64 = 90_000;
pub const STREAM_INFER_DEFAULT_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInferenceImage {
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInferenceMessage {
    pub role: String,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<StreamInferenceImage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerStreamInferenceRequest {
    pub instructions: String,
    pub messages: Vec<StreamInferenceMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning: Option<ReasoningLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

impl ComputerStreamInferenceRequest {
    pub fn effective_reasoning(&self) -> ReasoningLevel {
        self.reasoning.unwrap_or(ReasoningLevel::Off)
    }

    pub fn effective_max_tokens(&self) -> u32 {
        self.max_tokens.unwrap_or(STREAM_INFER_DEFAULT_MAX_TOKENS)
    }

    pub fn effective_timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(STREAM_INFER_DEFAULT_TIMEOUT_MS)
    }

    pub fn has_images(&self) -> bool {
        self.messages.iter().any(|m| !m.images.is_empty())
    }

    /// Strictly validate payload constraints (`Spec 009` Requirement 4.1).
    pub fn validate(&self) -> Result<(), CoreError> {
        let instr = self.instructions.trim();
        if instr.is_empty() || instr.chars().count() > STREAM_INFER_MAX_INSTRUCTIONS_CHARS {
            return Err(CoreError::validation(
                "invalid_stream_infer_request",
                format!(
                    "instructions must be 1..={STREAM_INFER_MAX_INSTRUCTIONS_CHARS} characters"
                ),
            ));
        }

        if self.messages.is_empty() || self.messages.len() > STREAM_INFER_MAX_MESSAGES {
            return Err(CoreError::validation(
                "invalid_stream_infer_request",
                format!("messages must contain 1..={STREAM_INFER_MAX_MESSAGES} entries"),
            ));
        }

        let mut total_text_chars = 0usize;
        let mut total_images = 0usize;
        for msg in &self.messages {
            if !matches!(msg.role.as_str(), "user" | "assistant") {
                return Err(CoreError::validation(
                    "invalid_stream_infer_request",
                    format!("Unsupported message role '{}'", msg.role),
                ));
            }
            total_text_chars = total_text_chars.saturating_add(msg.text.chars().count());
            if total_text_chars > STREAM_INFER_MAX_TOTAL_TEXT_CHARS {
                return Err(CoreError::validation(
                    "invalid_stream_infer_request",
                    format!(
                        "total message text exceeds {STREAM_INFER_MAX_TOTAL_TEXT_CHARS} characters"
                    ),
                ));
            }
            for img in &msg.images {
                total_images += 1;
                if total_images > STREAM_INFER_MAX_IMAGES {
                    return Err(CoreError::validation(
                        "invalid_stream_infer_request",
                        format!("at most {STREAM_INFER_MAX_IMAGES} images are allowed"),
                    ));
                }
                if !matches!(
                    img.mime_type.as_str(),
                    "image/jpeg" | "image/png" | "image/webp"
                ) {
                    return Err(CoreError::validation(
                        "invalid_stream_infer_request",
                        format!("unsupported image mimeType '{}'", img.mime_type),
                    ));
                }
                if img.data_base64.is_empty()
                    || img.data_base64.len() > STREAM_INFER_MAX_IMAGE_BASE64_LEN
                {
                    return Err(CoreError::validation(
                        "invalid_stream_infer_request",
                        format!(
                            "image dataBase64 must be 1..={STREAM_INFER_MAX_IMAGE_BASE64_LEN} bytes"
                        ),
                    ));
                }
            }
        }

        if let Some(max_tok) = self.max_tokens
            && !(STREAM_INFER_MIN_TOKENS..=STREAM_INFER_MAX_TOKENS).contains(&max_tok)
        {
            return Err(CoreError::validation(
                "invalid_stream_infer_request",
                format!(
                    "maxTokens must be between {STREAM_INFER_MIN_TOKENS} and {STREAM_INFER_MAX_TOKENS}"
                ),
            ));
        }

        if let Some(timeout_ms) = self.timeout_ms
            && !(STREAM_INFER_MIN_TIMEOUT_MS..=STREAM_INFER_MAX_TIMEOUT_MS).contains(&timeout_ms)
        {
            return Err(CoreError::validation(
                "invalid_stream_infer_request",
                format!(
                    "timeoutMs must be between {STREAM_INFER_MIN_TIMEOUT_MS} and {STREAM_INFER_MAX_TIMEOUT_MS}"
                ),
            ));
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInferenceUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
}

/// NDJSON event lines emitted by `POST /v1/infer/stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ComputerStreamInferenceEvent {
    Delta {
        text: String,
    },
    Done {
        text: String,
        #[serde(
            rename = "providerId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        provider_id: Option<String>,
        #[serde(rename = "modelId", default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<StreamInferenceUsage>,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Request source marker for silent voice memory digestion (`FP-070`).
pub const VOICE_DIGEST_SILENT_SOURCE: &str = "voice-digest-silent";

/// Tools strictly stripped whenever a turn originates from `voice-digest-silent`.
pub const VOICE_DIGEST_FORBIDDEN_TOOLS: &[&str] = &[
    "SendToUser",
    "send_to_user",
    "host_screen",
    "enable_screen_control",
    "refresh_screen_controls",
    "dispatch_background_task",
    "screen_click",
    "screen_type",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceDigestIsolationPolicy {
    pub is_silent_digest: bool,
    pub is_delivery_owed: bool,
    pub allowed_tools: Vec<String>,
}

/// Enforce `voice-digest-silent` tool stripping & zero-user-reply guarantee.
pub fn apply_voice_digest_isolation(
    request_source: Option<&str>,
    candidate_tools: &[String],
) -> VoiceDigestIsolationPolicy {
    let is_silent = request_source
        .map(str::trim)
        .is_some_and(|s| s == VOICE_DIGEST_SILENT_SOURCE);
    if !is_silent {
        return VoiceDigestIsolationPolicy {
            is_silent_digest: false,
            is_delivery_owed: true,
            allowed_tools: candidate_tools.to_vec(),
        };
    }
    let allowed = candidate_tools
        .iter()
        .filter(|tool| {
            let t = tool.as_str();
            !VOICE_DIGEST_FORBIDDEN_TOOLS
                .iter()
                .any(|f| f.eq_ignore_ascii_case(t))
                && !t.to_ascii_lowercase().starts_with("host_screen")
                && !t.to_ascii_lowercase().starts_with("send_to_user")
        })
        .cloned()
        .collect();
    VoiceDigestIsolationPolicy {
        is_silent_digest: true,
        is_delivery_owed: false,
        allowed_tools: allowed,
    }
}
