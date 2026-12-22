//! 7-tier reasoning level validation and context window / compaction threshold rules (`FP-060`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const MIN_CONTEXT_WINDOW_LIMIT: i64 = 16_000;
pub const MIN_COMPACTION_THRESHOLD_PERCENT: i32 = 50;
pub const MAX_COMPACTION_THRESHOLD_PERCENT: i32 = 95;
pub const DEFAULT_COMPACTION_THRESHOLD_PERCENT: i32 = 90;
pub const DEFAULT_REASONING_LEVEL: ReasoningLevel = ReasoningLevel::Medium;

/// 7 standardized reasoning effort levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningLevel {
    pub const ALL: &'static [ReasoningLevel] = &[
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Xhigh,
        Self::Max,
    ];

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "minimal" => Ok(Self::Minimal),
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "xhigh" => Ok(Self::Xhigh),
            "max" => Ok(Self::Max),
            other => Err(CoreError::validation(
                "invalid_reasoning_level",
                format!("Unsupported reasoning level '{other}'"),
            )),
        }
    }
}

/// Validate a requested `reasoning` level against a model's declared supported levels.
///
/// Rules (`FP-060`):
/// - For models with NO reasoning levels (`supported.is_empty()`), `ReasoningLevel::Off` is treated
///   as an omit-field sentinel (`Ok(None)`) rather than an error, while non-`off` levels are rejected.
/// - For models that declare supported levels (including mandatory-reasoning models like Gemini 4
///   which omit `off`), the requested level must be in `supported`.
pub fn validate_reasoning_level(
    requested: ReasoningLevel,
    supported: &[ReasoningLevel],
    model_id: &str,
) -> Result<Option<ReasoningLevel>, CoreError> {
    if supported.is_empty() {
        if requested == ReasoningLevel::Off {
            return Ok(None);
        }
        return Err(CoreError::validation(
            "invalid_reasoning_level",
            format!(
                "Model '{}' does not support reasoning level '{}'",
                model_id,
                requested.as_str()
            ),
        ));
    }

    if !supported.contains(&requested) {
        return Err(CoreError::validation(
            "invalid_reasoning_level",
            format!(
                "Reasoning level '{}' is not supported by model '{}'",
                requested.as_str(),
                model_id
            ),
        ));
    }

    if requested == ReasoningLevel::Off {
        Ok(None)
    } else {
        Ok(Some(requested))
    }
}

/// Validate `contextWindowLimit`: `>= 16,000` and `<= model_max_context_window` (when known).
pub fn validate_context_window_limit(
    limit: i64,
    model_max_context_window: Option<i64>,
) -> Result<i64, CoreError> {
    if limit < MIN_CONTEXT_WINDOW_LIMIT {
        return Err(CoreError::validation(
            "invalid_context_window_limit",
            format!("contextWindowLimit must be >= {MIN_CONTEXT_WINDOW_LIMIT}"),
        ));
    }
    if let Some(max_ctx) = model_max_context_window
        && max_ctx >= MIN_CONTEXT_WINDOW_LIMIT
        && limit > max_ctx
    {
        return Err(CoreError::validation(
            "invalid_context_window_limit",
            format!("contextWindowLimit ({limit}) exceeds model maximum ({max_ctx})"),
        ));
    }
    Ok(limit)
}

/// Validate `compactionThresholdPercent`: safe integer in `50..=95`.
pub fn validate_compaction_threshold_percent(percent: i32) -> Result<i32, CoreError> {
    if !(MIN_COMPACTION_THRESHOLD_PERCENT..=MAX_COMPACTION_THRESHOLD_PERCENT).contains(&percent) {
        return Err(CoreError::validation(
            "invalid_compaction_threshold",
            format!(
                "compactionThresholdPercent must be between {MIN_COMPACTION_THRESHOLD_PERCENT} and {MAX_COMPACTION_THRESHOLD_PERCENT}"
            ),
        ));
    }
    Ok(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_reasoning_and_context_limits() {
        // Non-reasoning model accepts Off as omit sentinel, rejects High
        assert_eq!(
            validate_reasoning_level(ReasoningLevel::Off, &[], "gpt-4o-mini").unwrap(),
            None
        );
        assert!(validate_reasoning_level(ReasoningLevel::High, &[], "gpt-4o-mini").is_err());

        // Mandatory-reasoning model (e.g. Gemini 4) rejects Off
        let gemini4 = &[
            ReasoningLevel::Low,
            ReasoningLevel::Medium,
            ReasoningLevel::High,
        ];
        assert!(validate_reasoning_level(ReasoningLevel::Off, gemini4, "gemini-4-neon").is_err());
        assert_eq!(
            validate_reasoning_level(ReasoningLevel::Medium, gemini4, "gemini-4-neon").unwrap(),
            Some(ReasoningLevel::Medium)
        );

        assert!(validate_context_window_limit(15_999, Some(128_000)).is_err());
        assert_eq!(
            validate_context_window_limit(16_000, Some(128_000)).unwrap(),
            16_000
        );
        assert!(validate_context_window_limit(200_000, Some(128_000)).is_err());

        assert!(validate_compaction_threshold_percent(49).is_err());
        assert!(validate_compaction_threshold_percent(96).is_err());
        assert_eq!(validate_compaction_threshold_percent(90).unwrap(), 90);
    }
}
