//! Enterprise role/workflow templates, knowledge files, enterprise skills, provenance/reauth,
//! and real-time Hub policy directives (`FP-081`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use axum::Json;
use axum::extract::{Extension, Multipart, Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enterprise::{
    EnterprisePluginPolicyStatus, EnterprisePolicyDirective, TemplateKind, TemplateSanitizer,
    find_unknown_mandatory_policies,
};
use botseat_core::enums::{
    BotStatus, ContractRevisionStatus, EnterpriseAssetKind, EnterpriseLifecycle, OutcomeKind,
    SpacePolicyState, VerificationMethod, WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{
    Bot, EnterpriseAsset, NewEvent, Outcome, OutcomeContractRevision, OutcomeCriterion,
    OutcomeWorkItem,
};
use botseat_db::{
    EventLogRepo, OutcomeRepo, Spec005BotRepo, Spec011AssetsRepo, Spec011PluginRepo,
    normalize_skill_slug,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn require_enterprise_templates(state: &AppState) -> ApiResult<String> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_templates_disabled",
            "Enterprise templates are disabled in personal spaces",
        ));
    }
    Ok(state
        .config
        .space_env
        .enterprise_id
        .clone()
        .unwrap_or_else(|| "enterprise".to_owned()))
}

fn require_enterprise_skills(state: &AppState) -> ApiResult<String> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_skills_disabled",
            "Enterprise skills are disabled in personal spaces",
        ));
    }
    Ok(state
        .config
        .space_env
        .enterprise_id
        .clone()
        .unwrap_or_else(|| "enterprise".to_owned()))
}

// ============================================================================
// Template Export Preview & Submission (`TemplateSanitizer`)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDraftRequest {
    #[serde(default = "default_draft_kind")]
    pub kind: TemplateKind,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub source_type: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub required_plugins: Vec<Value>,
    #[serde(default)]
    pub knowledge_refs: Vec<Value>,
    #[serde(default)]
    pub knowledge_file_ids: Vec<String>,
    #[serde(default)]
    pub capability_hints: Vec<String>,
    #[serde(default)]
    pub audience_scope_type: Option<String>,
    #[serde(default)]
    pub audience_scope_ids: Vec<String>,
    #[serde(default)]
    pub change_summary: Option<String>,
}

fn default_draft_kind() -> TemplateKind {
    TemplateKind::BotRole
}

async fn build_draft_from_source_entity(
    state: &AppState,
    ent_id: &str,
    user_id: &str,
    source_type: &str,
    source_id: &str,
) -> ApiResult<(TemplateKind, Value, String, String)> {
    let uid = Uuid::parse_str(source_id.trim())
        .map_err(|_| ApiError::bad_request("invalid_source_id", "sourceId must be a valid UUID"))?;
    match source_type.trim().to_ascii_lowercase().as_str() {
        "bot" | "bot_role" | "role_bot" => {
            let bot_repo = Spec005BotRepo::new(state.pool.clone());
            let bot = bot_repo
                .get_bot(uid)
                .await?
                .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
            if bot.space_type != botseat_core::enums::SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "personal_space_export_forbidden",
                    "Personal space Bots cannot be exported as enterprise templates",
                ));
            }
            if bot.owner_user_id != user_id {
                return Err(ApiError::forbidden(
                    "bot_ownership_forbidden",
                    "Only the Bot owner can export this Bot as an enterprise template",
                ));
            }
            let skills_rows: Vec<(String, String, Option<String>, String)> = sqlx::query_as(
                r#"
                SELECT slug, name, description, body
                FROM saved_skills
                WHERE bot_id = $1
                ORDER BY updated_at DESC
                LIMIT 20
                "#,
            )
            .bind(bot.id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
            let skills: Vec<Value> = skills_rows
                .into_iter()
                .map(|(slug, name, desc, body)| {
                    json!({
                        "slug": slug,
                        "name": name,
                        "description": desc.unwrap_or_default(),
                        "body": body,
                    })
                })
                .collect();
            let summary = bot.description.clone().unwrap_or_default();
            let draft = json!({
                "name": bot.name,
                "title": bot.title.unwrap_or_else(|| bot.name.clone()),
                "description": summary,
                "instructions": bot.instructions,
                "systemInstructions": bot.instructions,
                "skills": skills,
            });
            Ok((TemplateKind::BotRole, draft, bot.name, summary))
        }
        "outcome" | "outcome_workflow" | "workflow" => {
            let outcome_repo = OutcomeRepo::new(state.pool.clone());
            let outcome = outcome_repo
                .get_outcome(uid)
                .await?
                .ok_or_else(|| ApiError::not_found("outcome_not_found", "Outcome not found"))?;
            if outcome.enterprise_id.as_deref() != Some(ent_id) {
                return Err(ApiError::forbidden(
                    "personal_space_export_forbidden",
                    "Personal space Outcomes cannot be exported as enterprise workflow templates",
                ));
            }
            if outcome.accepted_at.is_none() {
                return Err(ApiError::custom(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "outcome_not_accepted",
                    "Only accepted Outcomes can be exported as enterprise workflow templates",
                    false,
                ));
            }
            let work_items = outcome_repo
                .list_work_items_for_outcome(outcome.id, None, None)
                .await?;
            let revisions = outcome_repo.list_contract_revisions(outcome.id).await?;
            let latest_rev = revisions.last();
            let criteria = if let Some(rev) = latest_rev {
                outcome_repo.list_criteria_for_revision(rev.id).await?
            } else {
                Vec::new()
            };
            let tasks: Vec<Value> = work_items
                .iter()
                .map(|w| {
                    json!({
                        "id": w.plan_key,
                        "planKey": w.plan_key,
                        "title": w.title,
                        "instructions": w.instructions.clone().unwrap_or_default(),
                        "dependsOn": w.depends_on,
                        "requiresApproval": false,
                    })
                })
                .collect();
            let criteria_list: Vec<String> = criteria.into_iter().map(|c| c.statement).collect();
            let summary = outcome.summary.clone().unwrap_or_default();
            let goal = latest_rev
                .map(|r| r.goal_statement.clone())
                .unwrap_or_else(|| summary.clone());
            let draft = json!({
                "name": outcome.title,
                "title": outcome.title,
                "description": summary,
                "instructions": goal,
                "systemInstructions": goal,
                "acceptanceCriteria": criteria_list,
                "tasks": tasks,
                "workflowNodes": tasks,
            });
            Ok((TemplateKind::OutcomeWorkflow, draft, outcome.title, summary))
        }
        other => Err(ApiError::bad_request(
            "invalid_source_type",
            format!("Unsupported sourceType '{other}'; expected 'bot' or 'outcome'"),
        )),
    }
}

/// `POST /api/enterprise/templates/export-preview`
pub async fn post_export_preview(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<TemplateDraftRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(&state)?;
    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&state.config.plugin_hub_config(), &auth.user_id, false)
        .await;
    let allowed_plugins: Option<BTreeSet<String>> = if policy.allowed_plugins.is_empty() {
        None
    } else {
        Some(policy.allowed_plugins.keys().cloned().collect())
    };

    let (effective_kind, effective_payload, inferred_title, inferred_summary) =
        if let (Some(st), Some(sid)) = (
            req.source_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            req.source_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            let (k, draft, t, s) =
                build_draft_from_source_entity(&state, &ent_id, &auth.user_id, st, sid).await?;
            let payload = if req.payload.is_null() {
                draft
            } else {
                req.payload
            };
            (k, payload, Some(t), Some(s))
        } else {
            (req.kind, req.payload, req.title, req.summary)
        };

    let report = TemplateSanitizer::sanitize_and_scan(
        &effective_payload,
        effective_kind,
        &state.config.enterprise_sensitive_terms,
        allowed_plugins.as_ref(),
    );
    let mut val = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("kind".to_owned(), json!(effective_kind.as_str()));
        if let Some(t) = inferred_title {
            obj.insert("title".to_owned(), json!(t));
        }
        if let Some(s) = inferred_summary {
            obj.insert("summary".to_owned(), json!(s));
        }
        obj.insert("draft".to_owned(), report.sanitized_payload.clone());
    }
    Ok(Json(val))
}

