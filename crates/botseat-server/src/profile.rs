//! Signed-in user profile: display name and avatar (`GET/PATCH /api/profile`,
//! `GET/PUT/DELETE /api/profile/avatar`). Personal spaces only; enterprise identities are owned by
//! the Hub and are read-only here.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::bot::{MAX_AVATAR_BYTES, sniff_avatar_image};
use botseat_core::enums::SpaceType;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Maximum display-name length in Unicode scalar values.
pub const DISPLAY_NAME_MAX_CHARS: usize = 40;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchProfileRequest {
    pub display_name: Option<String>,
    /// Preferred form of address for bots; empty string clears it.
    pub address_name: Option<String>,
}

fn require_editable(auth: &AuthContext) -> ApiResult<()> {
    if auth.space_type == SpaceType::Enterprise {
        return Err(ApiError::forbidden(
            "profile_managed_by_hub",
            "Enterprise profile is managed by the Hub",
        ));
    }
    Ok(())
}

fn require_account(rows_affected: u64) -> ApiResult<()> {
    if rows_affected == 0 {
        return Err(ApiError::conflict(
            "profile_requires_account",
            "Sign in with an account to edit the profile",
        ));
    }
    Ok(())
}

async fn profile_view(state: &AppState, auth: &AuthContext) -> ApiResult<Value> {
    let row = sqlx::query(
        "SELECT username, display_name, address_name, avatar_sha256, updated_at FROM users WHERE id = $1",
    )
    .bind(&auth.user_id)
    .fetch_optional(&state.pool)
    .await?;
    // Auth-disabled personal servers may have no `users` row yet: report read-only defaults.
    let Some(row) = row else {
        return Ok(json!({
            "id": auth.user_id,
            "username": auth.username,
            "displayName": auth.username,
            "addressName": null,
            "hasAvatar": false,
            "avatarUrl": null,
            "editable": false,
        }));
    };
    let username: Option<String> = row.try_get("username")?;
    let display_name: Option<String> = row.try_get("display_name")?;
    let address_name: Option<String> = row.try_get("address_name")?;
    let avatar_sha: Option<String> = row.try_get("avatar_sha256")?;
    let updated_at: chrono::DateTime<chrono::Utc> = row.try_get("updated_at")?;
    let avatar_url = avatar_sha.as_ref().map(|sha| {
        format!(
            "/api/v0/profile/avatar?v={}",
            sha.chars().take(12).collect::<String>()
        )
    });
    Ok(json!({
        "id": auth.user_id,
        "username": username,
        "displayName": display_name.filter(|n| !n.trim().is_empty()).or_else(|| username.clone()),
        "addressName": address_name.filter(|n| !n.trim().is_empty()),
        "hasAvatar": avatar_sha.is_some(),
        "avatarUrl": avatar_url,
        "editable": auth.space_type != SpaceType::Enterprise,
        "updatedAt": updated_at,
    }))
}

/// `GET /api/profile`
pub async fn get_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    Ok(Json(profile_view(&state, &auth).await?))
}

/// `PATCH /api/profile` — set the display name.
pub async fn patch_profile(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PatchProfileRequest>,
) -> ApiResult<Json<Value>> {
    require_editable(&auth)?;
    if req.display_name.is_none() && req.address_name.is_none() {
        return Err(ApiError::bad_request(
            "invalid_profile",
            "Provide displayName and/or addressName",
        ));
    }
    let valid = |name: &str| name.chars().count() <= DISPLAY_NAME_MAX_CHARS;
    let display = req.display_name.as_deref().map(str::trim);
    if display.is_some_and(|n| n.is_empty() || !valid(n)) {
        return Err(ApiError::bad_request(
            "invalid_display_name",
            format!("Display name must be 1-{DISPLAY_NAME_MAX_CHARS} characters"),
        ));
    }
    // `Some("")` clears the form of address so bots fall back to the display name.
    let address = req.address_name.as_deref().map(str::trim);
    if address.is_some_and(|n| !valid(n)) {
        return Err(ApiError::bad_request(
            "invalid_address_name",
            format!("Form of address must be at most {DISPLAY_NAME_MAX_CHARS} characters"),
        ));
    }
    let done = sqlx::query(
        r#"
        UPDATE users
        SET display_name = COALESCE($2, display_name),
            address_name = CASE WHEN $3::text IS NULL THEN address_name
                                WHEN $3 = '' THEN NULL ELSE $3 END,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(&auth.user_id)
    .bind(display)
    .bind(address)
    .execute(&state.pool)
    .await?;
    require_account(done.rows_affected())?;
    Ok(Json(profile_view(&state, &auth).await?))
}

/// `GET /api/profile/avatar`
pub async fn get_profile_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    let row = sqlx::query("SELECT avatar_sha256, avatar_mime_type FROM users WHERE id = $1")
        .bind(&auth.user_id)
        .fetch_optional(&state.pool)
        .await?;
    let sha: Option<String> = row.as_ref().and_then(|r| r.try_get("avatar_sha256").ok());
    let mime: Option<String> = row
        .as_ref()
        .and_then(|r| r.try_get("avatar_mime_type").ok());
    let sha = sha.ok_or_else(|| ApiError::not_found("avatar_not_found", "Avatar not found"))?;
    let bytes = tokio::fs::read(state.assets.blob_path(&sha))
        .await
        .map_err(|_| ApiError::not_found("avatar_not_found", "Avatar blob missing"))?;
    let mut resp = (StatusCode::OK, bytes).into_response();
    let headers = resp.headers_mut();
    if let Ok(ct) = HeaderValue::from_str(mime.as_deref().unwrap_or("image/png")) {
        headers.insert(header::CONTENT_TYPE, ct);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(resp)
}

/// `PUT /api/profile/avatar` — raw image bytes (1 B..5 MiB).
pub async fn put_profile_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    require_editable(&auth)?;
    if body.is_empty() || body.len() > MAX_AVATAR_BYTES {
        return Err(ApiError::bad_request(
            "invalid_avatar",
            "Avatar must be between 1 byte and 5 MiB",
        ));
    }
    let (mime_type, ext) = sniff_avatar_image(&body)
        .map(|f| (f.mime_type(), f.extension()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_avatar",
                "Avatar must be a supported image (PNG, JPEG, WebP)",
            )
        })?;
    let filename = format!("user-avatar.{ext}");
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(body)]);
    let stored = state
        .assets
        .store_stream(&state.pool, stream, mime_type, Some(&filename))
        .await?;
    let done = sqlx::query(
        "UPDATE users SET avatar_sha256 = $2, avatar_mime_type = $3, updated_at = now() WHERE id = $1",
    )
    .bind(&auth.user_id)
    .bind(&stored.sha256)
    .bind(mime_type)
    .execute(&state.pool)
    .await?;
    require_account(done.rows_affected())?;
    Ok(Json(profile_view(&state, &auth).await?))
}

/// `DELETE /api/profile/avatar`
pub async fn delete_profile_avatar(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    require_editable(&auth)?;
    let done = sqlx::query(
        "UPDATE users SET avatar_sha256 = NULL, avatar_mime_type = NULL, updated_at = now() WHERE id = $1",
    )
    .bind(&auth.user_id)
    .execute(&state.pool)
    .await?;
    require_account(done.rows_affected())?;
    Ok(Json(profile_view(&state, &auth).await?))
}
