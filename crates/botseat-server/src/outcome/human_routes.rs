//! HTTP REST routes for Human Action Cards, Receipts, and Read-Only Knowledge Provider (`FP-041`).

use std::collections::HashSet;
use std::path::{Component, Path as FsPath, PathBuf};

use async_trait::async_trait;
use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{
    EvidenceCredibility, HumanReceiptStatus, JobQueueName, LibraryEntryKind, LibraryOrigin,
    WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::{LibraryOutcomeLink, OutcomeLinkRelation, derive_library_system_tags};
use botseat_core::models::{
    EnqueueJob, LibraryEntry, Outcome, OutcomeEvidence, OutcomeHumanReceipt, OutcomeWorkItem,
};
use botseat_core::outcome::{OutcomeErrors, validate_human_work_item_transition};
use botseat_core::task_overview::{WorkItemDisplayState, is_overdue};
use botseat_db::{JobQueueRepo, LibraryRepo, OutcomeEventMeta, OutcomeRepo};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::owner::{
    outcome_write_idempotent, require_outcome_owner, satisfied_work_keys, work_display_state,
};
use crate::state::AppState;

// ============================================================================
// Pluggable Read-Only Knowledge Provider (`design.md` §3.1)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeSearchHit {
    pub reference: String,
    pub source_kind: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeReadDocument {
    pub reference: String,
    pub source_kind: String,
    pub title: String,
    pub content: String,
}

/// Replaceable strictly read-only knowledge provider trait (`FP-041` Req 4.5).
#[async_trait]
pub trait HumanKnowledgeProvider: Send + Sync {
    async fn search(
        &self,
        state: &AppState,
        owner_id: &str,
        text: &str,
        limit: usize,
    ) -> ApiResult<Vec<KnowledgeSearchHit>>;

    async fn read(
        &self,
        state: &AppState,
        owner_id: &str,
        reference: &str,
    ) -> ApiResult<KnowledgeReadDocument>;
}

/// Default read-only knowledge adapter aggregating owner's authorized `library_entries`,
/// `outcomes(kind = note)`, `assets`, and safe workspace files under `asset_root/knowledge`.
pub struct DefaultReadOnlyKnowledgeProvider;

#[async_trait]
impl HumanKnowledgeProvider for DefaultReadOnlyKnowledgeProvider {
    async fn search(
        &self,
        state: &AppState,
        owner_id: &str,
        text: &str,
        limit: usize,
    ) -> ApiResult<Vec<KnowledgeSearchHit>> {
        let pattern = format!("%{}%", text.trim().to_lowercase());
        let rows = sqlx::query(
            r#"
            SELECT id, kind, source_kind, title, COALESCE(search_snippet, '') AS snippet, asset_sha256
            FROM library_entries
            WHERE owner_id = $1
              AND trashed_at IS NULL
              AND archived_at IS NULL
              AND (
                  LOWER(title) LIKE $2
                  OR LOWER(COALESCE(search_snippet, '')) LIKE $2
                  OR LOWER(COALESCE(file_name, '')) LIKE $2
              )
            ORDER BY updated_at DESC
            LIMIT $3
            "#,
        )
        .bind(owner_id)
        .bind(&pattern)
        .bind(limit.clamp(1, 100) as i64)
        .fetch_all(&state.pool)
        .await?;

        let mut hits = Vec::with_capacity(rows.len());
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let sk: String = r.try_get("source_kind")?;
            let title: String = r.try_get("title")?;
            let snippet: String = r.try_get("snippet")?;
            let sha: Option<String> = r.try_get("asset_sha256")?;
            let reference = match sha {
                Some(s) => format!("asset:{s}"),
                None => format!("library:{id}"),
            };
            hits.push(KnowledgeSearchHit {
                reference,
                source_kind: sk,
                title,
                snippet,
            });
        }
        Ok(hits)
    }

    async fn read(
        &self,
        state: &AppState,
        owner_id: &str,
        reference: &str,
    ) -> ApiResult<KnowledgeReadDocument> {
        let trimmed = reference.trim();
        if trimmed.is_empty() {
            return Err(ApiError::from(OutcomeErrors::invalid_request(
                "Knowledge reference must not be empty",
            )));
        }

        if let Some(id_str) = trimmed.strip_prefix("library:") {
            let eid = Uuid::parse_str(id_str)
                .map_err(|_| OutcomeErrors::invalid_request("Invalid library reference UUID"))?;
            let lib_repo = LibraryRepo::new(state.pool.clone());
            let entry = lib_repo
                .get_entry(eid)
                .await?
                .filter(|e| e.owner_id == owner_id)
                .ok_or_else(|| ApiError::from(OutcomeErrors::library_entry_not_found()))?;

            // If note, read authoritative text from outcomes table (single source of truth)
            if entry.kind == LibraryEntryKind::Note
                && let Some(oid_str) = entry
                    .dedupe_key
                    .as_deref()
                    .and_then(|k| k.strip_prefix("note:"))
                && let Ok(oid) = Uuid::parse_str(oid_str)
            {
                let o_repo = OutcomeRepo::new(state.pool.clone());
                if let Some(o) = o_repo.get_outcome(oid).await?
                    && o.owner_id == owner_id
                {
                    let body = o
                        .metadata
                        .get("description")
                        .and_then(Value::as_str)
                        .or(o.summary.as_deref())
                        .unwrap_or("")
                        .to_owned();
                    return Ok(KnowledgeReadDocument {
                        reference: trimmed.to_owned(),
                        source_kind: "outcome_note".to_owned(),
                        title: o.title,
                        content: body,
                    });
                }
            }

            if let Some(sha) = entry.asset_sha256 {
                let blob_path = state.assets.blob_path(&sha);
                let bytes = tokio::fs::read(&blob_path).await.map_err(|_| {
                    ApiError::not_found("asset_not_found", "Asset content not found")
                })?;
                return Ok(KnowledgeReadDocument {
                    reference: trimmed.to_owned(),
                    source_kind: entry.source_kind,
                    title: entry.title,
                    content: String::from_utf8_lossy(&bytes).into_owned(),
                });
            }

            return Ok(KnowledgeReadDocument {
                reference: trimmed.to_owned(),
                source_kind: entry.source_kind,
                title: entry.title,
                content: entry.search_snippet.unwrap_or_default(),
            });
        }

        if let Some(sha) = trimmed.strip_prefix("asset:") {
            if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ApiError::from(OutcomeErrors::invalid_request(
                    "Invalid asset:<sha256> reference",
                )));
            }
            // Verify owner actually has access to a library_entry referencing this asset
            let allowed: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS (
                    SELECT 1 FROM library_entries WHERE owner_id = $1 AND asset_sha256 = $2
                ) OR EXISTS (
                    SELECT 1 FROM outcome_outputs oo
                    INNER JOIN outcomes o ON o.id = oo.outcome_id
                    WHERE o.owner_id = $1 AND oo.asset_sha256 = $2
                )
                "#,
            )
            .bind(owner_id)
            .bind(sha)
            .fetch_one(&state.pool)
            .await?;
            if !allowed {
                return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
                    "Asset is not authorized for this owner",
                )));
            }
            let blob_path = state.assets.blob_path(sha);
            let bytes = tokio::fs::read(&blob_path)
                .await
                .map_err(|_| ApiError::not_found("asset_not_found", "Asset content not found"))?;
            return Ok(KnowledgeReadDocument {
                reference: trimmed.to_owned(),
                source_kind: "asset".to_owned(),
                title: format!("asset:{}", &sha[..8]),
                content: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }

        if let Some(rel) = trimmed.strip_prefix("workspace:") {
            let root = state.config.asset_root.join("knowledge");
            let safe_path = resolve_safe_readonly_path(&root, rel)?;
            let bytes = tokio::fs::read(&safe_path).await.map_err(|_| {
                ApiError::not_found("knowledge_not_found", "Knowledge file not found")
            })?;
            return Ok(KnowledgeReadDocument {
                reference: trimmed.to_owned(),
                source_kind: "workspace_file".to_owned(),
                title: safe_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(rel)
                    .to_owned(),
                content: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }

        // Any raw path traversal or unauthorized scheme is rejected
        Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
            "Unsupported or unauthorized knowledge reference",
        )))
    }
}

