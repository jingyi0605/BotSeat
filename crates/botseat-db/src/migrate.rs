//! Built-in PostgreSQL 17 migration runner with Fail-Closed legacy Prisma guard.

use std::time::Instant;

use sqlx::PgPool;

use crate::error::DbError;

/// Canonical count of independent physical PG17 tables (83 Spec 002 + 1 Spec 017 `plugin_storage_bot_grants` + 1 Spec 010.4.1 `routine_credential_grants` + 2 Spec 023 `bot_tasks` / `subagent_messages`).
pub const EXPECTED_PHYSICAL_TABLE_COUNT: i64 = 87;

/// Marker tables indicating an unmigrated legacy Prisma database (real PG physical names).
/// Detects legacy installations even if `_prisma_migrations` has been dropped.
const LEGACY_PRISMA_MARKERS: &[&str] = &[
    "_prisma_migrations",
    "botseat_bot",
    "botseat_user",
    "botseat_channel_message",
    "botseat_outcome",
];

/// Summary returned after executing built-in migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub table_count: i64,
    pub elapsed_ms: u128,
}

/// Fail-Closed check rejecting legacy Prisma databases before applying sqlx migrations,
/// followed by idempotent execution of all embedded PostgreSQL 17 SQL migrations.
pub async fn run_migrations(pool: &PgPool) -> Result<MigrationReport, DbError> {
    let start = Instant::now();

    let markers: Vec<String> = LEGACY_PRISMA_MARKERS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let detected: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename = ANY($1) ORDER BY tablename",
    )
    .bind(&markers)
    .fetch_all(pool)
    .await?;

    if !detected.is_empty() {
        return Err(DbError::LegacyPrismaSchemaDetected { tables: detected });
    }

    sqlx::migrate!("./migrations").run(pool).await?;

    let table_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM pg_tables WHERE schemaname = 'public' AND tablename NOT LIKE '_sqlx_%'",
    )
    .fetch_one(pool)
    .await?;

    Ok(MigrationReport {
        table_count,
        elapsed_ms: start.elapsed().as_millis(),
    })
}
