//! Request idempotency (`idempotency_keys` composite PK `(scope, key)`) and
//! high-side-effect external action replay guard (`run_side_effects`).

use botseat_core::enums::{IdempotencyStatus, SideEffectState};
use botseat_core::models::RunSideEffect;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::error::DbError;

/// Outcome of attempting to acquire an idempotency slot for `(scope, key)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyAcquire {
    /// Fresh (or expired/failed reclaimed) slot acquired in `processing` state.
    /// Carries the server-assigned `lease_stamp` (`created_at`) to fence late writers.
    Acquired { lease_stamp: DateTime<Utc> },
    /// Identical request already completed; caller should return cached response directly.
    Completed {
        response_status: Option<i32>,
        response_body: Option<Value>,
    },
    /// Identical request is currently being processed concurrently (`409 request_in_progress`).
    InProgress,
    /// Same `(scope, key)` was reused with a different `request_hash` (`409 idempotency_conflict`).
    HashConflict,
}

#[derive(Debug, Clone)]
pub struct IdempotencyRepo {
    pool: PgPool,
}

impl IdempotencyRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Atomically acquire or inspect `(scope, key)` idempotency state using PostgreSQL server time.
    /// - If no row exists OR the existing row has expired (`expires_at < now()`), atomically
    ///   acquires/reclaims the slot as `processing` with a refreshed `expires_at` and unique `clock_timestamp()` stamp.
    /// - If an unexpired row exists with a mismatched `request_hash`, returns `HashConflict`.
    /// - If an unexpired row has `status = 'failed'` and matching hash, atomically reclaims it for retry.
    pub async fn begin(
        &self,
        scope: &str,
        key: &str,
        request_hash: &str,
        ttl_secs: i64,
    ) -> Result<IdempotencyAcquire, DbError> {
        let ttl = ttl_secs.max(1) as f64;

        let acquired_stamp: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"
            INSERT INTO idempotency_keys (
                scope, key, status, request_hash, response_status, response_body, expires_at, created_at
            )
            VALUES ($1, $2, 'processing', $3, NULL, NULL, now() + make_interval(secs => $4), clock_timestamp())
            ON CONFLICT (scope, key) DO UPDATE SET
                status = 'processing',
                request_hash = EXCLUDED.request_hash,
                response_status = NULL,
                response_body = NULL,
                expires_at = EXCLUDED.expires_at,
                created_at = clock_timestamp()
            WHERE idempotency_keys.expires_at < now()
            RETURNING created_at
            "#,
        )
        .bind(scope)
        .bind(key)
        .bind(request_hash)
        .bind(ttl)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(lease_stamp) = acquired_stamp {
            return Ok(IdempotencyAcquire::Acquired { lease_stamp });
        }

        let existing = sqlx::query(
            r#"
            SELECT status, request_hash, response_status, response_body
            FROM idempotency_keys
            WHERE scope = $1 AND key = $2
            "#,
        )
        .bind(scope)
        .bind(key)
        .fetch_one(&self.pool)
        .await?;

        let status: IdempotencyStatus = existing.try_get::<String, _>("status")?.parse()?;
        let stored_hash: Option<String> = existing.try_get("request_hash")?;

        if stored_hash.as_deref() != Some(request_hash) {
            return Ok(IdempotencyAcquire::HashConflict);
        }

        match status {
            IdempotencyStatus::Completed => Ok(IdempotencyAcquire::Completed {
                response_status: existing.try_get("response_status")?,
                response_body: existing.try_get("response_body")?,
            }),
            IdempotencyStatus::Processing => Ok(IdempotencyAcquire::InProgress),
            IdempotencyStatus::Failed => {
                let reclaimed_stamp: Option<DateTime<Utc>> = sqlx::query_scalar(
                    r#"
                    UPDATE idempotency_keys
                    SET status = 'processing',
                        response_status = NULL,
                        response_body = NULL,
                        expires_at = now() + make_interval(secs => $3),
                        created_at = clock_timestamp()
                    WHERE scope = $1
                      AND key = $2
                      AND status = 'failed'
                    RETURNING created_at
                    "#,
                )
                .bind(scope)
                .bind(key)
                .bind(ttl)
                .fetch_optional(&self.pool)
                .await?;
                if let Some(lease_stamp) = reclaimed_stamp {
                    Ok(IdempotencyAcquire::Acquired { lease_stamp })
                } else {
                    Ok(IdempotencyAcquire::InProgress)
                }
            }
        }
    }

    /// Complete an in-flight idempotency slot fenced by `lease_stamp` (prevents a late worker
    /// from overwriting a reclaimed slot after expiry). Returns `false` if fenced out.
    pub async fn complete(
        &self,
        scope: &str,
        key: &str,
        lease_stamp: DateTime<Utc>,
        response_status: i32,
        response_body: &Value,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE idempotency_keys
            SET status = 'completed',
                response_status = $4,
                response_body = $5
            WHERE scope = $1
              AND key = $2
              AND status = 'processing'
              AND created_at = $3
            "#,
        )
        .bind(scope)
        .bind(key)
        .bind(lease_stamp)
        .bind(response_status)
        .bind(response_body)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Mark an in-flight idempotency slot failed fenced by `lease_stamp`. Returns `false` if fenced out.
    pub async fn fail(
        &self,
        scope: &str,
        key: &str,
        lease_stamp: DateTime<Utc>,
        response_status: i32,
        response_body: &Value,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE idempotency_keys
            SET status = 'failed',
                response_status = $4,
                response_body = $5
            WHERE scope = $1
              AND key = $2
              AND status = 'processing'
              AND created_at = $3
            "#,
        )
        .bind(scope)
        .bind(key)
        .bind(lease_stamp)
        .bind(response_status)
        .bind(response_body)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }
}

