//! Pure image generation & edit settings, magic-byte inspection, limits, and turn gating (`FP-064`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const IMAGE_GENERATION_MAX_CALLS_LIMIT: i32 = 100;
pub const IMAGE_GENERATION_MAX_INPUTS: usize = 16;
pub const IMAGE_GENERATION_MAX_BYTES: usize = 20 * 1024 * 1024;
pub const IMAGE_GENERATION_MAX_TOTAL_INPUT_BYTES: usize = 50 * 1024 * 1024;
pub const IMAGE_GENERATION_MAX_PROMPT_CHARS: usize = 32_000;
pub const IMAGE_TOOL_TIMEOUT_SECS: u64 = 300;
pub const IMAGE_TEST_UPSTREAM_TIMEOUT_SECS: u64 = 120;
pub const IMAGE_TEST_SERVER_TIMEOUT_SECS: u64 = 130;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImageModelRef {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationSettings {
    pub enabled: bool,
    pub model: Option<ImageModelRef>,
    pub edit_model: Option<ImageModelRef>,
    pub max_calls_per_turn: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawImageGenerationSettings {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    model: Option<ImageModelRef>,
    #[serde(default)]
    edit_model: Option<ImageModelRef>,
    #[serde(default)]
    max_calls_per_turn: Option<i32>,
}

impl<'de> Deserialize<'de> for ImageGenerationSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawImageGenerationSettings::deserialize(deserializer)?;
        let enabled = raw.enabled.unwrap_or_else(|| raw.model.is_some());
        Ok(Self {
            enabled,
            model: raw.model,
            edit_model: raw.edit_model,
            max_calls_per_turn: raw.max_calls_per_turn,
        })
    }
}

impl ImageGenerationSettings {
    /// True when image generation is both enabled and has a configured generation model.
    pub fn is_active(&self) -> bool {
        self.enabled && self.model.is_some()
    }

    /// Effective edit model inherits `model` when `edit_model` is unset.
    pub fn effective_edit_model(&self) -> Option<&ImageModelRef> {
        self.edit_model.as_ref().or(self.model.as_ref())
    }

    /// Normalize and validate image generation settings:
    /// - Clearing `model` automatically clears `edit_model` unless `edit_model` was explicitly supplied
    ///   without a `model` (which is rejected).
    /// - `max_calls_per_turn` must be `None` or `1..=100`.
    pub fn validate(&self) -> Result<(), CoreError> {
        if let Some(max_calls) = self.max_calls_per_turn
            && !(1..=IMAGE_GENERATION_MAX_CALLS_LIMIT).contains(&max_calls)
        {
            return Err(CoreError::validation(
                "invalid_image_generation_settings",
                format!("maxCallsPerTurn must be null or 1..={IMAGE_GENERATION_MAX_CALLS_LIMIT}"),
            ));
        }
        if self.model.is_none() && self.edit_model.is_some() {
            return Err(CoreError::validation(
                "invalid_image_generation_settings",
                "editModel cannot be set when model is null",
            ));
        }
        for r in [self.model.as_ref(), self.edit_model.as_ref()]
            .into_iter()
            .flatten()
        {
            if r.provider_id.trim().is_empty() || r.model_id.trim().is_empty() {
                return Err(CoreError::validation(
                    "invalid_image_generation_settings",
                    "Image model providerId and modelId must be non-empty",
                ));
            }
        }
        Ok(())
    }
}

/// Supported image binary magic formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageMagicFormat {
    Png,
    Jpeg,
    Webp,
}

impl ImageMagicFormat {
    pub const fn mime_type(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    pub const fn extension(&self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }
}

/// Detect PNG (`89 50 4E 47 0D 0A 1A 0A`), JPEG (`FF D8 FF`), or WEBP (`RIFF....WEBP`) from header bytes.
pub fn detect_image_magic(bytes: &[u8]) -> Option<ImageMagicFormat> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some(ImageMagicFormat::Png);
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some(ImageMagicFormat::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageMagicFormat::Webp);
    }
    None
}

