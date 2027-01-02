//! Controlled Outcome file output download (`GET/HEAD /outcomes/:id/outputs/:oid/file`)
//! and on-demand first-class asset materialization (`POST .../materialize`) (`FP-045` Req 8.3).

use std::path::{Component, Path as FsPath, PathBuf};

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{LibraryEntryKind, LibraryOrigin, OutcomeOutputKind};
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::{LibraryOutcomeLink, OutcomeLinkRelation, derive_library_system_tags};
use botseat_core::models::{LibraryEntry, OutcomeOutput};
use botseat_core::outcome::OutcomeErrors;
use botseat_db::{LibraryRepo, OutcomeRepo, Spec005BotRepo};
use bytes::Bytes;
use chrono::{Duration, Utc};
use futures_util::stream;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::owner::require_outcome_owner;
use crate::state::AppState;

/// Resolve an output file path strictly inside `asset_root/outputs`, rejecting any `..`,
/// absolute paths, or symlink escapes outside the authorized root.
pub fn resolve_safe_output_path(asset_root: &FsPath, content_ref: &str) -> ApiResult<PathBuf> {
    let rel_path = FsPath::new(content_ref);
    if content_ref.trim().is_empty() || rel_path.is_absolute() {
        return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
            "Absolute or empty output file paths are forbidden",
        )));
    }
    for comp in rel_path.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
                "Path traversal in output content_ref is forbidden",
            )));
        }
    }
    let outputs_root = asset_root.join("outputs");
    let canon_root = std::fs::canonicalize(&outputs_root)
        .map_err(|_| ApiError::from(OutcomeErrors::output_not_found()))?;
    let candidate = canon_root.join(rel_path);
    let canon_target = std::fs::canonicalize(&candidate)
        .map_err(|_| ApiError::from(OutcomeErrors::output_not_found()))?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
            "Resolved output file escapes authorized workspace directory",
        )));
    }
    Ok(canon_target)
}

/// Materialize an `outcome_outputs(kind = file)` into SHA-256 `assets` and upsert into `library_entries`.
pub async fn materialize_output_into_asset(
    state: &AppState,
    owner_id: &str,
    output: &OutcomeOutput,
) -> ApiResult<String> {
    if output.kind != OutcomeOutputKind::File {
        return Err(ApiError::from(OutcomeErrors::output_not_a_file(
            "Only file outputs can be materialized into assets",
        )));
    }

    let file_name = output
        .file_meta
        .as_ref()
        .and_then(|m| m.get("fileName").and_then(Value::as_str))
        .or(output.title.as_deref())
        .unwrap_or("output.bin")
        .to_owned();
    let mime_type = output
        .file_meta
        .as_ref()
        .and_then(|m| m.get("mimeType").and_then(Value::as_str))
        .unwrap_or("application/octet-stream")
        .to_owned();

    let sha256 = if let Some(ref existing_sha) = output.asset_sha256 {
        existing_sha.clone()
    } else {
        let bytes: Vec<u8> = if let Some(ref cref) = output.content_ref {
            let safe_path = resolve_safe_output_path(&state.config.asset_root, cref)?;
            tokio::fs::read(&safe_path)
                .await
                .map_err(|_| ApiError::from(OutcomeErrors::output_not_found()))?
        } else if let Some(ref text) = output.content {
            text.as_bytes().to_vec()
        } else {
            return Err(ApiError::from(OutcomeErrors::output_not_found()));
        };

        let chunk_stream = stream::iter(std::iter::once(Ok::<Bytes, std::io::Error>(Bytes::from(
            bytes,
        ))));
        let meta = state
            .assets
            .store_stream(&state.pool, chunk_stream, &mime_type, Some(&file_name))
            .await?;

        let repo = OutcomeRepo::new(state.pool.clone());
        let _ = repo
            .set_output_asset_sha256(output.id, &meta.sha256)
            .await?;
        meta.sha256
    };

    // Ensure Library entry exists & is linked with `{outcomeId, relation: "deliverable"}`
    let now = Utc::now();
    let sys_tags =
        derive_library_system_tags(Some(&mime_type), Some(&file_name), "outcome_output", true);
    let links = serde_json::to_value(vec![LibraryOutcomeLink {
        outcome_id: output.outcome_id,
        relation: OutcomeLinkRelation::Deliverable,
    }])
    .unwrap_or_else(|_| json!([]));

    let lead_bot_id = OutcomeRepo::new(state.pool.clone())
        .get_outcome(output.outcome_id)
        .await?
        .and_then(|o| o.lead_bot_id);
    let dedupe_key = format!("output:{}", output.id);
    let existing_entry = LibraryRepo::new(state.pool.clone())
        .get_entry_by_dedupe_key(&dedupe_key)
        .await?;
    let (trashed_at, trash_purge_at, archived_at, archive_purge_at) =
        if let Some(ref existing) = existing_entry {
            (
                existing.trashed_at,
                existing.trash_purge_at,
                existing.archived_at,
                existing.archive_purge_at,
            )
        } else if let Some(bid) = lead_bot_id {
            let bot_exists = Spec005BotRepo::new(state.pool.clone())
                .get_bot(bid)
                .await?
                .is_some();
            if bot_exists {
                (None, None, None, None)
            } else {
                let (policy, _) = botseat_db::IdentityRepo::new(state.pool.clone())
                    .load_storage_policy()
                    .await
                    .unwrap_or_default();
                let archive_purge_at = policy
                    .archived_bot_files_retention_days
                    .map(|days| now + Duration::days(i64::from(days)));
                (None, None, Some(now), archive_purge_at)
            }
        } else {
            (None, None, None, None)
        };

    let mut tx = state.pool.begin().await?;
    let _ = LibraryRepo::upsert_or_merge_in_tx(
        &mut tx,
        &LibraryEntry {
            id: new_uuid_v7(),
            owner_id: owner_id.to_owned(),
            bot_id: lead_bot_id,
            kind: LibraryEntryKind::File,
            source_kind: "outcome_output".to_owned(),
            origin: LibraryOrigin::Bot,
            dedupe_key: Some(dedupe_key),
            title: output.title.clone().unwrap_or_else(|| file_name.clone()),
            search_snippet: None,
            asset_sha256: Some(sha256.clone()),
            file_name: Some(file_name),
            mime_type: Some(mime_type),
            pinned: false,
            last_opened_at: None,
            system_tags: sys_tags,
            custom_tags: Vec::new(),
            outcome_links: links,
            trashed_at,
            trash_purge_at,
            archived_at,
            archive_purge_at,
            created_at: now,
            updated_at: now,
        },
    )
    .await?;
    tx.commit().await?;

    Ok(sha256)
}

