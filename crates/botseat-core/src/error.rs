//! Unified domain error types and standardized API error envelope.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Standardized outer JSON error envelope returned by all BotSeat APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApiErrorEnvelope {
    pub error: ApiErrorBody,
}

/// Structured inner error payload matching `{ "code", "message", "retryable", "details" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Pure domain error taxonomy mapped deterministically to HTTP status codes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    #[error("{code}: {message}")]
    Validation {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    Unauthorized {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    Forbidden {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    NotFound {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    Conflict {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    Unprocessable {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    UpgradeRequired {
        code: String,
        message: String,
        details: Option<Value>,
    },
    #[error("{code}: {message}")]
    Unavailable {
        code: String,
        message: String,
        details: Option<Value>,
    },
}

impl CoreError {
    pub fn validation(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Validation {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn unauthorized(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Unauthorized {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn not_found(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::NotFound {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Conflict {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn unprocessable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Unprocessable {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn upgrade_required(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::UpgradeRequired {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn unavailable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Unavailable {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, value: Value) -> Self {
        match &mut self {
            Self::Validation { details, .. }
            | Self::Unauthorized { details, .. }
            | Self::Forbidden { details, .. }
            | Self::NotFound { details, .. }
            | Self::Conflict { details, .. }
            | Self::Unprocessable { details, .. }
            | Self::UpgradeRequired { details, .. }
            | Self::Unavailable { details, .. } => {
                *details = Some(value);
            }
        }
        self
    }

    /// Build the canonical stale screen control lease generation conflict error.
    pub fn stale_control_generation(expected_generation: u64, current_generation: u64) -> Self {
        Self::conflict(
            "stale_control_generation",
            "Screen control lease has been transferred to a newer session",
        )
        .with_details(serde_json::json!({
            "expectedGeneration": expected_generation,
            "currentGeneration": current_generation,
        }))
    }

    /// Deterministic HTTP status code for this error variant.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Validation { .. } => 400,
            Self::Unauthorized { .. } => 401,
            Self::Forbidden { .. } => 403,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::Unprocessable { .. } => 422,
            Self::UpgradeRequired { .. } => 426,
            Self::Unavailable { .. } => 503,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            Self::Validation { code, .. }
            | Self::Unauthorized { code, .. }
            | Self::Forbidden { code, .. }
            | Self::NotFound { code, .. }
            | Self::Conflict { code, .. }
            | Self::Unprocessable { code, .. }
            | Self::UpgradeRequired { code, .. }
            | Self::Unavailable { code, .. } => code,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Validation { message, .. }
            | Self::Unauthorized { message, .. }
            | Self::Forbidden { message, .. }
            | Self::NotFound { message, .. }
            | Self::Conflict { message, .. }
            | Self::Unprocessable { message, .. }
            | Self::UpgradeRequired { message, .. }
            | Self::Unavailable { message, .. } => message,
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }

    pub fn details(&self) -> Option<&Value> {
        match self {
            Self::Validation { details, .. }
            | Self::Unauthorized { details, .. }
            | Self::Forbidden { details, .. }
            | Self::NotFound { details, .. }
            | Self::Conflict { details, .. }
            | Self::Unprocessable { details, .. }
            | Self::UpgradeRequired { details, .. }
            | Self::Unavailable { details, .. } => details.as_ref(),
        }
    }

    /// Convert into the wire-level JSON error envelope.
    pub fn to_envelope(&self) -> ApiErrorEnvelope {
        ApiErrorEnvelope {
            error: ApiErrorBody {
                code: self.code().to_owned(),
                message: self.message().to_owned(),
                retryable: self.retryable(),
                details: self.details().cloned(),
            },
        }
    }
}

/// Normalize uppercase or hyphenated legacy Hub error codes into snake_case.
pub fn normalize_enterprise_error_code(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unknown_error".to_owned();
    }
    trimmed
        .chars()
        .map(|c| match c {
            '-' | ' ' => '_',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_http_statuses_and_envelope_correctly() {
        let err = CoreError::stale_control_generation(4, 5);
        assert_eq!(err.http_status(), 409);
        assert!(!err.retryable());

        let env = err.to_envelope();
        let json = serde_json::to_value(&env).expect("serialize envelope");
        assert_eq!(json["error"]["code"], "stale_control_generation");
        assert_eq!(json["error"]["retryable"], false);
        assert_eq!(json["error"]["details"]["expectedGeneration"], 4);
        assert_eq!(json["error"]["details"]["currentGeneration"], 5);

        let unavailable = CoreError::unavailable("hub_unreachable", "Hub connection timed out");
        assert_eq!(unavailable.http_status(), 503);
        assert!(unavailable.retryable());
        assert!(unavailable.to_envelope().error.details.is_none());

        assert_eq!(
            CoreError::validation("invalid_request", "bad").http_status(),
            400
        );
        assert_eq!(
            CoreError::unauthorized("unauthorized", "login").http_status(),
            401
        );
        assert_eq!(
            CoreError::forbidden("forbidden", "denied").http_status(),
            403
        );
        assert_eq!(
            CoreError::not_found("not_found", "missing").http_status(),
            404
        );
        assert_eq!(
            CoreError::unprocessable("evidence_missing", "need proof").http_status(),
            422
        );
        assert_eq!(
            CoreError::upgrade_required("enterprise_capability_missing", "upgrade").http_status(),
            426
        );
    }

    #[test]
    fn normalizes_legacy_enterprise_codes() {
        assert_eq!(
            normalize_enterprise_error_code("MEMBER_ACCESS_BLOCKED"),
            "member_access_blocked"
        );
        assert_eq!(
            normalize_enterprise_error_code("client-incompatible-mandatory"),
            "client_incompatible_mandatory"
        );
        assert_eq!(normalize_enterprise_error_code("   "), "unknown_error");
    }
}
