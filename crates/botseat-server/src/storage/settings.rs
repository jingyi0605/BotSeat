//! `GET /api/storage/settings` and `PUT /api/storage/settings` — space-saving and automatic
//! cleanup policy endpoints (`Spec 022.1`).

use axum::extract::State;
use axum::{Extension, Json};
use botseat_core::storage_policy::StoragePolicySettings;
use botseat_db::{IdentityRepo, LibraryRepo};
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoragePolicyResponse {
    pub settings: StoragePolicySettings,
    pub editable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// `GET /api/storage/settings`
pub async fn get_storage_settings(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
) -> ApiResult<Json<StoragePolicyResponse>> {
    let (settings, updated_at) = IdentityRepo::new(state.pool.clone())
        .load_storage_policy()
        .await?;
    Ok(Json(StoragePolicyResponse {
        settings,
        editable: !state.config.is_enterprise(),
        updated_at,
    }))
}

/// `PUT /api/storage/settings`
pub async fn update_storage_settings(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
    Json(req): Json<StoragePolicySettings>,
) -> ApiResult<Json<StoragePolicyResponse>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_storage_readonly",
            "Server storage auto-cleanup settings are read-only in enterprise spaces",
        ));
    }

    let (saved, updated_at) = IdentityRepo::new(state.pool.clone())
        .save_storage_policy(&req)
        .await?;

    // Immediately reconcile purge deadlines for existing trashed and archived library entries.
    let _ = LibraryRepo::new(state.pool.clone())
        .sync_retention_deadlines(
            saved.trash_retention_days,
            saved.archived_bot_files_retention_days,
        )
        .await?;

    Ok(Json(StoragePolicyResponse {
        settings: saved,
        editable: true,
        updated_at: Some(updated_at),
    }))
}