/// Strictly confine a relative path inside `root`, rejecting `..`, absolute paths, and symlink escapes.
pub fn resolve_safe_readonly_path(root: &FsPath, rel: &str) -> ApiResult<PathBuf> {
    let rel_path = FsPath::new(rel);
    if rel.trim().is_empty() || rel_path.is_absolute() {
        return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
            "Absolute or empty paths are forbidden",
        )));
    }
    for comp in rel_path.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
                "Path traversal is strictly forbidden",
            )));
        }
    }
    let canon_root = std::fs::canonicalize(root).map_err(|_| {
        ApiError::not_found("knowledge_not_found", "Knowledge workspace root not found")
    })?;
    let candidate = canon_root.join(rel_path);
    let canon_target = std::fs::canonicalize(&candidate)
        .map_err(|_| ApiError::not_found("knowledge_not_found", "Referenced file not found"))?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err(ApiError::from(OutcomeErrors::readonly_action_forbidden(
            "Resolved path escapes authorized workspace root",
        )));
    }
    Ok(canon_target)
}

// ============================================================================
// Request / Query DTOs
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemsQuery {
    pub status: Option<String>,
    pub executor_type: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanWorkStartRequest {
    pub expected_contract_revision: i32,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanWorkPauseRequest {
    pub expected_contract_revision: i32,
    pub current_step_id: Option<String>,
    pub draft_summary: Option<String>,
    pub read_reference_ids: Option<Vec<String>>,
    pub reason: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitHumanReceiptRequest {
    pub expected_contract_revision: Option<i32>,
    pub comment: Option<String>,
    pub text: Option<String>,
    pub asset_refs: Option<Vec<String>>,
    pub source_refs: Option<Vec<Value>>,
    pub observations: Option<String>,
    pub satisfied_requirement_ids: Option<Vec<String>>,
    pub auto_accept: Option<bool>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideHumanReceiptRequest {
    /// `accept` | `reject`
    pub decision: String,
    pub review_comment: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeSearchRequest {
    pub text: String,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeReadRequest {
    pub reference: String,
}

// ============================================================================
// Handlers
// ============================================================================

/// `GET /api/v0/outcomes/:id/work-items`
pub async fn list_work_items_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(outcome_id): Path<Uuid>,
    Query(q): Query<WorkItemsQuery>,
) -> ApiResult<Response> {
    let outcome = require_outcome_owner(&state, &auth, outcome_id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    // Include prerequisites even when the response is filtered by executor or status.
    let items = repo
        .list_work_items_for_outcome(outcome_id, None, None)
        .await?;
    let satisfied = satisfied_work_keys(&items);
    let now = Utc::now();

    let views: Vec<Value> = items
        .iter()
        .filter(|w| {
            q.status.as_deref().is_none_or(|status| status == w.status)
                && q.executor_type
                    .as_deref()
                    .is_none_or(|kind| kind == w.executor_type.as_str())
        })
        .map(|w| {
            let display = work_display_state(w, &satisfied, now);
            let finished = match w.executor_type {
                WorkItemExecutorType::Human => {
                    matches!(w.status.as_str(), "accepted" | "cancelled")
                }
                _ => matches!(w.status.as_str(), "completed" | "failed" | "cancelled"),
            };
            json!({
                "id": w.id,
                "outcomeId": w.outcome_id,
                "contractRevisionId": w.contract_revision_id,
                "ordinal": w.ordinal,
                "planKey": w.plan_key,
                "botId": w.bot_id,
                "executorType": w.executor_type.as_str(),
                "kind": w.kind,
                "title": w.title,
                "instructions": w.instructions,
                "status": w.status,
                "displayState": display,
                "statusReason": w.status_reason,
                "progress": w.progress,
                "scheduledAt": w.scheduled_at,
                "startedAt": w.started_at,
                "completedAt": w.completed_at,
                "isOverdue": is_overdue(outcome.due_at, finished, now),
                "createdAt": w.created_at,
                "updatedAt": w.updated_at,
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "items": views }))).into_response())
}

/// `GET /api/v0/work-items/:wid`
pub async fn get_work_item_detail_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(wid): Path<Uuid>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let wi = repo
        .get_work_item(wid)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, wi.outcome_id).await?;
    let card = repo.get_human_action_card(wid).await?;
    let receipts = repo.list_human_receipts(wid).await?;

    Ok((
        StatusCode::OK,
        Json(json!({
            "workItem": wi,
            "card": card,
            "receipts": receipts,
        })),
    )
        .into_response())
}

/// Recheck readiness under the outcome lock for both start and direct submission.
async fn validate_human_action(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    outcome: &Outcome,
    work: &OutcomeWorkItem,
    target: &str,
) -> ApiResult<()> {
    if work.executor_type != WorkItemExecutorType::Human {
        return Err(OutcomeErrors::human_work_item_not_active(
            "Work item is not a human action item",
        )
        .into());
    }
    let approved = OutcomeRepo::get_approved_contract_revision_in_tx(tx, outcome.id).await?;
    if !approved.is_some_and(|r| {
        r.id == work.contract_revision_id && r.revision == outcome.current_contract_revision
    }) {
        return Err(OutcomeErrors::contract_revision_conflict(
            "Work item is not part of the current approved plan",
        )
        .into());
    }
    let items = if work
        .depends_on
        .as_array()
        .is_some_and(|deps| !deps.is_empty())
    {
        OutcomeRepo::list_work_items_for_revision_in_tx(tx, work.contract_revision_id).await?
    } else {
        Vec::new()
    };
    let current = match work_display_state(work, &satisfied_work_keys(&items), Utc::now()) {
        WorkItemDisplayState::WaitingDependency => {
            return Err(OutcomeErrors::human_work_item_not_active(
                "Complete the prerequisite tasks before working on this task",
            )
            .into());
        }
        WorkItemDisplayState::Scheduled => {
            return Err(OutcomeErrors::human_work_item_not_active(
                "This task has not reached its scheduled start time",
            )
            .into());
        }
        WorkItemDisplayState::Ready => "ready",
        _ => work.status.as_str(),
    };
    validate_human_work_item_transition(current, target)?;
    Ok(())
}

/// `POST /api/v0/work-items/:wid/start`
pub async fn start_human_work_item_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(wid): Path<Uuid>,
    Json(req): Json<HumanWorkStartRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let initial = repo
        .get_work_item(wid)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, initial.outcome_id).await?;

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:human-start:{wid}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, initial.outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;

            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, initial.outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if outcome.current_contract_revision != req.expected_contract_revision {
                return Err(ApiError::from(OutcomeErrors::contract_revision_conflict(
                    "expectedContractRevision does not match current contract revision",
                )));
            }

            let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, wid)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
            validate_human_action(&mut tx, &outcome, &wi, "in_progress").await?;

            let updated_wi = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wid,
                "in_progress",
                None,
                true,
                false,
            )
            .await?;
            let card =
                OutcomeRepo::mark_human_card_started_in_tx(&mut tx, wid, &auth.user_id).await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_WORK_ITEM_UPDATED,
                    outcome_id: outcome.id,
                    contract_revision: Some(outcome.current_contract_revision),
                    work_item_id: Some(wid),
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({ "status": "in_progress" }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            let receipts = repo.list_human_receipts(wid).await?;
            Ok((
                StatusCode::OK,
                json!({
                    "workItem": updated_wi,
                    "card": card,
                    "receipts": receipts,
                }),
            ))
        },
    )
    .await
}

