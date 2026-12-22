//! PostgreSQL 17 connection pool factory with strict localhost/test safety guard.

use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use url::Url;

use crate::error::DbError;

/// Factory for creating production and test PostgreSQL 17 connection pools.
pub struct PgPoolFactory;

impl PgPoolFactory {
    /// Connect to a PostgreSQL 17 database with health checks enabled (`test_before_acquire`).
    pub async fn connect(database_url: &str, max_connections: u32) -> Result<PgPool, DbError> {
        let pool = PgPoolOptions::new()
            .max_connections(max_connections.max(1))
            .acquire_timeout(Duration::from_secs(10))
            .test_before_acquire(true)
            .connect(database_url)
            .await?;
        Ok(pool)
    }

    /// Connect to an ephemeral local test PostgreSQL 17 database.
    /// Refuses any non-localhost host or database name that does not include `test`.
    pub async fn connect_test(database_url: &str) -> Result<PgPool, DbError> {
        validate_test_database_url(database_url)?;
        Self::connect(database_url, 16).await
    }
}

/// Strictly validate that a test connection string points ONLY to a local temporary test instance.
pub fn validate_test_database_url(database_url: &str) -> Result<(), DbError> {
    let parsed = Url::parse(database_url)
        .map_err(|e| DbError::UnsafeTestDatabase(format!("invalid database URL: {e}")))?;

    match parsed.scheme() {
        "postgres" | "postgresql" => {}
        other => {
            return Err(DbError::UnsafeTestDatabase(format!(
                "unsupported scheme '{other}'; expected postgres/postgresql"
            )));
        }
    }

    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let is_local = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if !is_local {
        return Err(DbError::UnsafeTestDatabase(format!(
            "host '{host}' is not localhost/127.0.0.1; refusing to touch remote database"
        )));
    }

    let db_name = parsed.path().trim_start_matches('/');
    if db_name.is_empty() || !db_name.to_ascii_lowercase().contains("test") {
        return Err(DbError::UnsafeTestDatabase(format!(
            "database name '{db_name}' does not contain 'test'; refusing to touch non-test database"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_db_guard_allows_local_test_and_blocks_dev_or_remote() {
        assert!(
            validate_test_database_url("postgres://botseat_test:pw@127.0.0.1:55432/botseat_test")
                .is_ok()
        );
        assert!(validate_test_database_url("postgresql://u:p@localhost:5432/test_spec002").is_ok());

        // Remote host must be blocked even if name has "test"
        assert!(
            validate_test_database_url("postgres://u:p@db.internal.corp:5432/botseat_test")
                .is_err()
        );
        // Dev/prod local database without "test" in name must be blocked
        assert!(validate_test_database_url("postgres://u:p@127.0.0.1:5432/botseat_dev").is_err());
        assert!(validate_test_database_url("postgres://u:p@localhost:5432/botseat").is_err());
    }
}
