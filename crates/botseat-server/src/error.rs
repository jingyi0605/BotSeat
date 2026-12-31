//! Unified HTTP error response mapping strictly aligned with `ApiErrorEnvelope`.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enterprise::PolicyDenial;
use botseat_core::{ApiErrorBody, ApiErrorEnvelope, CoreError};
use botseat_db::DbError;
use serde_json::Value;

/// HTTP-level API error returned by all `botseat-server` handlers and middleware.
#[derive(Debug)]
pub enum ApiError {
    Core(CoreError),
    Custom {
        status: StatusCode,
        code: String,
        message: String,
        retryable: bool,
        details: Option<Value>,
    },
    RangeNotSatisfiable {
        total_size: u64,
    },
}

impl ApiError {
    pub fn custom(
        status: StatusCode,
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self::Custom {
            status,
            code: code.into(),
            message: message.into(),
            retryable,
            details: None,
        }
    }

    pub fn with_details(mut self, extra: Value) -> Self {
        match &mut self {
            Self::Core(c) => {
                *c = c.clone().with_details(extra);
            }
            Self::Custom { details, .. } => {
                *details = Some(extra);
            }
            Self::RangeNotSatisfiable { .. } => {}
        }
        self
    }

    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Core(CoreError::validation(code, message))
    }

    pub fn unauthorized(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Core(CoreError::unauthorized(code, message))
    }

    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Core(CoreError::forbidden(code, message))
    }

    pub fn not_found(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Core(CoreError::not_found(code, message))
    }

    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Core(CoreError::conflict(code, message))
    }

    pub fn payload_too_large(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::custom(StatusCode::PAYLOAD_TOO_LARGE, code, message, false)
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::custom(StatusCode::TOO_MANY_REQUESTS, "rate_limited", message, true)
    }

    pub fn unavailable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Core(CoreError::unavailable(code, message))
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Core(c) => {
                StatusCode::from_u16(c.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            }
            Self::Custom { status, .. } => *status,
            Self::RangeNotSatisfiable { .. } => StatusCode::RANGE_NOT_SATISFIABLE,
        }
    }
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        Self::Core(err)
    }
}

impl From<DbError> for ApiError {
    fn from(err: DbError) -> Self {
        Self::Core(err.to_core_error())
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        Self::Core(DbError::from(err).to_core_error())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Core(core) => {
                let status = StatusCode::from_u16(core.http_status())
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                let envelope = core.to_envelope();
                (status, Json(envelope)).into_response()
            }
            Self::Custom {
                status,
                code,
                message,
                retryable,
                details,
            } => {
                let envelope = ApiErrorEnvelope {
                    error: ApiErrorBody {
                        code,
                        message,
                        retryable,
                        details,
                    },
                };
                (status, Json(envelope)).into_response()
            }
            Self::RangeNotSatisfiable { total_size } => {
                let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total_size}")) {
                    resp.headers_mut().insert(header::CONTENT_RANGE, val);
                }
                resp
            }
        }
    }
}

impl From<PolicyDenial> for ApiError {
    fn from(denial: PolicyDenial) -> Self {
        Self::Custom {
            status: StatusCode::FORBIDDEN,
            code: denial.code.to_owned(),
            message: denial.message,
            retryable: false,
            details: Some(serde_json::json!({
                "policyKey": denial.policy_key,
            })),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