/// `GET /api/v0/outcomes/:id/outputs/:oid/file`
pub async fn get_output_file_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((outcome_id, output_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    serve_output_file(&state, &auth, outcome_id, output_id, false).await
}

/// `HEAD /api/v0/outcomes/:id/outputs/:oid/file`
pub async fn head_output_file_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((outcome_id, output_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    serve_output_file(&state, &auth, outcome_id, output_id, true).await
}

async fn serve_output_file(
    state: &AppState,
    auth: &AuthContext,
    outcome_id: Uuid,
    output_id: Uuid,
    head_only: bool,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(state, auth, outcome_id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let output = repo
        .get_output(output_id)
        .await?
        .filter(|o| o.outcome_id == outcome_id)
        .ok_or_else(|| ApiError::from(OutcomeErrors::output_not_found()))?;
    if output.kind != OutcomeOutputKind::File {
        return Err(ApiError::from(OutcomeErrors::output_not_a_file(
            "Requested output is not a file",
        )));
    }

    let mime_type = output
        .file_meta
        .as_ref()
        .and_then(|m| m.get("mimeType").and_then(Value::as_str))
        .unwrap_or("application/octet-stream");

    let bytes = if let Some(ref sha) = output.asset_sha256 {
        let blob = state.assets.blob_path(sha);
        tokio::fs::read(&blob)
            .await
            .map_err(|_| ApiError::from(OutcomeErrors::output_not_found()))?
    } else if let Some(ref cref) = output.content_ref {
        let safe_path = resolve_safe_output_path(&state.config.asset_root, cref)?;
        tokio::fs::read(&safe_path)
            .await
            .map_err(|_| ApiError::from(OutcomeErrors::output_not_found()))?
    } else if let Some(ref text) = output.content {
        text.as_bytes().to_vec()
    } else {
        return Err(ApiError::from(OutcomeErrors::output_not_found()));
    };

    let len = bytes.len();
    let body = if head_only {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    if let Ok(ct) = HeaderValue::from_str(mime_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cl) = HeaderValue::from_str(&len.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, cl);
    }
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=60"),
    );
    Ok(resp)
}

/// `POST /api/v0/outcomes/:id/outputs/:oid/materialize`
pub async fn materialize_output_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((outcome_id, output_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    let outcome = require_outcome_owner(&state, &auth, outcome_id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let output = repo
        .get_output(output_id)
        .await?
        .filter(|o| o.outcome_id == outcome_id)
        .ok_or_else(|| ApiError::from(OutcomeErrors::output_not_found()))?;

    let sha256 = materialize_output_into_asset(&state, &outcome.owner_id, &output).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "assetRef": format!("asset:{sha256}"),
            "sha256": sha256,
            "outputId": output_id,
        })),
    )
        .into_response())
}