/// Outcome of pre-registering a high-side-effect external action in `run_side_effects`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideEffectCheck {
    /// First time seeing `action_id`; recorded and caller may execute external call.
    Recorded(RunSideEffect),
    /// Duplicate `action_id` detected; caller MUST NOT replay the external side effect.
    DuplicateBlocked(RunSideEffect),
}

#[derive(Debug, Clone)]
pub struct SideEffectGuardRepo {
    pool: PgPool,
}

impl SideEffectGuardRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Pre-register an external side effect by unique `action_id` before executing it.
    pub async fn register_or_block(
        &self,
        effect: &RunSideEffect,
    ) -> Result<SideEffectCheck, DbError> {
        let inserted = sqlx::query(
            r#"
            INSERT INTO run_side_effects (
                id, action_id, run_id, bot_id, computer_id, action_type, classification,
                target_summary, external_ref, state, verification_decision, verified_by_user_id,
                created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
            ON CONFLICT (action_id) DO NOTHING
            RETURNING id, action_id, run_id, bot_id, computer_id, action_type, classification,
                      target_summary, external_ref, state, verification_decision, verified_by_user_id,
                      created_at, updated_at
            "#,
        )
        .bind(effect.id)
        .bind(&effect.action_id)
        .bind(effect.run_id)
        .bind(effect.bot_id)
        .bind(effect.computer_id)
        .bind(&effect.action_type)
        .bind(&effect.classification)
        .bind(&effect.target_summary)
        .bind(&effect.external_ref)
        .bind(effect.state.as_str())
        .bind(&effect.verification_decision)
        .bind(&effect.verified_by_user_id)
        .bind(effect.created_at)
        .bind(effect.updated_at)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = inserted {
            return Ok(SideEffectCheck::Recorded(row_to_side_effect(&row)?));
        }

        let existing = sqlx::query(
            r#"
            SELECT id, action_id, run_id, bot_id, computer_id, action_type, classification,
                   target_summary, external_ref, state, verification_decision, verified_by_user_id,
                   created_at, updated_at
            FROM run_side_effects
            WHERE action_id = $1
            "#,
        )
        .bind(&effect.action_id)
        .fetch_one(&self.pool)
        .await?;

        Ok(SideEffectCheck::DuplicateBlocked(row_to_side_effect(
            &existing,
        )?))
    }

    pub async fn confirm(
        &self,
        action_id: &str,
        external_ref: Option<&str>,
        decision: &str,
        verified_by_user_id: &str,
    ) -> Result<RunSideEffect, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE run_side_effects
            SET state = 'confirmed',
                external_ref = COALESCE($2, external_ref),
                verification_decision = $3,
                verified_by_user_id = $4,
                updated_at = now()
            WHERE action_id = $1
            RETURNING id, action_id, run_id, bot_id, computer_id, action_type, classification,
                      target_summary, external_ref, state, verification_decision, verified_by_user_id,
                      created_at, updated_at
            "#,
        )
        .bind(action_id)
        .bind(external_ref)
        .bind(decision)
        .bind(verified_by_user_id)
        .fetch_one(&self.pool)
        .await?;

        row_to_side_effect(&row)
    }
}

fn row_to_side_effect(row: &sqlx::postgres::PgRow) -> Result<RunSideEffect, DbError> {
    let state: SideEffectState = row.try_get::<String, _>("state")?.parse()?;
    Ok(RunSideEffect {
        id: row.try_get("id")?,
        action_id: row.try_get("action_id")?,
        run_id: row.try_get("run_id")?,
        bot_id: row.try_get("bot_id")?,
        computer_id: row.try_get("computer_id")?,
        action_type: row.try_get("action_type")?,
        classification: row.try_get("classification")?,
        target_summary: row.try_get("target_summary")?,
        external_ref: row.try_get("external_ref")?,
        state,
        verification_decision: row.try_get("verification_decision")?,
        verified_by_user_id: row.try_get("verified_by_user_id")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