/// `POST /api/v0/work-items/:wid/pause`
pub async fn pause_human_work_item_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(wid): Path<Uuid>,
    Json(req): Json<HumanWorkPauseRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let initial = repo
        .get_work_item(wid)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, initial.outcome_id).await?;

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:human-pause:{wid}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, initial.outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;

            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, initial.outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if outcome.current_contract_revision != req.expected_contract_revision {
                return Err(ApiError::from(OutcomeErrors::contract_revision_conflict(
                    "expectedContractRevision does not match current contract revision",
                )));
            }

            let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, wid)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
            if wi.executor_type != WorkItemExecutorType::Human {
                return Err(ApiError::from(OutcomeErrors::human_work_item_not_active(
                    "Work item is not a human action item",
                )));
            }
            validate_human_work_item_transition(&wi.status, "paused")?;

            let updated_wi = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wid,
                "paused",
                req.reason.as_deref(),
                false,
                false,
            )
            .await?;
            let draft_json = json!({
                "currentStepId": req.current_step_id,
                "draftSummary": req.draft_summary,
                "readReferenceIds": req.read_reference_ids.clone().unwrap_or_default(),
                "reason": req.reason,
                "savedAt": Utc::now().to_rfc3339(),
            });
            let card = OutcomeRepo::save_human_card_draft_in_tx(&mut tx, wid, &draft_json).await?;
            tx.commit().await?;

            let receipts = repo.list_human_receipts(wid).await?;
            Ok((
                StatusCode::OK,
                json!({
                    "workItem": updated_wi,
                    "card": card,
                    "receipts": receipts,
                }),
            ))
        },
    )
    .await
}

