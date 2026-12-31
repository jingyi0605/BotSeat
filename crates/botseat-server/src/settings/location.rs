//! Location sharing settings (`GET`/`PUT`/`DELETE /api/v0/location` and
//! `PUT /api/v0/location/sharing`) backed by `system_settings` (`namespace = 'user_location'`),
//! gated by `BOTSEAT_LOCATION_ENABLED=1` and guarded by `sharingRevision` UUID optimistic locking.

use axum::Json;
use axum::extract::{Extension, State};
use botseat_core::enterprise::PrivacyPolicyOp;
use botseat_core::ids::new_uuid_v7;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationFix {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub accuracy_meters: Option<f64>,
    pub captured_at: String,
    pub device: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutLocationRequest {
    pub fix: LocationFix,
    pub sharing_revision: Uuid,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutLocationSharingRequest {
    pub enabled: bool,
    pub expected_revision: Uuid,
}

fn require_location_enabled(state: &AppState) -> ApiResult<()> {
    if !state.config.location_enabled {
        return Err(ApiError::not_found(
            "location_disabled",
            "Location sharing is disabled on this server",
        ));
    }
    Ok(())
}

async fn load_or_init_user_location(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: &str,
) -> ApiResult<(serde_json::Map<String, Value>, Value)> {
    let existing: Option<Value> = sqlx::query_scalar(
        "SELECT value FROM system_settings WHERE namespace = 'user_location' FOR UPDATE",
    )
    .fetch_optional(&mut **tx)
    .await?;

    let mut root = existing
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let entry = if let Some(existing_entry) = root.get(user_id) {
        existing_entry.clone()
    } else {
        let initial = json!({
            "sharing": {
                "enabled": false,
                "revision": new_uuid_v7().to_string(),
            },
            "location": null,
        });
        root.insert(user_id.to_owned(), initial.clone());
        save_location_root(tx, &root).await?;
        initial
    };

    Ok((root, entry))
}

async fn save_location_root(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    root: &serde_json::Map<String, Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, version, updated_at)
        VALUES ('user_location', $1, 1, now())
        ON CONFLICT (namespace) DO UPDATE SET
            value = EXCLUDED.value,
            version = system_settings.version + 1,
            updated_at = now()
        "#,
    )
    .bind(Value::Object(root.clone()))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// `GET /api/v0/location`
pub async fn get_location(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    require_location_enabled(&state)?;
    let mut tx = state.pool.begin().await?;
    let (_root, entry) = load_or_init_user_location(&mut tx, &auth.user_id).await?;
    tx.commit().await?;
    Ok(Json(entry))
}

/// `PUT /api/v0/location` — enforces `sharing.enabled == true` and exact `sharingRevision` UUID match.
pub async fn put_location(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PutLocationRequest>,
) -> ApiResult<Json<Value>> {
    require_location_enabled(&state)?;
    state.enterprise_policy.check_privacy(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        PrivacyPolicyOp::LocationSubmission,
    )?;

    if !matches!(req.fix.device.as_str(), "phone" | "computer") {
        return Err(ApiError::bad_request(
            "invalid_request",
            "fix.device must be 'phone' or 'computer'",
        ));
    }
    if !(-90.0..=90.0).contains(&req.fix.latitude) || !(-180.0..=180.0).contains(&req.fix.longitude)
    {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Latitude/longitude out of bounds",
        ));
    }

    let mut tx = state.pool.begin().await?;
    let (mut root, entry) = load_or_init_user_location(&mut tx, &auth.user_id).await?;

    let enabled = entry["sharing"]["enabled"].as_bool().unwrap_or(false);
    let current_rev = entry["sharing"]["revision"].as_str().unwrap_or_default();

    if !enabled || current_rev != req.sharing_revision.to_string() {
        return Err(ApiError::conflict(
            "location_sharing_changed",
            "Location sharing is disabled or sharingRevision no longer matches",
        ));
    }

    let updated = json!({
        "sharing": entry["sharing"],
        "location": req.fix,
    });
    root.insert(auth.user_id.clone(), updated.clone());
    save_location_root(&mut tx, &root).await?;
    tx.commit().await?;

    Ok(Json(updated))
}

/// `DELETE /api/v0/location` — clears stored coordinates while preserving sharing state.
pub async fn delete_location(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    require_location_enabled(&state)?;
    let mut tx = state.pool.begin().await?;
    let (mut root, entry) = load_or_init_user_location(&mut tx, &auth.user_id).await?;
    let updated = json!({
        "sharing": entry["sharing"],
        "location": null,
    });
    root.insert(auth.user_id.clone(), updated.clone());
    save_location_root(&mut tx, &root).await?;
    tx.commit().await?;
    Ok(Json(updated))
}

/// `PUT /api/v0/location/sharing` — toggles sharing with optimistic lock `expectedRevision`,
/// rotates `revision`, and clears any previously stored coordinates.
pub async fn put_location_sharing(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PutLocationSharingRequest>,
) -> ApiResult<Json<Value>> {
    require_location_enabled(&state)?;
    if req.enabled {
        state.enterprise_policy.check_privacy(
            state.config.is_enterprise(),
            auth.client_type.as_deref(),
            PrivacyPolicyOp::LocationSubmission,
        )?;
    }
    let mut tx = state.pool.begin().await?;
    let (mut root, entry) = load_or_init_user_location(&mut tx, &auth.user_id).await?;
    let current_rev = entry["sharing"]["revision"].as_str().unwrap_or_default();

    if current_rev != req.expected_revision.to_string() {
        return Err(ApiError::conflict(
            "location_sharing_changed",
            "expectedRevision does not match current location sharing revision",
        ));
    }

    let new_rev = new_uuid_v7().to_string();
    let updated = json!({
        "sharing": {
            "enabled": req.enabled,
            "revision": new_rev,
        },
        "location": null,
    });
    root.insert(auth.user_id.clone(), updated.clone());
    save_location_root(&mut tx, &root).await?;
    tx.commit().await?;

    Ok(Json(updated))
}
