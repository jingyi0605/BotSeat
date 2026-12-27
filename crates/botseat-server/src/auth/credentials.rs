//! Local owner credential management (`botseat-daemon owner-credentials`, reading JSON strictly
//! from stdin). Atomically updates `users` (`password_algo = 'argon2id'`) and clears ALL `sessions`.

use botseat_core::ids::new_id_string;
use botseat_db::hash_password_argon2id;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

use crate::error::{ApiError, ApiResult};

/// JSON input read from stdin by `botseat-daemon owner-credentials`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerCredentialsInput {
    pub operation: OwnerCredentialsOperation,
    pub username: Option<String>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerCredentialsOperation {
    Setup,
    Update,
    Reset,
}

/// JSON output printed to stdout by `botseat-daemon owner-credentials`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerCredentialsOutput {
    pub username: String,
}

async fn insert_owner(
    conn: &mut sqlx::PgConnection,
    username: &str,
    hash: &str,
) -> ApiResult<String> {
    let id = new_id_string();
    sqlx::query(
        r#"
        INSERT INTO users (
            id, username, display_name, account_source,
            password_hash, password_algo, is_shadow, created_at, updated_at
        )
        VALUES ($1, $2, $2, 'local', $3, 'argon2id', false, now(), now())
        "#,
    )
    .bind(&id)
    .bind(username)
    .bind(hash)
    .execute(conn)
    .await?;
    Ok(id)
}

// A row lock cannot serialize two first-time requests when no user exists yet.
pub(super) async fn lock_owner_setup(conn: &mut sqlx::PgConnection) -> ApiResult<()> {
    sqlx::query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn create_first_owner(
    pool: &PgPool,
    username: &str,
    password: &str,
) -> ApiResult<String> {
    validate_username(username)?;
    validate_password(password)?;
    let mut tx = pool.begin().await?;
    lock_owner_setup(&mut tx).await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(ApiError::conflict(
            "owner_already_exists",
            "This server is already initialized",
        ));
    }
    let hash = hash_password_argon2id(password)
        .map_err(|e| ApiError::bad_request("password_error", e.to_string()))?;
    let id = insert_owner(&mut tx, username, &hash).await?;
    tx.commit().await?;
    Ok(id)
}

/// Execute `setup`, `update`, or `reset` on the local owner account in a single transaction,
/// clearing ALL rows in `sessions` so every connected client is immediately signed out.
pub async fn execute_owner_credentials(
    pool: &PgPool,
    input: &OwnerCredentialsInput,
) -> ApiResult<OwnerCredentialsOutput> {
    if let Some(username) = input.username.as_deref() {
        validate_username(username)?;
    }
    if let Some(password) = input.password.as_deref() {
        validate_password(password)?;
    }

    let mut tx = pool.begin().await?;

    if input.operation == OwnerCredentialsOperation::Setup {
        lock_owner_setup(&mut tx).await?;
    }
    let existing = sqlx::query(
        r#"
        SELECT id, username
        FROM users
        WHERE is_shadow = false AND account_source = 'local'
        ORDER BY created_at ASC
        LIMIT 1
        FOR UPDATE
        "#,
    )
    .fetch_optional(&mut *tx)
    .await?;

    let final_username = match input.operation {
        OwnerCredentialsOperation::Setup => {
            let username =
                input.username.as_deref().map(str::trim).ok_or_else(|| {
                    ApiError::bad_request("invalid_request", "username is required")
                })?;
            let password = input
                .password
                .as_deref()
                .ok_or_else(|| ApiError::bad_request("invalid_request", "password is required"))?;
            validate_username(username)?;
            validate_password(password)?;
            let hash = hash_password_argon2id(password)
                .map_err(|e| ApiError::bad_request("password_error", e.to_string()))?;

            if let Some(row) = existing {
                let id: String = row.try_get("id")?;
                sqlx::query(
                    r#"
                    UPDATE users
                    SET username = $2,
                        password_hash = $3,
                        password_algo = 'argon2id',
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(&id)
                .bind(username)
                .bind(&hash)
                .execute(&mut *tx)
                .await?;
            } else {
                insert_owner(&mut tx, username, &hash).await?;
            }
            username.to_owned()
        }
        OwnerCredentialsOperation::Update | OwnerCredentialsOperation::Reset => {
            let row = existing.ok_or_else(|| {
                ApiError::not_found("owner_not_found", "Local owner account is not initialized")
            })?;
            let id: String = row.try_get("id")?;
            let current_username: Option<String> = row.try_get("username")?;

            let target_username = input
                .username
                .as_deref()
                .map(str::trim)
                .map(str::to_owned)
                .or(current_username)
                .ok_or_else(|| ApiError::bad_request("invalid_request", "username is required"))?;
            validate_username(&target_username)?;

            if let Some(password) = input.password.as_deref() {
                validate_password(password)?;
                let hash = hash_password_argon2id(password)
                    .map_err(|e| ApiError::bad_request("password_error", e.to_string()))?;
                sqlx::query(
                    r#"
                    UPDATE users
                    SET username = $2,
                        password_hash = $3,
                        password_algo = 'argon2id',
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(&id)
                .bind(&target_username)
                .bind(&hash)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query("UPDATE users SET username = $2, updated_at = now() WHERE id = $1")
                    .bind(&id)
                    .bind(&target_username)
                    .execute(&mut *tx)
                    .await?;
            }

            target_username
        }
    };

    // Spec 004 §2.3.2 & P1-8: revoke ALL sessions, disable push devices, expire active presences,
    // and unlink host machine sessions atomically in the exact same transaction.
    sqlx::query(
        "UPDATE push_devices SET active = false, auth_session_id = NULL, updated_at = now()",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE notification_presences SET active = false, expires_at = to_timestamp(0), updated_at = now()",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE host_machines SET credential_hash = 'revoked:' || id::text, auth_session_id = NULL, updated_at = now() WHERE auth_session_id IS NOT NULL",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM sessions")
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(OwnerCredentialsOutput {
        username: final_username,
    })
}

fn validate_username(raw: &str) -> ApiResult<()> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if !(3..=30).contains(&len) {
        return Err(ApiError::bad_request(
            "invalid_username",
            "Username must be between 3 and 30 characters",
        ));
    }
    Ok(())
}

fn validate_password(raw: &str) -> ApiResult<()> {
    let len = raw.chars().count();
    if !(8..=128).contains(&len) {
        return Err(ApiError::bad_request(
            "invalid_password",
            "Password must be between 8 and 128 characters",
        ));
    }
    Ok(())
}