/// `POST /api/v0/work-items/:wid/receipts`
pub async fn submit_human_receipt_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(wid): Path<Uuid>,
    Json(req): Json<SubmitHumanReceiptRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let initial = repo
        .get_work_item(wid)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, initial.outcome_id).await?;

    // Parse & validate `asset:<64hex>` format upfront
    let raw_asset_refs = req.asset_refs.clone().unwrap_or_default();
    let mut sha_list = Vec::with_capacity(raw_asset_refs.len());
    for aref in &raw_asset_refs {
        let Some(sha) = aref.strip_prefix("asset:") else {
            return Err(ApiError::from(OutcomeErrors::invalid_request(format!(
                "Invalid assetRef '{aref}': expected 'asset:<64hex>'"
            ))));
        };
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiError::from(OutcomeErrors::invalid_request(format!(
                "Invalid assetRef SHA-256 '{aref}'"
            ))));
        }
        sha_list.push(sha.to_owned());
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:human-receipt:{wid}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, initial.outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;

            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, initial.outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if let Some(exp) = req.expected_contract_revision
                && exp != outcome.current_contract_revision
            {
                return Err(ApiError::from(OutcomeErrors::contract_revision_conflict(
                    "expectedContractRevision mismatch",
                )));
            }

            let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, wid)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
            validate_human_action(&mut tx, &outcome, &wi, "submitted").await?;

            // 1. Lock and verify all referenced assets exist (404 receipt_asset_not_found if missing)
            if !sha_list.is_empty() {
                OutcomeRepo::lock_and_retain_assets_in_tx(&mut tx, &sha_list).await?;
            }

            // 2. Validate required `evidenceRequirements` on the action card (422 human_evidence_missing)
            let card = OutcomeRepo::get_human_action_card_in_tx(&mut tx, wid).await?;
            let mut missing_reqs = Vec::new();
            let mut linked_criterion_ordinals: Vec<i32> = Vec::new();

            if let Some(ref c) = card
                && let Some(reqs) = c.evidence_requirements.as_array()
            {
                let satisfied_set: HashSet<&str> = req
                    .satisfied_requirement_ids
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(String::as_str)
                    .collect();
                let has_text = req
                    .text
                    .as_deref()
                    .or(req.observations.as_deref())
                    .or(req.comment.as_deref())
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                let has_sources = req.source_refs.as_ref().is_some_and(|s| !s.is_empty());

                for ev_req in reqs {
                    if let Some(ord) = ev_req.get("criterionOrdinal").and_then(Value::as_i64) {
                        linked_criterion_ordinals.push(ord as i32);
                    }
                    let is_required = ev_req
                        .get("required")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if !is_required {
                        continue;
                    }
                    let req_id = ev_req
                        .get("id")
                        .or_else(|| ev_req.get("key"))
                        .or_else(|| ev_req.get("label"))
                        .and_then(Value::as_str)
                        .unwrap_or("required_evidence");
                    let kind = ev_req.get("kind").and_then(Value::as_str).unwrap_or("any");

                    let met = match kind {
                        "asset" | "file" | "attachment" => !sha_list.is_empty(),
                        "source" | "link" => has_sources,
                        "text" | "observation" => has_text,
                        _ => {
                            !sha_list.is_empty()
                                || has_sources
                                || has_text
                                || satisfied_set.contains(req_id)
                        }
                    };
                    if !met {
                        missing_reqs.push(req_id.to_owned());
                    }
                }
            }

            if !missing_reqs.is_empty() {
                return Err(ApiError::from(OutcomeErrors::human_evidence_missing(
                    missing_reqs,
                )));
            }

            let now = Utc::now();
            let receipt_id = new_uuid_v7();
            let auto_accept = req.auto_accept.unwrap_or(false);
            let receipt_status = if auto_accept {
                HumanReceiptStatus::Accepted
            } else {
                HumanReceiptStatus::Submitted
            };

            let receipt = OutcomeRepo::insert_human_receipt_in_tx(
                &mut tx,
                &OutcomeHumanReceipt {
                    id: receipt_id,
                    work_item_id: wid,
                    outcome_id: outcome.id,
                    sequence: 1,
                    submitted_by: auth.user_id.clone(),
                    payload: json!({
                        "comment": req.comment,
                        "text": req.text,
                        "satisfiedRequirementIds": req.satisfied_requirement_ids,
                    }),
                    asset_refs: json!(raw_asset_refs),
                    source_refs: json!(req.source_refs.clone().unwrap_or_default()),
                    observations: req.observations.clone(),
                    status: receipt_status,
                    review_comment: None,
                    submitted_at: now,
                },
            )
            .await?;

            // 3. Create `human_confirmed` evidence records against linked criteria (or all required criteria)
            let criteria =
                OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, wi.contract_revision_id)
                    .await?;
            let target_criteria: Vec<_> = if !linked_criterion_ordinals.is_empty() {
                criteria
                    .iter()
                    .filter(|c| linked_criterion_ordinals.contains(&c.ordinal))
                    .collect()
            } else {
                criteria.iter().filter(|c| c.required).collect()
            };
            let summary_text = req
                .observations
                .as_deref()
                .or(req.text.as_deref())
                .or(req.comment.as_deref())
                .unwrap_or("Human action receipt submitted");

            for crit in target_criteria {
                OutcomeRepo::insert_evidence_in_tx(
                    &mut tx,
                    &OutcomeEvidence {
                        id: new_uuid_v7(),
                        outcome_id: outcome.id,
                        contract_revision_id: wi.contract_revision_id,
                        criterion_id: crit.id,
                        work_item_id: Some(wid),
                        output_id: None,
                        run_id: None,
                        source_type: "human_receipt".to_owned(),
                        source_ref: Some(format!("receipt:{receipt_id}")),
                        content_summary: Some(summary_text.to_owned()),
                        content_hash: sha_list.first().cloned(),
                        credibility: EvidenceCredibility::HumanConfirmed,
                        created_at: now,
                    },
                )
                .await?;
            }

            // 4. Index receipt assets into `library_entries` (`source_kind = human_receipt`, relation = receipt)
            for sha in &sha_list {
                let asset_row =
                    sqlx::query("SELECT original_name, mime_type FROM assets WHERE sha256 = $1")
                        .bind(sha)
                        .fetch_optional(&mut *tx)
                        .await?;
                let (file_name, mime_type): (Option<String>, Option<String>) = match asset_row {
                    Some(r) => (r.try_get("original_name")?, r.try_get("mime_type")?),
                    None => (None, None),
                };
                let title = file_name
                    .clone()
                    .unwrap_or_else(|| format!("Receipt {}", &sha[..8]));
                let sys_tags = derive_library_system_tags(
                    mime_type.as_deref(),
                    file_name.as_deref(),
                    "human_receipt",
                    true,
                );
                let links = serde_json::to_value(vec![LibraryOutcomeLink {
                    outcome_id: outcome.id,
                    relation: OutcomeLinkRelation::Receipt,
                }])
                .unwrap_or_else(|_| json!([]));
                let _ = LibraryRepo::upsert_or_merge_in_tx(
                    &mut tx,
                    &LibraryEntry {
                        id: new_uuid_v7(),
                        owner_id: outcome.owner_id.clone(),
                        bot_id: outcome.lead_bot_id,
                        kind: LibraryEntryKind::File,
                        source_kind: "human_receipt".to_owned(),
                        origin: LibraryOrigin::User,
                        dedupe_key: None,
                        title,
                        search_snippet: Some(summary_text.to_owned()),
                        asset_sha256: Some(sha.clone()),
                        file_name,
                        mime_type,
                        pinned: false,
                        last_opened_at: None,
                        system_tags: sys_tags,
                        custom_tags: Vec::new(),
                        outcome_links: links,
                        trashed_at: None,
                        trash_purge_at: None,
                        archived_at: None,
                        archive_purge_at: None,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .await?;
            }

            // 5. Advance human work item & optionally wake waiting_human agent work item on accept
            let next_wi_status = if auto_accept { "accepted" } else { "submitted" };
            let _ = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wid,
                next_wi_status,
                None,
                false,
                auto_accept,
            )
            .await?;

            let mut woke_work_item: Option<Uuid> = None;
            if auto_accept
                && let Some(ref c) = card
                && let Some(req_wid) = c.requested_by_work_item_id
            {
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[req_wid]).await?;
                let _ = OutcomeRepo::update_work_item_status_in_tx(
                    &mut tx,
                    req_wid,
                    "queued",
                    Some("human_receipt_accepted"),
                    false,
                    false,
                )
                .await?;
                woke_work_item = Some(req_wid);
            }

            let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                outcome.id,
                &auth.user_id,
            )
            .await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_HUMAN_RECEIPT_SUBMITTED,
                    outcome_id: outcome.id,
                    contract_revision: Some(outcome.current_contract_revision),
                    work_item_id: Some(wid),
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "receiptId": receipt.id,
                        "sequence": receipt.sequence,
                        "status": receipt.status.as_str(),
                        "wokeWorkItemId": woke_work_item,
                    }),
                },
            )
            .await?;
            if let Some(woke_id) = woke_work_item {
                let mut job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "dispatch_work_items",
                        "outcomeId": outcome.id,
                        "contractRevisionId": wi.contract_revision_id,
                        "workItemId": woke_id,
                        "actorId": auth.user_id,
                    }),
                );
                job.dedupe_key = Some(format!("outcome-wake-human:{receipt_id}"));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
            }

            tx.commit().await?;
            state.wakeup.notify();

            Ok((
                StatusCode::CREATED,
                json!({
                    "receipt": receipt,
                    "wokeWorkItemId": woke_work_item,
                }),
            ))
        },
    )
    .await
}