/// `POST /api/enterprise/templates/submissions`
/// Re-runs server-side `TemplateSanitizer` deterministically and computes canonical `digest`.
pub async fn post_submit_template(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<TemplateDraftRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_templates(&state)?;
    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&state.config.plugin_hub_config(), &auth.user_id, false)
        .await;
    let allowed_plugins: Option<BTreeSet<String>> = if policy.allowed_plugins.is_empty() {
        None
    } else {
        Some(policy.allowed_plugins.keys().cloned().collect())
    };

    let report = TemplateSanitizer::sanitize_and_scan(
        &req.payload,
        req.kind,
        &state.config.enterprise_sensitive_terms,
        allowed_plugins.as_ref(),
    );
    TemplateSanitizer::require_clean(&report)?;

    // Collect requiredPlugins & knowledgeFileIds from top-level request and sanitized payload
    let mut required_plugins = req.required_plugins;
    if required_plugins.is_empty()
        && let Some(arr) = report
            .sanitized_payload
            .get("requiredPlugins")
            .and_then(Value::as_array)
    {
        required_plugins = arr.clone();
    }
    let mut knowledge_file_ids = req.knowledge_file_ids;
    if let Some(arr) = report
        .sanitized_payload
        .get("knowledgeFileIds")
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !knowledge_file_ids.iter().any(|existing| existing == s)
            {
                knowledge_file_ids.push(s.to_owned());
            }
        }
    }
    let mut knowledge_refs = req.knowledge_refs;
    if knowledge_refs.is_empty()
        && let Some(arr) = report
            .sanitized_payload
            .get("knowledgeRefs")
            .and_then(Value::as_array)
    {
        knowledge_refs = arr.clone();
    }

    let body = json!({
        "enterpriseId": ent_id,
        "submittedBy": auth.user_id,
        "kind": req.kind.as_str(),
        "title": req.title,
        "summary": req.summary,
        "payload": report.sanitized_payload,
        "digest": report.digest,
        "strippedFields": report.stripped_fields,
        "requiredPlugins": required_plugins,
        "knowledgeRefs": knowledge_refs,
        "knowledgeFileIds": knowledge_file_ids,
        "capabilityHints": req.capability_hints,
        "audienceScopeType": req.audience_scope_type,
        "audienceScopeIds": req.audience_scope_ids,
        "changeSummary": req.change_summary,
    });
    let hub_resp = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/templates/submissions",
            &body,
            None,
        )
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_SUBMITTED.to_owned(),
            entity_id: hub_resp
                .get("submissionId")
                .or_else(|| hub_resp.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            payload: json!({
                "kind": req.kind.as_str(),
                "digest": report.digest,
                "submittedBy": auth.user_id,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "submission": hub_resp,
            "digest": report.digest,
            "strippedFields": report.stripped_fields,
        })),
    )
        .into_response())
}

// ============================================================================
// Hub-Proxied Catalog, Permissions, Assets & Knowledge Files
// ============================================================================

pub async fn get_template_permissions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
    let resp = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/templates/permissions",
        )
        .await?;
    Ok(Json(resp))
}

pub async fn get_template_assets(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
    let resp = state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, &auth.user_id, "/api/v1/templates/assets")
        .await?;
    Ok(Json(resp))
}

pub async fn get_my_submissions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
    let resp = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/templates/submissions/mine",
        )
        .await?;
    Ok(Json(resp))
}

pub async fn get_template_catalog(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
    let resp = state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, &auth.user_id, "/api/v1/templates/catalog")
        .await?;
    Ok(Json(resp))
}

pub async fn get_template_catalog_item(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(template_id): AxumPath<String>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
    let resp = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/templates/catalog/{template_id}"),
        )
        .await?;
    Ok(Json(resp))
}

/// `POST /api/enterprise/templates/knowledge-files` (multipart upload with SHA-256 verification)
pub async fn post_upload_knowledge_file(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    mut multipart: Multipart,
) -> ApiResult<Response> {
    let _ent = require_enterprise_templates(&state)?;
    let mut file_name = "knowledge.bin".to_owned();
    let mut content_type = "application/octet-stream".to_owned();
    let mut file_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request("invalid_multipart", e.to_string()))?
    {
        if field.name() == Some("file") || field.file_name().is_some() {
            if let Some(name) = field.file_name() {
                file_name = name.to_owned();
            }
            if let Some(ct) = field.content_type() {
                content_type = ct.to_owned();
            }
            let data = field
                .bytes()
                .await
                .map_err(|e| ApiError::bad_request("invalid_multipart", e.to_string()))?;
            file_bytes = Some(data.to_vec());
        }
    }

    let data = file_bytes.ok_or_else(|| {
        ApiError::bad_request("invalid_request", "Missing 'file' part in multipart upload")
    })?;
    let digest = sha256_hex(&data);
    let hub_resp = state
        .enterprise
        .hub_client
        .upload_knowledge_file(
            &state.config,
            &auth.user_id,
            &file_name,
            &content_type,
            data,
            &digest,
        )
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "knowledgeFile": hub_resp,
            "sha256": digest,
        })),
    )
        .into_response())
}

/// `GET /api/enterprise/templates/knowledge-files/{id}/download`
pub async fn get_download_knowledge_file(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(file_id): AxumPath<String>,
) -> ApiResult<Response> {
    let _ent = require_enterprise_templates(&state)?;
    let (bytes, ct, cd, expected_sha) = state
        .enterprise
        .hub_client
        .download_knowledge_file(&state.config, &auth.user_id, &file_id)
        .await?;

    let actual_sha = sha256_hex(&bytes);
    if let Some(exp) = expected_sha
        && exp != actual_sha
    {
        return Err(ApiError::conflict(
            "knowledge_file_sha256_mismatch",
            "Downloaded enterprise knowledge file failed SHA-256 verification",
        ));
    }

    let mut resp = (StatusCode::OK, bytes).into_response();
    if let Some(ct_val) = ct.and_then(|s| HeaderValue::from_str(&s).ok()) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct_val);
    }
    if let Some(cd_val) = cd.and_then(|s| HeaderValue::from_str(&s).ok()) {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, cd_val);
    }
    if let Ok(sha_val) = HeaderValue::from_str(&actual_sha) {
        resp.headers_mut()
            .insert("x-botseat-content-sha256", sha_val);
    }
    Ok(resp)
}