/// Validate `GenerateImage` prompt (`1..=32,000` chars).
pub fn validate_image_prompt(prompt: &str) -> Result<String, CoreError> {
    let trimmed = prompt.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > IMAGE_GENERATION_MAX_PROMPT_CHARS {
        return Err(CoreError::validation(
            "invalid_image_prompt",
            format!("Prompt must be 1..={IMAGE_GENERATION_MAX_PROMPT_CHARS} characters"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate `size` against `^\d{2,5}x\d{2,5}$`.
pub fn validate_image_size(size: &str) -> Result<(), CoreError> {
    let Some((w, h)) = size.split_once('x') else {
        return Err(CoreError::validation(
            "invalid_image_size",
            "Image size must match ^\\d{2,5}x\\d{2,5}$",
        ));
    };
    let valid_part = |s: &str| (2..=5).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !valid_part(w) || !valid_part(h) {
        return Err(CoreError::validation(
            "invalid_image_size",
            "Image size must match ^\\d{2,5}x\\d{2,5}$",
        ));
    }
    Ok(())
}

/// Sanitize an optional output filename stem for `workspace/generated-images/<clean-stem>-<ts>-<rand8>.<ext>`.
pub fn sanitize_image_filename_stem(raw: Option<&str>) -> String {
    let mut stem = String::new();
    let mut prev_dash = false;
    if let Some(name) = raw {
        // Strip path components & extension
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let without_ext = base.split('.').next().unwrap_or(base);
        for ch in without_ext.chars() {
            let lower = ch.to_ascii_lowercase();
            if lower.is_ascii_alphanumeric() {
                stem.push(lower);
                prev_dash = false;
            } else if !stem.is_empty() && !prev_dash {
                stem.push('-');
                prev_dash = true;
            }
            if stem.len() >= 48 {
                break;
            }
        }
    }
    while stem.ends_with('-') {
        stem.pop();
    }
    if stem.is_empty() {
        "image".to_owned()
    } else {
        stem
    }
}

/// Decide whether a turn is eligible to expose the `GenerateImage` tool (`FP-064`).
pub fn is_generate_image_tool_exposed(
    global_model_configured: bool,
    bot_image_generation_enabled: bool,
    access_mode: &str,
    is_outcome_planning_thread: bool,
    subagent_type: Option<&str>,
) -> bool {
    if !global_model_configured
        || !bot_image_generation_enabled
        || access_mode != "full"
        || is_outcome_planning_thread
    {
        return false;
    }
    match subagent_type {
        None => true,
        Some("executor") | Some("knowledgeWork") => true,
        Some(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_magic_and_validates_settings_and_exposure() {
        assert_eq!(
            detect_image_magic(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00]),
            Some(ImageMagicFormat::Png)
        );
        assert_eq!(
            detect_image_magic(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageMagicFormat::Jpeg)
        );
        assert_eq!(
            detect_image_magic(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            Some(ImageMagicFormat::Webp)
        );
        assert_eq!(detect_image_magic(b"<svg></svg>"), None);

        let mut cfg = ImageGenerationSettings {
            enabled: true,
            model: Some(ImageModelRef {
                provider_id: "openai".to_owned(),
                model_id: "gpt-image-1".to_owned(),
            }),
            edit_model: None,
            max_calls_per_turn: Some(5),
        };
        assert!(cfg.validate().is_ok());
        assert!(cfg.is_active());
        assert_eq!(cfg.effective_edit_model(), cfg.model.as_ref());

        // Legacy JSON without `enabled` infers `enabled = model.is_some()`.
        let legacy: ImageGenerationSettings = serde_json::from_str(
            r#"{"model":{"providerId":"openai","modelId":"gpt-image-1"},"maxCallsPerTurn":4}"#,
        )
        .unwrap();
        assert!(legacy.enabled);
        assert!(legacy.is_active());

        let legacy_empty: ImageGenerationSettings = serde_json::from_str(r#"{}"#).unwrap();
        assert!(!legacy_empty.enabled);
        assert!(!legacy_empty.is_active());

        // Explicit `enabled: false` preserves configured model while deactivating tool.
        let disabled: ImageGenerationSettings = serde_json::from_str(
            r#"{"enabled":false,"model":{"providerId":"openai","modelId":"gpt-image-1"}}"#,
        )
        .unwrap();
        assert!(!disabled.enabled);
        assert!(!disabled.is_active());
        assert!(disabled.model.is_some());

        cfg.model = None;
        cfg.edit_model = Some(ImageModelRef {
            provider_id: "openai".to_owned(),
            model_id: "gpt-image-1".to_owned(),
        });
        assert!(cfg.validate().is_err());

        assert!(validate_image_size("1024x1024").is_ok());
        assert!(validate_image_size("5x5").is_err());
        assert!(validate_image_size("1024x1024x1").is_err());

        assert!(is_generate_image_tool_exposed(
            true, true, "full", false, None
        ));
        assert!(is_generate_image_tool_exposed(
            true,
            true,
            "full",
            false,
            Some("executor")
        ));
        assert!(!is_generate_image_tool_exposed(
            true,
            true,
            "full",
            false,
            Some("explorer")
        ));
        assert!(!is_generate_image_tool_exposed(
            true, false, "full", false, None
        ));
        assert!(!is_generate_image_tool_exposed(
            true,
            true,
            "read_only",
            false,
            None
        ));
        assert!(!is_generate_image_tool_exposed(
            true, true, "full", true, None
        ));
    }
}