/// `POST /api/v0/work-items/:wid/receipts/:rid/decide` — accept or reject a submitted human receipt.
pub async fn decide_human_receipt_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((wid, rid)): Path<(Uuid, Uuid)>,
    Json(req): Json<DecideHumanReceiptRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let initial = repo
        .get_work_item(wid)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, initial.outcome_id).await?;
    if !matches!(req.decision.as_str(), "accept" | "reject") {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "decision must be 'accept' or 'reject'",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:human-receipt-decide:{rid}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, initial.outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;

            let (receipt_status, wi_status) = if req.decision == "accept" {
                (HumanReceiptStatus::Accepted, "accepted")
            } else {
                (HumanReceiptStatus::Rejected, "rejected")
            };

            let updated_receipt = OutcomeRepo::update_human_receipt_status_in_tx(
                &mut tx,
                rid,
                wid,
                receipt_status,
                req.review_comment.as_deref(),
            )
            .await?;
            let updated_wi = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wid,
                wi_status,
                req.review_comment.as_deref(),
                false,
                receipt_status == HumanReceiptStatus::Accepted,
            )
            .await?;

            let mut woke_work_item = None;
            if receipt_status == HumanReceiptStatus::Accepted
                && let Some(card) = OutcomeRepo::get_human_action_card_in_tx(&mut tx, wid).await?
                && let Some(req_wid) = card.requested_by_work_item_id
            {
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[req_wid]).await?;
                let _ = OutcomeRepo::update_work_item_status_in_tx(
                    &mut tx,
                    req_wid,
                    "queued",
                    Some("human_receipt_accepted"),
                    false,
                    false,
                )
                .await?;
                woke_work_item = Some(req_wid);
            }

            let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                initial.outcome_id,
                &auth.user_id,
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok((
                StatusCode::OK,
                json!({
                    "receipt": updated_receipt,
                    "workItem": updated_wi,
                    "wokeWorkItemId": woke_work_item,
                }),
            ))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/knowledge/search`
pub async fn knowledge_search_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(outcome_id): Path<Uuid>,
    Json(req): Json<KnowledgeSearchRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, outcome_id).await?;
    if req.text.trim().is_empty() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Knowledge search text must not be empty",
        )));
    }
    let limit = req.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "limit must be between 1 and 100",
        )));
    }

    let provider = DefaultReadOnlyKnowledgeProvider;
    let hits = provider
        .search(&state, &auth.user_id, &req.text, limit)
        .await?;
    Ok((StatusCode::OK, Json(json!({ "hits": hits }))).into_response())
}

/// `POST /api/v0/outcomes/:id/knowledge/read`
pub async fn knowledge_read_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(outcome_id): Path<Uuid>,
    Json(req): Json<KnowledgeReadRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, outcome_id).await?;
    let provider = DefaultReadOnlyKnowledgeProvider;
    let doc = provider.read(&state, &auth.user_id, &req.reference).await?;
    Ok((StatusCode::OK, Json(doc)).into_response())
}
