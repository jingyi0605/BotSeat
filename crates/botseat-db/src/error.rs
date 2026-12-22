//! Database layer error taxonomy mapping SQLSTATE codes to sanitized semantic domain errors.

use botseat_core::CoreError;
use thiserror::Error;

/// Unified error type returned by `botseat-db`.
#[derive(Debug, Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),

    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("domain error: {0}")]
    Core(#[from] CoreError),

    #[error("unsafe test database target rejected: {0}")]
    UnsafeTestDatabase(String),

    #[error(
        "legacy Prisma schema detected ({tables:?}); refuse to run migrations in-place—export via Portable Archive v1 first"
    )]
    LegacyPrismaSchemaDetected { tables: Vec<String> },

    #[error("archive error ({code}): {message}")]
    Archive { code: String, message: String },

    #[error("cryptography error: {0}")]
    Crypto(String),

    #[error("password verification error: {0}")]
    Password(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

impl DbError {
    /// Convert a `sqlx::Error` into a semantic `DbError`, translating PostgreSQL
    /// unique violations (`23505`) into `CoreError::Conflict` without leaking raw SQL.
    pub fn from_sqlx_unique(err: sqlx::Error, conflict_code: &str, message: &str) -> Self {
        if let sqlx::Error::Database(ref db_err) = err
            && db_err.code().as_deref() == Some("23505")
        {
            return Self::Core(CoreError::conflict(conflict_code, message));
        }
        Self::Sqlx(err)
    }

    /// Map a `DbError` into a client-safe, sanitized `CoreError` suitable for API responses.
    /// Raw SQL error strings, connection URLs, and cryptographic details are NEVER exposed.
    /// Only genuine database connectivity/shutdown failures are marked `retryable = true` (503).
    pub fn to_core_error(&self) -> CoreError {
        match self {
            Self::Core(e) => e.clone(),
            Self::Sqlx(sqlx_err) => map_sqlx_error(sqlx_err),
            Self::LegacyPrismaSchemaDetected { .. } => CoreError::conflict(
                "legacy_prisma_schema_detected",
                "Legacy Prisma database detected; export via Portable Archive v1 before initializing",
            ),
            Self::UnsafeTestDatabase(_) => CoreError::validation(
                "unsafe_test_database",
                "Refused connection to a non-test database target",
            ),
            Self::Archive { code, message } => CoreError::validation(code.clone(), message.clone()),
            Self::Crypto(_) => {
                CoreError::validation("crypto_error", "Database cryptographic operation failed")
            }
            Self::Password(_) => CoreError::validation(
                "password_verification_error",
                "Password verification failed",
            ),
            Self::Json(_) => CoreError::validation("invalid_json", "Invalid JSON data payload"),
            Self::Migrate(_) => CoreError::conflict(
                "database_migration_failed",
                "Database schema migration failed",
            ),
            Self::Io(_) => {
                CoreError::validation("storage_io_error", "Local storage I/O operation failed")
            }
        }
    }

    pub fn archive(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Archive {
            code: code.into(),
            message: message.into(),
        }
    }
}

fn map_sqlx_error(err: &sqlx::Error) -> CoreError {
    match err {
        sqlx::Error::RowNotFound => CoreError::not_found(
            "record_not_found",
            "Requested database record was not found",
        ),
        sqlx::Error::Database(db_err) => match db_err.code().as_deref() {
            Some("23505") => {
                CoreError::conflict("unique_violation", "A conflicting record already exists")
            }
            Some("23503") => CoreError::conflict(
                "foreign_key_violation",
                "Referenced record does not exist or cannot be removed while referenced",
            ),
            Some("23514") => CoreError::validation(
                "check_constraint_violation",
                "Input violates a database check constraint",
            ),
            Some("23502") => {
                CoreError::validation("not_null_violation", "A required database field was null")
            }
            Some(code) if code.starts_with("08") || matches!(code, "57P01" | "57P02" | "57P03") => {
                CoreError::unavailable(
                    "database_unavailable",
                    "PostgreSQL connection temporarily unavailable",
                )
            }
            _ => CoreError::validation("database_operation_failed", "Database operation failed"),
        },
        sqlx::Error::PoolTimedOut
        | sqlx::Error::Io(_)
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => CoreError::unavailable(
            "database_unavailable",
            "PostgreSQL connection temporarily unavailable",
        ),
        _ => CoreError::validation("database_operation_failed", "Database operation failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_errors_and_marks_only_connectivity_failures_retryable() {
        let prisma = DbError::LegacyPrismaSchemaDetected {
            tables: vec!["_prisma_migrations".to_owned()],
        }
        .to_core_error();
        assert_eq!(prisma.http_status(), 409);
        assert!(!prisma.retryable());

        let crypto = DbError::Crypto("raw secret detail leaked?".to_owned()).to_core_error();
        assert_eq!(crypto.http_status(), 400);
        assert!(!crypto.retryable());
        assert!(!crypto.message().contains("raw secret"));

        let json_err = DbError::Json(serde_json::from_str::<serde_json::Value>("{").unwrap_err())
            .to_core_error();
        assert_eq!(json_err.http_status(), 400);
        assert!(!json_err.retryable());

        let conn_err = DbError::Sqlx(sqlx::Error::PoolTimedOut).to_core_error();
        assert_eq!(conn_err.http_status(), 503);
        assert!(conn_err.retryable());

        let io_sqlx = DbError::Sqlx(sqlx::Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "postgres://user:secret@127.0.0.1/db reset",
        )))
        .to_core_error();
        assert_eq!(io_sqlx.http_status(), 503);
        assert!(io_sqlx.retryable());
        assert!(!io_sqlx.message().contains("secret"));
    }
}