// ============================================================================
// Role Template -> Independent New Bot & Workflow Template -> Reauthorized Outcome
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBotTemplateRequest {
    pub version: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub knowledge_mounts: Vec<KnowledgeMountInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeMountInput {
    pub file_id: String,
    pub mount_path: String,
    #[serde(default)]
    pub content_sha256: Option<String>,
}

/// Shared helper: extract normalized template instructions from Hub catalog response.
pub(crate) fn extract_template_instructions(tpl: &Value) -> String {
    tpl.get("professionalCapabilityLayer")
        .and_then(|p| {
            p.get("systemInstructions")
                .or_else(|| p.get("instructions"))
        })
        .or_else(|| tpl.get("instructions"))
        .or_else(|| {
            tpl.get("payload").and_then(|p| {
                p.get("systemInstructions")
                    .or_else(|| p.get("instructions"))
            })
        })
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Normalized knowledge file mount specification ready for Hub download, SHA-256 verify & disk write.
#[derive(Debug, Clone)]
pub(crate) struct KnowledgeMountSpec {
    pub file_id: String,
    pub mount_path: String,
    pub expected_sha256: Option<String>,
    pub original_filename: Option<String>,
    pub normalized_format: Option<String>,
}

/// Shared helper: collect template-bundled knowledge file mounts merged with explicit caller mounts.
pub(crate) fn collect_knowledge_mounts_from_template(
    tpl: &Value,
    explicit: &[KnowledgeMountInput],
) -> Vec<KnowledgeMountSpec> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    for m in explicit {
        let fid = m.file_id.trim();
        if !fid.is_empty() && seen.insert(fid.to_owned()) {
            out.push(KnowledgeMountSpec {
                file_id: fid.to_owned(),
                mount_path: m.mount_path.trim().to_owned(),
                expected_sha256: m.content_sha256.clone(),
                original_filename: None,
                normalized_format: None,
            });
        }
    }

    if let Some(files) = tpl.get("knowledgeFiles").and_then(Value::as_array) {
        for f in files {
            let Some(fid) = f
                .get("fileId")
                .or_else(|| f.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !seen.insert(fid.to_owned()) {
                continue;
            }
            let norm_name = f
                .get("normalizedFilename")
                .or_else(|| f.get("fileName"))
                .or_else(|| f.get("originalFilename"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("knowledge.md");
            let safe_leaf: String = norm_name
                .chars()
                .map(|c| {
                    if c == '/' || c == '\\' || c == ':' {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let mount_path = format!("knowledge/{safe_leaf}");
            let expected_sha = f.get("sha256").and_then(Value::as_str).map(str::to_owned);
            let orig_name = f
                .get("originalFilename")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let norm_fmt = f
                .get("normalizedFormat")
                .and_then(Value::as_str)
                .map(str::to_owned);
            out.push(KnowledgeMountSpec {
                file_id: fid.to_owned(),
                mount_path,
                expected_sha256: expected_sha,
                original_filename: orig_name,
                normalized_format: norm_fmt,
            });
        }
    }

    if let Some(ids) = tpl.get("knowledgeFileIds").and_then(Value::as_array) {
        for item in ids {
            let Some(fid) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if seen.insert(fid.to_owned()) {
                out.push(KnowledgeMountSpec {
                    file_id: fid.to_owned(),
                    mount_path: format!("knowledge/{fid}.md"),
                    expected_sha256: None,
                    original_filename: None,
                    normalized_format: None,
                });
            }
        }
    }

    out
}

/// Shared helper: download knowledge files from Hub, verify SHA-256, persist read-only on disk,
/// and upsert `EnterpriseAssetKind::KnowledgeMount` records in `enterprise_assets`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_and_mount_knowledge_files(
    state: &AppState,
    ent_id: &str,
    user_id: &str,
    entity_type: &str,
    entity_id: &str,
    bot_id: Option<Uuid>,
    template_id: &str,
    mounts_spec: &[KnowledgeMountSpec],
) -> ApiResult<Vec<EnterpriseAsset>> {
    if mounts_spec.is_empty() {
        return Ok(Vec::new());
    }
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let now = Utc::now();
    let base_dir = state
        .config
        .asset_root
        .join("enterprise-knowledge")
        .join(ent_id)
        .join(entity_type)
        .join(entity_id);

    let mut mounted = Vec::with_capacity(mounts_spec.len());
    for spec in mounts_spec {
        let file_id = &spec.file_id;
        let mount_path = &spec.mount_path;
        let caller_sha = &spec.expected_sha256;
        let orig_name = &spec.original_filename;
        let norm_fmt = &spec.normalized_format;
        let clean_rel = validate_safe_rel_mount_path(mount_path)?;
        let (bytes, content_type, _cd, hub_sha) = state
            .enterprise
            .hub_client
            .download_knowledge_file(&state.config, user_id, file_id)
            .await?;

        let actual_sha = sha256_hex(&bytes);
        if let Some(exp) = hub_sha.as_deref()
            && !exp.eq_ignore_ascii_case(&actual_sha)
        {
            return Err(ApiError::conflict(
                "knowledge_file_sha256_mismatch",
                format!("Knowledge file '{file_id}' failed Hub SHA-256 verification"),
            ));
        }
        if let Some(exp) = caller_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !exp.eq_ignore_ascii_case(&actual_sha)
        {
            return Err(ApiError::conflict(
                "knowledge_file_sha256_mismatch",
                format!("Knowledge file '{file_id}' failed caller SHA-256 verification"),
            ));
        }

        let disk_path = base_dir.join(&clean_rel);
        if let Some(parent) = disk_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ApiError::unavailable(
                    "storage_io_error",
                    format!("Failed creating enterprise knowledge dir: {e}"),
                )
            })?;
        }
        fs::write(&disk_path, &bytes).map_err(|e| {
            ApiError::unavailable(
                "storage_io_error",
                format!("Failed writing enterprise knowledge file: {e}"),
            )
        })?;

        let rel_str = clean_rel.to_string_lossy().into_owned();
        let mount = assets_repo
            .upsert_asset(&EnterpriseAsset {
                id: new_uuid_v7(),
                asset_kind: EnterpriseAssetKind::KnowledgeMount,
                enterprise_id: ent_id.to_owned(),
                owner_user_id: user_id.to_owned(),
                bot_id,
                entity_type: Some(entity_type.to_owned()),
                entity_id: Some(entity_id.to_owned()),
                asset_key: file_id.clone(),
                asset_version: "1".to_owned(),
                policy_version: None,
                policy_status: "active".to_owned(),
                content_sha256: Some(actual_sha),
                local_rel_path: Some(rel_str),
                metadata: json!({
                    "templateId": template_id,
                    "originalFilename": orig_name,
                    "normalizedFilename": clean_rel.file_name().and_then(|s| s.to_str()),
                    "normalizedFormat": norm_fmt,
                    "contentType": content_type,
                    "sizeBytes": bytes.len(),
                    "absolutePath": disk_path.to_string_lossy(),
                }),
                created_at: now,
                updated_at: now,
            })
            .await?;
        mounted.push(mount);
    }

    Ok(mounted)
}

/// Shared helper: install embedded `skills` and referenced `skillRefs` from a Hub template onto a bot.
pub(crate) async fn deploy_template_skills_for_bot(
    state: &AppState,
    ent_id: &str,
    user_id: &str,
    bot_id: Uuid,
    template_id: &str,
    tpl: &Value,
) -> ApiResult<Vec<Value>> {
    let layer = tpl
        .get("professionalCapabilityLayer")
        .or_else(|| tpl.get("payload"))
        .unwrap_or(tpl);
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let now = Utc::now();
    let mut installed = Vec::new();

    // 1. Embedded skills (`layer.skills`)
    if let Some(skills) = layer.get("skills").and_then(Value::as_array) {
        let skill_root = state
            .config
            .asset_root
            .join("enterprise-skills")
            .join(ent_id);
        for sk in skills {
            let name = sk
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let body = sk
                .get("body")
                .or_else(|| sk.get("content"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (Some(name), Some(body)) = (name, body) else {
                continue;
            };
            let raw_slug = sk
                .get("slug")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(name);
            let slug = normalize_skill_slug(raw_slug);
            let description = sk
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();

            let rel_path = format!("template-{template_id}/{slug}/SKILL.md");
            let clean_rel = validate_safe_rel_mount_path(&rel_path)?;
            let disk_path = skill_root.join(&clean_rel);
            if let Some(parent) = disk_path.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    ApiError::unavailable(
                        "storage_io_error",
                        format!("Failed creating embedded skill dir: {e}"),
                    )
                })?;
            }
            fs::write(&disk_path, body.as_bytes()).map_err(|e| {
                ApiError::unavailable(
                    "storage_io_error",
                    format!("Failed writing embedded SKILL.md: {e}"),
                )
            })?;

            // Optional supportingFiles inside the embedded skill
            if let Some(sup) = sk.get("supportingFiles").and_then(Value::as_object) {
                let skill_dir = skill_root.join(format!("template-{template_id}/{slug}"));
                for (fname, fcontent) in sup {
                    if let Some(txt) = fcontent.as_str()
                        && let Ok(clean_sup) = validate_safe_rel_mount_path(fname)
                    {
                        let sup_path = skill_dir.join(clean_sup);
                        if let Some(parent) = sup_path.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::write(&sup_path, txt.as_bytes());
                    }
                }
            }

            let source_plugin_id = format!("enterprise_template:{template_id}");
            sqlx::query(
                r#"
                INSERT INTO saved_skills (
                    id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now())
                ON CONFLICT (COALESCE(bot_id, '00000000-0000-0000-0000-000000000000'::uuid), slug)
                DO UPDATE SET
                    name = EXCLUDED.name,
                    description = EXCLUDED.description,
                    body = EXCLUDED.body,
                    source_plugin_id = EXCLUDED.source_plugin_id,
                    updated_at = now()
                "#,
            )
            .bind(new_uuid_v7())
            .bind(Some(bot_id))
            .bind(&slug)
            .bind(name)
            .bind(if description.is_empty() { None } else { Some(description) })
            .bind(json!({ "enterpriseTemplateId": template_id, "source": "embedded" }))
            .bind(body)
            .bind(&source_plugin_id)
            .execute(&state.pool)
            .await?;

            let asset_key = format!("template:{template_id}:{slug}");
            let _ = assets_repo
                .upsert_asset(&EnterpriseAsset {
                    id: new_uuid_v7(),
                    asset_kind: EnterpriseAssetKind::EnterpriseSkill,
                    enterprise_id: ent_id.to_owned(),
                    owner_user_id: user_id.to_owned(),
                    bot_id: Some(bot_id),
                    entity_type: Some("bot".to_owned()),
                    entity_id: Some(bot_id.to_string()),
                    asset_key: asset_key.clone(),
                    asset_version: tpl
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or("1.0.0")
                        .to_owned(),
                    policy_version: None,
                    policy_status: "active".to_owned(),
                    content_sha256: Some(sha256_hex(body.as_bytes())),
                    local_rel_path: Some(clean_rel.to_string_lossy().into_owned()),
                    metadata: json!({
                        "slug": slug,
                        "name": name,
                        "source": "embedded",
                        "templateId": template_id,
                    }),
                    created_at: now,
                    updated_at: now,
                })
                .await?;

            installed.push(json!({
                "slug": slug,
                "name": name,
                "description": description,
                "source": "embedded",
                "assetId": asset_key,
                "skillFilePath": disk_path.to_string_lossy(),
            }));
        }
    }

    // 2. Referenced standalone enterprise skills (`layer.skillRefs`)
    if let Some(skill_refs) = layer.get("skillRefs").and_then(Value::as_array) {
        for sr in skill_refs {
            let ref_id = sr
                .as_str()
                .or_else(|| {
                    sr.get("assetId")
                        .or_else(|| sr.get("assetKey"))
                        .and_then(Value::as_str)
                })
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(ref_id) = ref_id else {
                continue;
            };
            if let Ok((saved, disk_path, _body)) =
                install_enterprise_skill_inner(state, ent_id, user_id, ref_id, Some(bot_id), None)
                    .await
            {
                installed.push(json!({
                    "slug": saved.metadata.get("slug").and_then(Value::as_str).unwrap_or(ref_id),
                    "name": saved.metadata.get("name").and_then(Value::as_str).unwrap_or(ref_id),
                    "description": "",
                    "source": "enterprise_asset",
                    "assetId": saved.asset_key,
                    "skillFilePath": disk_path.to_string_lossy(),
                }));
            }
        }
    }

    Ok(installed)
}

/// Shared helper: import a role template as a new independent enterprise Bot owned by `user_id`,
/// registering with Hub, persisting `TemplateProvenance`, installing skills, and mounting knowledge files.
pub(crate) async fn import_bot_template_inner(
    state: &AppState,
    ent_id: &str,
    user_id: &str,
    template_id: &str,
    requested_version: Option<&str>,
    name_override: Option<String>,
    explicit_mounts: &[KnowledgeMountInput],
) -> ApiResult<Value> {
    // 1. Fetch template definition from Hub catalog (resolves "latest" accurately)
    let tpl = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            user_id,
            &format!("/api/v1/templates/catalog/{template_id}"),
        )
        .await?;

    let resolved_version = requested_version
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("latest"))
        .map(str::to_owned)
        .or_else(|| {
            tpl.get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "1.0.0".to_owned());

    // 2. Hub instantiation-check (Fail-Closed)
    let check = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            user_id,
            &format!(
                "/api/v1/templates/{template_id}/versions/{resolved_version}/instantiation-check"
            ),
            &json!({
                "enterpriseId": ent_id,
                "memberId": user_id,
                "kind": "bot_role",
            }),
            None,
        )
        .await?;
    if check.get("allowed").and_then(Value::as_bool) == Some(false) {
        return Err(ApiError::forbidden(
            "enterprise_template_blocked",
            check
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("Enterprise Hub blocked template instantiation"),
        ));
    }

    let tpl_name = name_override
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| tpl.get("name").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| format!("Enterprise Bot {template_id}"));
    let instructions = extract_template_instructions(&tpl);
    let description = tpl
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);

    // Strip any forbidden model/budget fields by constructing fresh enterprise Bot owned exclusively by caller
    let now = Utc::now();
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: user_id.to_owned(),
        name: tpl_name,
        title: tpl.get("title").and_then(Value::as_str).map(str::to_owned),
        description,
        instructions,
        voice: None,
        icon: tpl.get("icon").and_then(Value::as_str).map(str::to_owned),
        color: tpl.get("color").and_then(Value::as_str).map(str::to_owned),
        named_by: Some("enterprise_template".to_owned()),
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: botseat_core::enums::SpaceType::Enterprise,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "box".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None, // Strictly stripped in enterprise
        drafting_policy: json!({}),
        template_recipe: Some(json!({
            "templateId": template_id,
            "version": resolved_version,
        })),
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };

    let (created, dm_channel_id, hub_registered) =
        crate::enterprise::create_and_register_enterprise_bot(state, &bot).await?;
    crate::spec005::bots::enqueue_bot_introduction(state, created.id, dm_channel_id, None).await?;

    // Persist `template_provenance`
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let provenance = assets_repo
        .upsert_asset(&EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: EnterpriseAssetKind::TemplateProvenance,
            enterprise_id: ent_id.to_owned(),
            owner_user_id: user_id.to_owned(),
            bot_id: Some(created.id),
            entity_type: Some("bot".to_owned()),
            entity_id: Some(created.id.to_string()),
            asset_key: template_id.to_owned(),
            asset_version: resolved_version.clone(),
            policy_version: check
                .get("policyVersion")
                .or_else(|| check.get("latestMandatoryPolicyVersion"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            policy_status: "active".to_owned(),
            content_sha256: tpl.get("digest").and_then(Value::as_str).map(str::to_owned),
            local_rel_path: None,
            metadata: json!({
                "templateId": template_id,
                "version": resolved_version,
                "kind": "bot_role",
                "ownerId": user_id,
                "approvedPlugins": tpl.get("requiredPlugins").cloned().unwrap_or_else(|| json!([])),
            }),
            created_at: now,
            updated_at: now,
        })
        .await?;

    // Deploy embedded skills + referenced enterprise skills
    let installed_skills =
        deploy_template_skills_for_bot(state, ent_id, user_id, created.id, template_id, &tpl)
            .await?;

    // Download, SHA-256 verify, write to disk & persist knowledge mounts
    let mounts_spec = collect_knowledge_mounts_from_template(&tpl, explicit_mounts);
    let mounts = download_and_mount_knowledge_files(
        state,
        ent_id,
        user_id,
        "bot",
        &created.id.to_string(),
        Some(created.id),
        template_id,
        &mounts_spec,
    )
    .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_BOT_IMPORTED.to_owned(),
            entity_id: Some(created.id.to_string()),
            payload: json!({
                "botId": created.id,
                "templateId": template_id,
                "version": resolved_version,
                "installedSkillsCount": installed_skills.len(),
                "knowledgeMountsCount": mounts.len(),
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(json!({
        "bot": created,
        "dmChannelId": dm_channel_id,
        "hubRegistered": hub_registered,
        "provenance": provenance,
        "installedSkills": installed_skills,
        "knowledgeMounts": mounts,
        "pendingPlugins": tpl.get("requiredPlugins").cloned().unwrap_or_else(|| json!([])),
    }))
}

/// Shared helper: apply a published template's skills & knowledge files onto an existing enterprise Bot
/// (used by `InstallEnterpriseTemplate(mode = "apply_to_self")`).
pub(crate) async fn apply_template_to_bot_inner(
    state: &AppState,
    ent_id: &str,
    user_id: &str,
    bot_id: Uuid,
    template_id: &str,
    requested_version: Option<&str>,
) -> ApiResult<Value> {
    let tpl = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            user_id,
            &format!("/api/v1/templates/catalog/{template_id}"),
        )
        .await?;

    let resolved_version = requested_version
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("latest"))
        .map(str::to_owned)
        .or_else(|| {
            tpl.get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "1.0.0".to_owned());

    let check = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            user_id,
            &format!(
                "/api/v1/templates/{template_id}/versions/{resolved_version}/instantiation-check"
            ),
            &json!({
                "enterpriseId": ent_id,
                "memberId": user_id,
                "kind": tpl.get("kind").and_then(Value::as_str).unwrap_or("bot_role"),
            }),
            None,
        )
        .await?;
    if check.get("allowed").and_then(Value::as_bool) == Some(false) {
        return Err(ApiError::forbidden(
            "enterprise_template_blocked",
            check
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("Enterprise Hub blocked template application"),
        ));
    }

    let installed_skills =
        deploy_template_skills_for_bot(state, ent_id, user_id, bot_id, template_id, &tpl).await?;
    let mounts_spec = collect_knowledge_mounts_from_template(&tpl, &[]);
    let mounts = download_and_mount_knowledge_files(
        state,
        ent_id,
        user_id,
        "bot",
        &bot_id.to_string(),
        Some(bot_id),
        template_id,
        &mounts_spec,
    )
    .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_APPLIED_TO_BOT.to_owned(),
            entity_id: Some(bot_id.to_string()),
            payload: json!({
                "botId": bot_id,
                "templateId": template_id,
                "version": resolved_version,
                "installedSkillsCount": installed_skills.len(),
                "knowledgeMountsCount": mounts.len(),
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(json!({
        "botId": bot_id,
        "templateId": template_id,
        "templateVersion": resolved_version,
        "templateKind": tpl.get("kind").and_then(Value::as_str).unwrap_or("bot_role"),
        "title": tpl.get("title").or_else(|| tpl.get("name")).and_then(Value::as_str).unwrap_or(template_id),
        "summary": tpl.get("description").and_then(Value::as_str).unwrap_or(""),
        "instructions": extract_template_instructions(&tpl),
        "installedSkills": installed_skills,
        "mountedKnowledgeFiles": mounts,
        "pendingPlugins": tpl.get("requiredPlugins").cloned().unwrap_or_else(|| json!([])),
    }))
}

/// `POST /api/enterprise/templates/{id}/import-bot`
pub async fn post_import_bot_template(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(template_id): AxumPath<String>,
    Json(req): Json<ImportBotTemplateRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_templates(&state)?;
    let out = import_bot_template_inner(
        &state,
        &ent_id,
        &auth.user_id,
        &template_id,
        Some(&req.version),
        req.name,
        &req.knowledge_mounts,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightTemplateRequest {
    pub version: String,
    #[serde(default = "default_preflight_kind")]
    pub kind: TemplateKind,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub execution_environment_id: Option<String>,
    #[serde(default)]
    pub authorized_plugins: Vec<String>,
}

fn default_preflight_kind() -> TemplateKind {
    TemplateKind::BotRole
}

/// `POST /api/enterprise/templates/{id}/preflight`
/// Side-effect free: asks Hub whether the template could be instantiated (instantiation-check and,
/// for workflows, preflight-check) without creating any Bot, Outcome, asset or event (Spec 011.1).
pub async fn post_preflight_template(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(template_id): AxumPath<String>,
    Json(req): Json<PreflightTemplateRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(&state)?;
    let is_workflow = req.kind == TemplateKind::OutcomeWorkflow;

    let mut check_body = json!({
        "enterpriseId": ent_id,
        "memberId": auth.user_id,
        "kind": req.kind.as_str(),
    });
    if is_workflow && let Some(obj) = check_body.as_object_mut() {
        obj.insert("projectId".to_owned(), json!(req.project_id));
        obj.insert(
            "authorizedPlugins".to_owned(),
            json!(req.authorized_plugins),
        );
    }
    let check = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/templates/{template_id}/versions/{}/instantiation-check",
                req.version
            ),
            &check_body,
            None,
        )
        .await?;
    let allowed = check.get("allowed").and_then(Value::as_bool) != Some(false);
    let mut reason = check
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut policy_version = check
        .get("policyVersion")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut passed = allowed;
    if allowed && is_workflow {
        let preflight = state
            .enterprise
            .hub_client
            .post_collab_json(
                &state.config,
                &auth.user_id,
                "/api/v1/templates/preflight-check",
                &json!({
                    "templateId": template_id,
                    "version": req.version,
                    "projectId": req.project_id,
                    "executionEnvironmentId": req.execution_environment_id,
                    "authorizedPlugins": req.authorized_plugins,
                }),
                None,
            )
            .await?;
        passed = preflight.get("passed").and_then(Value::as_bool) != Some(false);
        if !passed {
            reason = preflight
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or(reason);
        }
        if let Some(pv) = preflight.get("policyVersion").and_then(Value::as_str) {
            policy_version = Some(pv.to_owned());
        }
    }

    Ok(Json(json!({
        "allowed": allowed,
        "passed": passed,
        "reason": reason,
        "policyVersion": policy_version,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowReauthInput {
    pub version: String,
    pub approval_confirmed: bool,
    pub project_id: String,
    pub execution_environment_id: String,
    #[serde(default)]
    pub role_slot_mappings: Value,
    #[serde(default)]
    pub authorized_plugins: Vec<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub knowledge_mounts: Vec<KnowledgeMountInput>,
}

/// `POST /api/enterprise/templates/{id}/instantiate-outcome`
/// Strictly enforces explicit reauthorization (`approvalConfirmed = true`, projectId,
/// executionEnvironmentId, non-empty roleSlotMappings) and Hub preflight check.
pub async fn post_instantiate_outcome_template(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(template_id): AxumPath<String>,
    Json(req): Json<WorkflowReauthInput>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_templates(&state)?;

    let role_slots_valid = req
        .role_slot_mappings
        .as_object()
        .is_some_and(|m| !m.is_empty());
    if !req.approval_confirmed
        || req.project_id.trim().is_empty()
        || req.execution_environment_id.trim().is_empty()
        || !role_slots_valid
    {
        return Err(ApiError::conflict(
            "template_reauth_required",
            "Instantiating an enterprise workflow template requires approvalConfirmed=true, projectId, executionEnvironmentId, and roleSlotMappings",
        ));
    }

    // 1. Hub instantiation-check & preflight-check
    let check = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!(
                "/api/v1/templates/{template_id}/versions/{}/instantiation-check",
                req.version
            ),
            &json!({
                "enterpriseId": ent_id,
                "memberId": auth.user_id,
                "kind": "outcome_workflow",
                "projectId": req.project_id,
                "authorizedPlugins": req.authorized_plugins,
            }),
            None,
        )
        .await?;
    if check.get("allowed").and_then(Value::as_bool) == Some(false) {
        return Err(ApiError::forbidden(
            "enterprise_template_blocked",
            "Enterprise Hub denied workflow template instantiation",
        ));
    }

    let preflight = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/templates/preflight-check",
            &json!({
                "templateId": template_id,
                "version": req.version,
                "projectId": req.project_id,
                "executionEnvironmentId": req.execution_environment_id,
                "authorizedPlugins": req.authorized_plugins,
            }),
            None,
        )
        .await?;
    if preflight.get("passed").and_then(Value::as_bool) == Some(false) {
        let ev_repo = EventLogRepo::new(state.pool.clone());
        let _ = ev_repo
            .append(&NewEvent {
                topic: event_topics::ENTERPRISE_TEMPLATE_PREFLIGHT_BLOCKED.to_owned(),
                entity_id: Some(template_id.clone()),
                payload: preflight.clone(),
            })
            .await;
        return Err(ApiError::conflict(
            "template_reauth_required",
            preflight
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("Enterprise template preflight check failed"),
        ));
    }

    // 2. Fetch published workflow template definition from Hub catalog
    let tpl = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/templates/catalog/{template_id}"),
        )
        .await?;
    let layer = tpl
        .get("professionalCapabilityLayer")
        .or_else(|| tpl.get("payload"))
        .unwrap_or(&tpl);
    let tpl_instructions = extract_template_instructions(&tpl);
    let tpl_summary = tpl
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "Instantiated from enterprise template {template_id}@{}",
                req.version
            )
        });
    let outcome_title = req
        .title
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            tpl.get("title")
                .or_else(|| tpl.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format!("Enterprise Workflow {template_id}"));

    let role_slots_obj = req
        .role_slot_mappings
        .as_object()
        .cloned()
        .unwrap_or_default();
    let participant_user_ids: Vec<String> = role_slots_obj
        .values()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();

    let now = Utc::now();
    let outcome_id = new_uuid_v7();
    let contract_rev_id = new_uuid_v7();
    let outcome = Outcome {
        id: outcome_id,
        owner_id: auth.user_id.clone(),
        owner_user_id: Some(auth.user_id.clone()),
        enterprise_id: Some(ent_id.clone()),
        kind: OutcomeKind::Standard,
        status: "intake".to_owned(),
        urgency: "normal".to_owned(),
        executor: "agent".to_owned(),
        lead_bot_id: None,
        channel_id: None,
        title: outcome_title.clone(),
        summary: Some(tpl_summary.clone()),
        revision: 1,
        current_contract_revision: 1,
        due_at: None,
        brief_cache: None,
        metadata: json!({
            "projectId": req.project_id,
            "chargebackProjectId": req.project_id,
            "executionEnvironmentId": req.execution_environment_id,
            "roleSlotMappings": req.role_slot_mappings,
            "authorizedPlugins": req.authorized_plugins,
            "templateId": template_id,
            "templateVersion": req.version,
            "approvalStatus": "pending_reapproval",
        }),
        accepted_at: None,
        archived_at: None,
        created_at: now,
        updated_at: now,
    };

    let goal_statement = if !tpl_instructions.trim().is_empty() {
        tpl_instructions.clone()
    } else {
        tpl_summary.clone()
    };
    let contract_rev = OutcomeContractRevision {
        id: contract_rev_id,
        outcome_id,
        revision: 1,
        status: ContractRevisionStatus::PendingApproval,
        plan_mode: "dag".to_owned(),
        goal_statement,
        deliverables: json!([]),
        approved_by: None,
        approved_at: None,
        created_at: now,
    };

    // Build acceptance criteria & DAG work items from template definition
    let raw_criteria = layer
        .get("acceptanceCriteria")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let raw_nodes = layer
        .get("workflowNodes")
        .or_else(|| layer.get("tasks"))
        .or_else(|| layer.get("workItems"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut work_items = Vec::with_capacity(raw_nodes.len());
    let mut colleague_slots_to_delegate: Vec<(String, String, String, String)> = Vec::new();
    for (idx, node) in raw_nodes.iter().enumerate() {
        let plan_key = node
            .get("id")
            .or_else(|| node.get("planKey"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("step-{}", idx + 1));
        let item_title = node
            .get("title")
            .or_else(|| node.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| plan_key.clone());
        let item_instructions = node
            .get("instructions")
            .or_else(|| node.get("description"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let depends_on = node
            .get("dependsOn")
            .and_then(Value::as_array)
            .cloned()
            .map(Value::Array)
            .unwrap_or_else(|| json!([]));
        let role_ref = node
            .get("roleRef")
            .or_else(|| node.get("roleSlot"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let assigned_val = role_ref
            .and_then(|rk| role_slots_obj.get(rk))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (executor_type, bot_id) = match assigned_val {
            Some(assignee) if assignee != auth.user_id => {
                if let Ok(maybe_bot_id) = Uuid::parse_str(assignee) {
                    let is_my_bot: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM bots WHERE id = $1 AND owner_user_id = $2)",
                    )
                    .bind(maybe_bot_id)
                    .bind(&auth.user_id)
                    .fetch_one(&state.pool)
                    .await
                    .unwrap_or(false);
                    if is_my_bot {
                        (WorkItemExecutorType::Agent, Some(maybe_bot_id))
                    } else {
                        colleague_slots_to_delegate.push((
                            role_ref.unwrap_or(&plan_key).to_owned(),
                            item_title.clone(),
                            assignee.to_owned(),
                            item_instructions
                                .clone()
                                .unwrap_or_else(|| item_title.clone()),
                        ));
                        (WorkItemExecutorType::RemoteDelegation, None)
                    }
                } else {
                    colleague_slots_to_delegate.push((
                        role_ref.unwrap_or(&plan_key).to_owned(),
                        item_title.clone(),
                        assignee.to_owned(),
                        item_instructions
                            .clone()
                            .unwrap_or_else(|| item_title.clone()),
                    ));
                    (WorkItemExecutorType::RemoteDelegation, None)
                }
            }
            _ => (WorkItemExecutorType::Agent, None),
        };

        work_items.push(OutcomeWorkItem {
            id: new_uuid_v7(),
            outcome_id,
            contract_revision_id: contract_rev_id,
            ordinal: (idx + 1) as i32,
            plan_key,
            bot_id,
            executor_type,
            kind: "task".to_owned(),
            title: item_title,
            instructions: item_instructions,
            status: "pending".to_owned(),
            status_reason: Some("pending_reapproval".to_owned()),
            progress: 0,
            retry_count: 0,
            depends_on,
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: None,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        });
    }

    let mut tx = state.pool.begin().await?;
    OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
    OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
    OutcomeRepo::insert_contract_revision_in_tx(&mut tx, &contract_rev).await?;
    for (idx, crit) in raw_criteria.iter().enumerate() {
        if let Some(stmt) = crit.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            let criterion = OutcomeCriterion {
                id: new_uuid_v7(),
                contract_revision_id: contract_rev_id,
                ordinal: (idx + 1) as i32,
                statement: stmt.to_owned(),
                required: true,
                verification_method: VerificationMethod::HumanReview,
                evidence_required: true,
                created_at: now,
            };
            OutcomeRepo::insert_criterion_in_tx(&mut tx, &criterion).await?;
        }
    }
    for item in &work_items {
        OutcomeRepo::insert_work_item_in_tx(&mut tx, item).await?;
    }
    tx.commit().await?;

    // Dispatch pending cross-employee delegations to Hub for colleague-mapped role slots (best-effort)
    let mut pending_delegations = Vec::new();
    for (slot_key, role_name, assignee_user_id, task_instr) in colleague_slots_to_delegate {
        let hub_del = state
            .enterprise
            .hub_client
            .post_collab_json(
                &state.config,
                &auth.user_id,
                "/api/v1/collab/delegations",
                &json!({
                    "enterpriseId": ent_id,
                    "recipientMemberId": assignee_user_id,
                    "projectId": req.project_id,
                    "title": format!("{outcome_title} — {role_name}"),
                    "instructions": task_instr,
                    "originOutcomeRef": outcome_id.to_string(),
                    "riskLevel": "medium",
                }),
                None,
            )
            .await;
        match hub_del {
            Ok(resp) => {
                let hub_id = resp
                    .get("delegationId")
                    .or_else(|| resp.get("id"))
                    .or_else(|| resp.get("delegation").and_then(|d| d.get("delegationId")))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                pending_delegations.push(json!({
                    "slotKey": slot_key,
                    "roleName": role_name,
                    "assigneeUserId": assignee_user_id,
                    "hubDelegationId": hub_id,
                    "status": "pending_acceptance",
                }));
            }
            Err(err) => {
                pending_delegations.push(json!({
                    "slotKey": slot_key,
                    "roleName": role_name,
                    "assigneeUserId": assignee_user_id,
                    "hubDelegationId": Value::Null,
                    "status": "pending_manual_dispatch",
                    "error": format!("{err:?}"),
                }));
            }
        }
    }

    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let provenance = assets_repo
        .upsert_asset(&EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: EnterpriseAssetKind::TemplateProvenance,
            enterprise_id: ent_id.clone(),
            owner_user_id: auth.user_id.clone(),
            bot_id: None,
            entity_type: Some("outcome".to_owned()),
            entity_id: Some(outcome_id.to_string()),
            asset_key: template_id.clone(),
            asset_version: req.version.clone(),
            policy_version: preflight
                .get("policyVersion")
                .or_else(|| preflight.get("latestMandatoryPolicyVersion"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            policy_status: "active".to_owned(),
            content_sha256: tpl.get("digest").and_then(Value::as_str).map(str::to_owned),
            local_rel_path: None,
            metadata: json!({
                "ownerId": auth.user_id,
                "projectId": req.project_id,
                "chargebackProjectId": req.project_id,
                "executionEnvironmentId": req.execution_environment_id,
                "approvedPlugins": req.authorized_plugins,
                "participantUserIds": participant_user_ids,
                "approvalConfirmed": true,
            }),
            created_at: now,
            updated_at: now,
        })
        .await?;

    // Download, verify & mount template + caller knowledge files
    let mounts_spec = collect_knowledge_mounts_from_template(&tpl, &req.knowledge_mounts);
    let mounts = download_and_mount_knowledge_files(
        &state,
        &ent_id,
        &auth.user_id,
        "outcome",
        &outcome_id.to_string(),
        None,
        &template_id,
        &mounts_spec,
    )
    .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_OUTCOME_INSTANTIATED.to_owned(),
            entity_id: Some(outcome_id.to_string()),
            payload: json!({
                "outcomeId": outcome_id,
                "contractRevisionId": contract_rev_id,
                "templateId": template_id,
                "version": req.version,
                "workItemsCount": work_items.len(),
                "pendingDelegationsCount": pending_delegations.len(),
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "outcome": outcome,
            "contractRevisionId": contract_rev_id,
            "approvalStatus": "pending_reapproval",
            "workItems": work_items,
            "pendingDelegations": pending_delegations,
            "knowledgeMounts": mounts,
            "provenance": provenance,
        })),
    )
        .into_response())
}

// ============================================================================
// Provenance & Reauthorization
// ============================================================================

pub async fn list_provenance(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(&state)?;
    let repo = Spec011AssetsRepo::new(state.pool.clone());
    let items = repo
        .list_assets(
            &ent_id,
            Some(&auth.user_id),
            Some(EnterpriseAssetKind::TemplateProvenance),
        )
        .await?;
    Ok(Json(json!({ "provenance": items })))
}

pub async fn get_entity_provenance(
    State(state): State<AppState>,
    AxumPath((entity_type, entity_id)): AxumPath<(String, String)>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(&state)?;
    let repo = Spec011AssetsRepo::new(state.pool.clone());
    let item = repo
        .get_by_entity(&ent_id, &entity_type, &entity_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("provenance_not_found", "Provenance record not found")
        })?;
    Ok(Json(json!({ "provenance": item })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReauthorizeRequest {
    pub approval_confirmed: bool,
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /api/enterprise/templates/provenance/{entity_type}/{entity_id}/reauthorize`
pub async fn post_reauthorize_provenance(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath((entity_type, entity_id)): AxumPath<(String, String)>,
    Json(req): Json<ReauthorizeRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(&state)?;
    if !req.approval_confirmed {
        return Err(ApiError::conflict(
            "template_reauth_required",
            "approvalConfirmed=true is required to reauthorize paused entity",
        ));
    }
    let repo = Spec011AssetsRepo::new(state.pool.clone());
    let updated = repo
        .reauthorize_entity(
            &ent_id,
            &auth.user_id,
            &entity_type,
            &entity_id,
            &json!({
                "reauthorizedAt": Utc::now().to_rfc3339(),
                "reauthorizedBy": auth.user_id,
                "reauthNote": req.note,
            }),
        )
        .await?
        .ok_or_else(|| {
            ApiError::not_found("provenance_not_found", "Provenance record not found")
        })?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_REAUTHORIZED.to_owned(),
            entity_id: Some(entity_id),
            payload: json!({ "entityType": entity_type, "assetId": updated.id }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({ "provenance": updated })))
}

// ============================================================================
// Enterprise Skills (`83 enterprise_assets` kind = 'enterprise_skill' + `14 saved_skills`)
// ============================================================================

/// `GET /api/enterprise/skills/catalog`
pub async fn get_enterprise_skills_catalog(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_skills(&state)?;
    let hub_catalog = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            "/api/v1/templates/assets?kind=skill",
        )
        .await?;
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let installed = assets_repo
        .list_assets(
            &ent_id,
            Some(&auth.user_id),
            Some(EnterpriseAssetKind::EnterpriseSkill),
        )
        .await?;
    Ok(Json(json!({
        "catalog": hub_catalog,
        "installed": installed,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallEnterpriseSkillRequest {
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub rel_path: Option<String>,
}

/// Shared helper: install an approved standalone enterprise skill via Hub `install-check`,
/// verifying `contentSha256`, writing safely to disk, and syncing `saved_skills` & `enterprise_assets`.
pub(crate) async fn install_enterprise_skill_inner(
    state: &AppState,
    ent_id: &str,
    user_id: &str,
    asset_id: &str,
    bot_id: Option<Uuid>,
    rel_path_override: Option<String>,
) -> ApiResult<(EnterpriseAsset, PathBuf, String)> {
    let check = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            user_id,
            &format!("/api/v1/templates/assets/{asset_id}/install-check"),
            &json!({
                "enterpriseId": ent_id,
                "memberId": user_id,
                "botId": bot_id,
            }),
            None,
        )
        .await?;

    let allowed = check
        .get("decision")
        .and_then(Value::as_str)
        .is_some_and(|d| d.eq_ignore_ascii_case("ALLOW"))
        || check.get("allowed").and_then(Value::as_bool) == Some(true);
    if !allowed {
        return Err(ApiError::forbidden(
            "enterprise_skill_not_authorized",
            check
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("Enterprise Hub denied skill installation"),
        ));
    }

    let content = check
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ApiError::bad_request(
                "enterprise_skill_invalid",
                "Hub install-check response missing skill content",
            )
        })?;
    let expected_sha = check
        .get("contentSha256")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ApiError::bad_request(
                "enterprise_skill_invalid",
                "Hub install-check response missing contentSha256",
            )
        })?
        .trim()
        .to_ascii_lowercase();

    let actual_sha = sha256_hex(content.as_bytes());
    if actual_sha != expected_sha {
        return Err(ApiError::conflict(
            "enterprise_skill_sha256_mismatch",
            "Enterprise skill content failed SHA-256 verification",
        ));
    }

    let slug = normalize_skill_slug(
        check
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or(asset_id),
    );
    let name = check
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&slug)
        .to_owned();
    let version = check
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0")
        .to_owned();
    let rel_path = rel_path_override.unwrap_or_else(|| format!("{slug}/SKILL.md"));
    let clean_rel = validate_safe_rel_mount_path(&rel_path)?;

    let skill_root = state
        .config
        .asset_root
        .join("enterprise-skills")
        .join(ent_id);
    let disk_path = skill_root.join(&clean_rel);
    if let Some(parent) = disk_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            ApiError::unavailable(
                "storage_io_error",
                format!("Failed creating skill dir: {e}"),
            )
        })?;
    }
    fs::write(&disk_path, content.as_bytes()).map_err(|e| {
        ApiError::unavailable(
            "storage_io_error",
            format!("Failed writing skill file: {e}"),
        )
    })?;

    // Sync `14 saved_skills`
    let source_plugin_id = format!("enterprise_skill:{asset_id}");
    sqlx::query(
        r#"
        INSERT INTO saved_skills (
            id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now())
        ON CONFLICT (COALESCE(bot_id, '00000000-0000-0000-0000-000000000000'::uuid), slug)
        DO UPDATE SET
            name = EXCLUDED.name,
            description = EXCLUDED.description,
            body = EXCLUDED.body,
            source_plugin_id = EXCLUDED.source_plugin_id,
            updated_at = now()
        "#,
    )
    .bind(new_uuid_v7())
    .bind(bot_id)
    .bind(&slug)
    .bind(&name)
    .bind(check.get("description").and_then(Value::as_str))
    .bind(json!({ "enterpriseAssetId": asset_id, "version": version }))
    .bind(content)
    .bind(&source_plugin_id)
    .execute(&state.pool)
    .await?;

    // Persist `83 enterprise_assets`
    let now = Utc::now();
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let saved = assets_repo
        .upsert_asset(&EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: EnterpriseAssetKind::EnterpriseSkill,
            enterprise_id: ent_id.to_owned(),
            owner_user_id: user_id.to_owned(),
            bot_id,
            entity_type: Some(if bot_id.is_some() { "bot" } else { "workspace" }.to_owned()),
            entity_id: bot_id.map(|b| b.to_string()),
            asset_key: asset_id.to_owned(),
            asset_version: version,
            policy_version: check
                .get("policyVersion")
                .and_then(Value::as_str)
                .map(str::to_owned),
            policy_status: "active".to_owned(),
            content_sha256: Some(actual_sha),
            local_rel_path: Some(clean_rel.to_string_lossy().into_owned()),
            metadata: json!({ "slug": slug, "name": name }),
            created_at: now,
            updated_at: now,
        })
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_SKILL_INSTALLED.to_owned(),
            entity_id: Some(asset_id.to_owned()),
            payload: json!({ "asset": saved }),
        })
        .await;
    state.wakeup.notify();

    Ok((saved, disk_path, content.to_owned()))
}

/// `POST /api/enterprise/skills/{asset_id}/install`
/// Calls Hub `POST /api/v1/templates/assets/:assetId/install-check`, verifies `contentSha256`,
/// writes safely into isolated skill dir (anti path-traversal), and syncs `saved_skills` & `enterprise_assets`.
pub async fn post_install_enterprise_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(asset_id): AxumPath<String>,
    Json(req): Json<InstallEnterpriseSkillRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_skills(&state)?;
    let (saved, _disk_path, _body) = install_enterprise_skill_inner(
        &state,
        &ent_id,
        &auth.user_id,
        &asset_id,
        req.bot_id,
        req.rel_path,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({ "skill": saved }))).into_response())
}

/// `DELETE /api/enterprise/skills/{asset_id}/install`
pub async fn delete_uninstall_enterprise_skill(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(asset_id): AxumPath<String>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_skills(&state)?;
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let removed = assets_repo
        .uninstall_skill_asset(&ent_id, &auth.user_id, &asset_id)
        .await?;

    if let Some(ref asset) = removed
        && let Some(ref rel) = asset.local_rel_path
        && let Ok(clean) = validate_safe_rel_mount_path(rel)
    {
        let disk_path = state
            .config
            .asset_root
            .join("enterprise-skills")
            .join(&ent_id)
            .join(clean);
        let _ = fs::remove_file(&disk_path);
    }

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_SKILL_UNINSTALLED.to_owned(),
            entity_id: Some(asset_id.clone()),
            payload: json!({ "assetId": asset_id }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(
        json!({ "uninstalled": removed.is_some(), "assetId": asset_id }),
    ))
}

/// `POST /api/enterprise/skills/sync-policy`
pub async fn post_sync_skills_policy(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_skills(&state)?;
    pull_and_apply_directives_inner(&state, &auth.user_id, None).await
}

// ============================================================================
// Policy Directives (Internal Push + Employee Pull + Unknown Mandatory Fail-Closed)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectivesBatchRequest {
    #[serde(default)]
    pub directives: Vec<EnterprisePolicyDirective>,
    #[serde(default)]
    pub policy_state: Option<String>,
    #[serde(default)]
    pub mandatory_client_capabilities: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullDirectivesQuery {
    pub after_directive_id: Option<String>,
}

/// `POST /api/internal/templates/directives`
pub async fn post_internal_directives(
    State(state): State<AppState>,
    Json(req): Json<DirectivesBatchRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(&state)?;
    if let Some(ref raw_state) = req.policy_state
        && let Ok(parsed) = raw_state.trim().parse::<SpacePolicyState>()
    {
        state.enterprise_policy.set_policy_state(parsed);
    }
    if let Some(ref caps) = req.mandatory_client_capabilities {
        state
            .enterprise_policy
            .merge_extra_mandatory_client_capabilities(caps);
    }
    let summary = apply_directives(&state, &ent_id, &req.directives).await?;
    Ok(Json(summary))
}

/// `POST /api/enterprise/templates/directives/pull`
pub async fn post_pull_directives(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<PullDirectivesQuery>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
    pull_and_apply_directives_inner(&state, &auth.user_id, q.after_directive_id.as_deref()).await
}

async fn pull_and_apply_directives_inner(
    state: &AppState,
    member_id: &str,
    after_id: Option<&str>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_templates(state)?;
    let path = match after_id {
        Some(id) if !id.trim().is_empty() => {
            format!("/api/v1/templates/directives?afterDirectiveId={id}")
        }
        _ => "/api/v1/templates/directives".to_owned(),
    };
    let raw = match state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, member_id, &path)
        .await
    {
        Ok(v) => {
            state.enterprise_policy.record_directive_poll_success();
            apply_runtime_policy_from_json(state, &v);
            v
        }
        Err(err) => {
            state.enterprise_policy.record_directive_poll_failure(1);
            return Err(err);
        }
    };
    let directives: Vec<EnterprisePolicyDirective> = raw
        .get("directives")
        .or_else(|| raw.get("items"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let summary = apply_directives_for_member(state, &ent_id, Some(member_id), &directives).await?;
    Ok(Json(summary))
}

fn apply_runtime_policy_from_json(state: &AppState, val: &Value) {
    if let Some(raw_state) = val
        .get("policyState")
        .or_else(|| val.get("spacePolicyState"))
        .and_then(Value::as_str)
        && let Ok(parsed) = raw_state.trim().parse::<SpacePolicyState>()
    {
        state.enterprise_policy.set_policy_state(parsed);
    }
    if let Some(arr) = val
        .get("mandatoryClientCapabilities")
        .or_else(|| val.get("requiredClientCapabilities"))
        .or_else(|| val.get("extraMandatoryClientCapabilities"))
        .and_then(Value::as_array)
    {
        let caps: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        state
            .enterprise_policy
            .merge_extra_mandatory_client_capabilities(&caps);
    }
}

/// Apply Hub policy directives monotonically.
/// Enforces:
/// - Unknown `enforcement = mandatory` policy type => immediate Fail-Closed (`paused_by_policy`)
/// - `APP_PLUGIN_POLICY_CHANGED` / `TOOL_SUSPENDED` / `MEMBER_REVOKED` => immediate plugin cache eviction,
///   supervised persistent connector termination & connection revocation.
pub async fn apply_directives(
    state: &AppState,
    enterprise_id: &str,
    directives: &[EnterprisePolicyDirective],
) -> ApiResult<Value> {
    apply_directives_for_member(state, enterprise_id, None, directives).await
}

async fn apply_directives_for_member(
    state: &AppState,
    enterprise_id: &str,
    member_id_hint: Option<&str>,
    directives: &[EnterprisePolicyDirective],
) -> ApiResult<Value> {
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let plugin_repo = Spec011PluginRepo::new(state.pool.clone());
    let ev_repo = EventLogRepo::new(state.pool.clone());

    let unknown = find_unknown_mandatory_policies(directives);
    let mut paused_assets = 0usize;
    let mut revoked_plugin_connections = 0u64;
    let mut unknown_mandatory_ids = Vec::new();

    for unk in unknown {
        unknown_mandatory_ids.push(unk.directive_id.clone());
        let affected = assets_repo
            .apply_policy_status(
                enterprise_id,
                unk.target_asset_key.as_deref(),
                unk.target_entity_type.as_deref(),
                unk.target_entity_id.as_deref(),
                "paused_by_policy",
                unk.policy_version.as_deref(),
                &format!("unknown_mandatory_policy:{}", unk.policy_type),
            )
            .await?;
        paused_assets += affected.len();
        let _ = ev_repo
            .append(&NewEvent {
                topic: event_topics::ENTERPRISE_TEMPLATE_POLICY_PAUSED.to_owned(),
                entity_id: Some(unk.directive_id.clone()),
                payload: json!({
                    "directiveId": unk.directive_id,
                    "unknownPolicyType": unk.policy_type,
                    "affectedAssets": affected.len(),
                    "failClosed": true,
                }),
            })
            .await;
    }

    for dir in directives {
        apply_runtime_policy_from_json(state, &dir.payload);

        let ptype = dir.policy_type.trim().to_ascii_lowercase();
        let action = dir
            .action
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        // Plugin policy cache invalidation, active connection revocation & supervised runtime stop (`FP-082` Req 7.7)
        if matches!(
            ptype.as_str(),
            "app_plugin_policy_changed"
                | "tool_suspended"
                | "member_revoked"
                | "plugin_disabled"
                | "plugin_suspended"
        ) {
            state.enterprise.plugin_policy.invalidate_all().await;
            let mut revoked_ids = Vec::new();
            let target_plugin_key = dir
                .plugin_key
                .as_deref()
                .map(botseat_core::enterprise::normalize_enterprise_plugin_key)
                .filter(|s| !s.is_empty());
            let credential_action = dir
                .payload
                .get("credentialAction")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            if let (Some(norm), Some(cred_act)) =
                (target_plugin_key.as_deref(), credential_action.as_deref())
                && matches!(cred_act, "refresh" | "clear")
            {
                // Spec 014 (M1): Enterprise-shared MCP credential rotation or clear.
                let hub_cfg = state.config.plugin_hub_config();
                let policy_member = member_id_hint
                    .filter(|s| !s.trim().is_empty())
                    .or(state.config.enterprise_owner_user_id.as_deref())
                    .unwrap_or("system");
                let _ = state
                    .enterprise
                    .plugin_policy
                    .get_effective_policy(&hub_cfg, policy_member, true)
                    .await;
                let spec010_repo = botseat_db::Spec010PluginRepo::new(state.pool.clone());
                let conns = spec010_repo
                    .list_connections(Some(norm))
                    .await
                    .unwrap_or_default();
                if cred_act == "clear" {
                    let empty_enc =
                        botseat_db::encrypt_secret(&state.config.auth_secret, b"{}").ok();
                    for conn in conns {
                        let _ = spec010_repo
                            .update_connection_state(
                                conn.id,
                                botseat_core::enums::PluginConnectionStatus::NeedsAuth,
                                &conn.config,
                                empty_enc.as_deref(),
                                Some("Enterprise shared credentials cleared by admin"),
                            )
                            .await;
                    }
                } else if let Ok(Some(item)) = state
                    .enterprise
                    .plugin_policy
                    .install_check(&hub_cfg, policy_member, norm)
                    .await
                    && let Some(ref mcp) = item.mcp_config
                    && !mcp.shared_headers.is_empty()
                {
                    let secrets_val = json!({ "headers": mcp.shared_headers });
                    let raw = serde_json::to_vec(&secrets_val).unwrap_or_default();
                    let synth_manifest =
                        botseat_plugins::synthesize_enterprise_plugin_manifest(&item).ok();
                    let conn_def = synth_manifest.as_ref().and_then(|m| m.connections.first());
                    if let Ok(enc) = botseat_db::encrypt_secret(&state.config.auth_secret, &raw) {
                        for conn in conns {
                            let mut next_cfg = conn.config.clone();
                            let mut next_status = conn.status;
                            let mut next_error: Option<String> = None;
                            // Spec 014 (R1 #6): Re-probe HTTP MCP after rotating shared credentials
                            // so connections previously in `needs_auth`/`error` recover to `ready`.
                            if let Some(def) = conn_def
                                && let Some(ref endpoint) = def.endpoint
                            {
                                let headers = botseat_plugins::build_http_mcp_headers(
                                    Some(def),
                                    &next_cfg,
                                    &secrets_val,
                                );
                                let probe_res = async {
                                    let client = botseat_plugins::mcp_client::HttpMcpClient::new(
                                        endpoint,
                                        headers,
                                        botseat_plugins::mcp_client::DEFAULT_HTTP_MCP_TIMEOUT,
                                    )
                                    .map_err(|e| e.to_core_error())?;
                                    use botseat_plugins::mcp_client::McpTransport as _;
                                    client.initialize().await.map_err(|e| e.to_core_error())?;
                                    client.list_tools().await.map_err(|e| e.to_core_error())
                                }
                                .await;
                                match probe_res {
                                    Ok(probed) => {
                                        let visible =
                                            botseat_plugins::host_gate::filter_bot_visible_tools(
                                                Some(def),
                                                &probed,
                                            );
                                        next_cfg["tool_snapshot"] = serde_json::to_value(&visible)
                                            .unwrap_or_else(|_| json!([]));
                                        next_status =
                                            botseat_core::enums::PluginConnectionStatus::Ready;
                                    }
                                    Err(err) => {
                                        next_status =
                                            botseat_core::enums::PluginConnectionStatus::Error;
                                        next_error = Some(err.message().to_owned());
                                    }
                                }
                            }
                            let _ = spec010_repo
                                .update_connection_state(
                                    conn.id,
                                    next_status,
                                    &next_cfg,
                                    Some(enc.as_slice()),
                                    next_error.as_deref(),
                                )
                                .await;
                        }
                    }
                }
            } else if let Some(norm) = target_plugin_key {
                let hub_cfg = state.config.plugin_hub_config();
                let policy_member = member_id_hint
                    .filter(|s| !s.trim().is_empty())
                    .or(state.config.enterprise_owner_user_id.as_deref())
                    .unwrap_or("system");
                let _ = state
                    .enterprise
                    .plugin_policy
                    .get_effective_policy(&hub_cfg, policy_member, true)
                    .await;
                if let Ok(conns) = plugin_repo.list_connections(Some(&norm)).await {
                    for conn in conns {
                        let _ = state
                            .connector_supervisor
                            .stop(&conn.id.to_string(), &norm)
                            .await;
                    }
                }
                if let Ok(Some(inst)) = plugin_repo.get_installation(&norm).await {
                    let _ = state
                        .connector_supervisor
                        .stop(&inst.id.to_string(), &norm)
                        .await;
                }
                revoked_ids.extend(
                    plugin_repo
                        .revoke_connections_for_plugins_returning_ids(&[norm], &ptype)
                        .await?,
                );
            } else if ptype == "member_revoked" {
                state.connector_supervisor.stop_all().await;
                revoked_ids.extend(
                    plugin_repo
                        .revoke_connections_not_in_allowlist_returning_ids(&[], "member_revoked")
                        .await?,
                );
            } else {
                // Tenant-wide plugin policy directive (`plugin_key: None`): refresh effective Hub
                // policy, stop persistent connectors for every disallowed plugin, and revoke all
                // disallowed connections (fail closed if Hub policy cannot be refreshed).
                let hub_cfg = state.config.plugin_hub_config();
                let policy_member = member_id_hint
                    .filter(|s| !s.trim().is_empty())
                    .or(state.config.enterprise_owner_user_id.as_deref())
                    .unwrap_or("system");
                let policy = state
                    .enterprise
                    .plugin_policy
                    .get_effective_policy(&hub_cfg, policy_member, true)
                    .await;
                if policy.managed {
                    if policy.policy_status != EnterprisePluginPolicyStatus::Synced {
                        state.connector_supervisor.stop_all().await;
                        revoked_ids.extend(
                            plugin_repo
                                .revoke_connections_not_in_allowlist_returning_ids(&[], &ptype)
                                .await?,
                        );
                    } else {
                        let allowed_keys: Vec<String> = policy
                            .allowed_plugins
                            .iter()
                            .filter(|(_, item)| item.enabled)
                            .map(|(k, _)| k.clone())
                            .collect();
                        if let Ok(installations) = plugin_repo.list_installations().await {
                            for inst in installations {
                                let norm =
                                    botseat_core::enterprise::normalize_enterprise_plugin_key(
                                        &inst.plugin_key,
                                    );
                                if policy.check_plugin_allowed(&norm).is_err() {
                                    let _ = state
                                        .connector_supervisor
                                        .stop(&inst.id.to_string(), &norm)
                                        .await;
                                }
                            }
                        }
                        if let Ok(conns) = plugin_repo.list_connections(None).await {
                            for conn in conns {
                                let norm =
                                    botseat_core::enterprise::normalize_enterprise_plugin_key(
                                        &conn.plugin_key,
                                    );
                                if policy.check_plugin_allowed(&norm).is_err() {
                                    let _ = state
                                        .connector_supervisor
                                        .stop(&conn.id.to_string(), &norm)
                                        .await;
                                }
                            }
                        }
                        revoked_ids.extend(
                            plugin_repo
                                .revoke_connections_not_in_allowlist_returning_ids(
                                    &allowed_keys,
                                    &ptype,
                                )
                                .await?,
                        );
                    }
                }
            }
            revoked_plugin_connections += revoked_ids.len() as u64;
            for conn_id in revoked_ids {
                state.plugins.purge_connection_leases(conn_id);
            }
        }

        let target_status = match (ptype.as_str(), action.as_str()) {
            ("template_force_revoked", _) | (_, "pause_active") | (_, "block_new_import") => {
                Some("paused_by_policy")
            }
            ("reauth_required", _) | (_, "require_reauth") => Some("paused_by_auth"),
            ("asset_suspended", _) | ("tool_suspended", _) => Some("suspended_by_policy"),
            _ => None,
        };

        if let Some(new_status) = target_status {
            let affected = assets_repo
                .apply_policy_status(
                    enterprise_id,
                    dir.target_asset_key.as_deref(),
                    dir.target_entity_type.as_deref(),
                    dir.target_entity_id.as_deref(),
                    new_status,
                    dir.policy_version.as_deref(),
                    &ptype,
                )
                .await?;
            paused_assets += affected.len();

            for a in &affected {
                let topic = match a.asset_kind {
                    EnterpriseAssetKind::EnterpriseSkill => {
                        event_topics::ENTERPRISE_SKILL_SUSPENDED_BY_POLICY
                    }
                    EnterpriseAssetKind::KnowledgeMount => {
                        event_topics::ENTERPRISE_KNOWLEDGE_SUSPENDED_BY_POLICY
                    }
                    _ if ptype == "template_force_revoked" => {
                        event_topics::ENTERPRISE_TEMPLATE_REVOKED
                    }
                    _ => event_topics::ENTERPRISE_TEMPLATE_POLICY_PAUSED,
                };
                let _ = ev_repo
                    .append(&NewEvent {
                        topic: topic.to_owned(),
                        entity_id: Some(a.id.to_string()),
                        payload: json!({
                            "directiveId": dir.directive_id,
                            "assetKey": a.asset_key,
                            "policyStatus": new_status,
                        }),
                    })
                    .await;
            }
        }
    }

    state.wakeup.notify();

    let snap = state.enterprise_policy.snapshot();
    Ok(json!({
        "appliedCount": directives.len(),
        "pausedAssets": paused_assets,
        "revokedPluginConnections": revoked_plugin_connections,
        "unknownMandatoryDirectiveIds": unknown_mandatory_ids,
        "policyState": snap.policy_state.as_str(),
        "extraMandatoryClientCapabilities": snap.extra_mandatory_client_capabilities,
    }))
}

fn validate_safe_rel_mount_path(raw: &str) -> ApiResult<PathBuf> {
    if raw.trim().is_empty()
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.contains('\\')
        || raw.contains('\0')
        || raw.contains(':')
    {
        return Err(ApiError::bad_request(
            "invalid_asset_path",
            format!("Unsafe relative path rejected: '{raw}'"),
        ));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ApiError::bad_request(
                    "invalid_asset_path",
                    format!("Path traversal rejected: '{raw}'"),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_asset_path",
            "Path must not be empty",
        ));
    }
    Ok(clean)
}
