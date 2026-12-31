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
    BotStatus, EnterpriseAssetKind, EnterpriseLifecycle, OutcomeKind, SpacePolicyState,
};
use botseat_core::event_topics;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{Bot, EnterpriseAsset, NewEvent, Outcome};
use botseat_db::{
    EventLogRepo, OutcomeRepo, Spec011AssetsRepo, Spec011PluginRepo, normalize_skill_slug,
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
    pub kind: TemplateKind,
    pub payload: Value,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

/// `POST /api/enterprise/templates/export-preview`
pub async fn post_export_preview(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<TemplateDraftRequest>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_templates(&state)?;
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
    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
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

    let body = json!({
        "enterpriseId": ent_id,
        "submittedBy": auth.user_id,
        "kind": req.kind.as_str(),
        "title": req.title,
        "summary": req.summary,
        "payload": report.sanitized_payload,
        "digest": report.digest,
        "strippedFields": report.stripped_fields,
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

/// `POST /api/enterprise/templates/{id}/import-bot`
pub async fn post_import_bot_template(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(template_id): AxumPath<String>,
    Json(req): Json<ImportBotTemplateRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_templates(&state)?;

    // 1. Hub instantiation-check & preflight-check (Fail-Closed)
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

    // Fetch template definition from Hub catalog
    let tpl = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/templates/catalog/{template_id}"),
        )
        .await?;

    let tpl_name = req
        .name
        .or_else(|| tpl.get("name").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| format!("Enterprise Bot {template_id}"));
    let instructions = tpl
        .get("instructions")
        .or_else(|| tpl.get("payload").and_then(|p| p.get("instructions")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let description = tpl
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);

    // Strip any forbidden model/budget fields by constructing fresh enterprise Bot owned exclusively by caller
    let now = Utc::now();
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: auth.user_id.clone(),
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
        template_recipe: None,
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };

    let (created, dm_channel_id, hub_registered) =
        crate::enterprise::create_and_register_enterprise_bot(&state, &bot).await?;
    crate::spec005::bots::enqueue_bot_introduction(&state, created.id, dm_channel_id, None).await?;

    // Persist `template_provenance` and any `knowledge_mount` records in `83 enterprise_assets`
    let assets_repo = Spec011AssetsRepo::new(state.pool.clone());
    let provenance = assets_repo
        .upsert_asset(&EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: EnterpriseAssetKind::TemplateProvenance,
            enterprise_id: ent_id.clone(),
            owner_user_id: auth.user_id.clone(),
            bot_id: Some(created.id),
            entity_type: Some("bot".to_owned()),
            entity_id: Some(created.id.to_string()),
            asset_key: template_id.clone(),
            asset_version: req.version.clone(),
            policy_version: check
                .get("policyVersion")
                .and_then(Value::as_str)
                .map(str::to_owned),
            policy_status: "active".to_owned(),
            content_sha256: tpl.get("digest").and_then(Value::as_str).map(str::to_owned),
            local_rel_path: None,
            metadata: json!({
                "templateId": template_id,
                "version": req.version,
                "kind": "bot_role",
            }),
            created_at: now,
            updated_at: now,
        })
        .await?;

    let mut mounts = Vec::new();
    for m in req.knowledge_mounts {
        validate_safe_rel_mount_path(&m.mount_path)?;
        let mount = assets_repo
            .upsert_asset(&EnterpriseAsset {
                id: new_uuid_v7(),
                asset_kind: EnterpriseAssetKind::KnowledgeMount,
                enterprise_id: ent_id.clone(),
                owner_user_id: auth.user_id.clone(),
                bot_id: Some(created.id),
                entity_type: Some("bot".to_owned()),
                entity_id: Some(created.id.to_string()),
                asset_key: m.file_id.clone(),
                asset_version: "1".to_owned(),
                policy_version: None,
                policy_status: "active".to_owned(),
                content_sha256: m.content_sha256,
                local_rel_path: Some(m.mount_path),
                metadata: json!({ "templateId": template_id }),
                created_at: now,
                updated_at: now,
            })
            .await?;
        mounts.push(mount);
    }

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_BOT_IMPORTED.to_owned(),
            entity_id: Some(created.id.to_string()),
            payload: json!({
                "botId": created.id,
                "templateId": template_id,
                "version": req.version,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "bot": created,
            "dmChannelId": dm_channel_id,
            "hubRegistered": hub_registered,
            "provenance": provenance,
            "knowledgeMounts": mounts,
        })),
    )
        .into_response())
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

    let now = Utc::now();
    let outcome_id = new_uuid_v7();
    let outcome = Outcome {
        id: outcome_id,
        owner_id: auth.user_id.clone(),
        owner_user_id: Some(auth.user_id.clone()),
        enterprise_id: Some(ent_id.clone()),
        kind: OutcomeKind::Standard,
        status: "draft".to_owned(),
        urgency: "normal".to_owned(),
        executor: "agent".to_owned(),
        lead_bot_id: None,
        channel_id: None,
        title: req
            .title
            .unwrap_or_else(|| format!("Enterprise Workflow {template_id}")),
        summary: Some(format!(
            "Instantiated from enterprise template {template_id}@{}",
            req.version
        )),
        revision: 1,
        current_contract_revision: 1,
        due_at: None,
        brief_cache: None,
        metadata: json!({
            "projectId": req.project_id,
            "executionEnvironmentId": req.execution_environment_id,
            "roleSlotMappings": req.role_slot_mappings,
            "authorizedPlugins": req.authorized_plugins,
            "templateId": template_id,
            "templateVersion": req.version,
        }),
        accepted_at: None,
        archived_at: None,
        created_at: now,
        updated_at: now,
    };
    let outcome_repo = OutcomeRepo::new(state.pool.clone());
    outcome_repo.insert_outcome(&outcome).await?;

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
                .and_then(Value::as_str)
                .map(str::to_owned),
            policy_status: "active".to_owned(),
            content_sha256: None,
            local_rel_path: None,
            metadata: json!({
                "projectId": req.project_id,
                "executionEnvironmentId": req.execution_environment_id,
                "approvalConfirmed": true,
            }),
            created_at: now,
            updated_at: now,
        })
        .await?;

    for m in req.knowledge_mounts {
        validate_safe_rel_mount_path(&m.mount_path)?;
        let _ = assets_repo
            .upsert_asset(&EnterpriseAsset {
                id: new_uuid_v7(),
                asset_kind: EnterpriseAssetKind::KnowledgeMount,
                enterprise_id: ent_id.clone(),
                owner_user_id: auth.user_id.clone(),
                bot_id: None,
                entity_type: Some("outcome".to_owned()),
                entity_id: Some(outcome_id.to_string()),
                asset_key: m.file_id,
                asset_version: "1".to_owned(),
                policy_version: None,
                policy_status: "active".to_owned(),
                content_sha256: m.content_sha256,
                local_rel_path: Some(m.mount_path),
                metadata: json!({ "templateId": template_id }),
                created_at: now,
                updated_at: now,
            })
            .await?;
    }

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_TEMPLATE_OUTCOME_INSTANTIATED.to_owned(),
            entity_id: Some(outcome_id.to_string()),
            payload: json!({
                "outcomeId": outcome_id,
                "templateId": template_id,
                "version": req.version,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "outcome": outcome,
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
            "/api/v1/templates/assets?kind=enterprise_skill",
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

    let check = state
        .enterprise
        .hub_client
        .post_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/templates/assets/{asset_id}/install-check"),
            &json!({
                "enterpriseId": ent_id,
                "memberId": auth.user_id,
                "botId": req.bot_id,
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
            "Enterprise Hub denied skill installation",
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
            .unwrap_or(&asset_id),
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
    let rel_path = req.rel_path.unwrap_or_else(|| format!("{slug}/SKILL.md"));
    let clean_rel = validate_safe_rel_mount_path(&rel_path)?;

    let skill_root = state
        .config
        .asset_root
        .join("enterprise-skills")
        .join(&ent_id);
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
    .bind(req.bot_id)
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
            enterprise_id: ent_id,
            owner_user_id: auth.user_id,
            bot_id: req.bot_id,
            entity_type: Some(
                if req.bot_id.is_some() {
                    "bot"
                } else {
                    "workspace"
                }
                .to_owned(),
            ),
            entity_id: req.bot_id.map(|b| b.to_string()),
            asset_key: asset_id.clone(),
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
            entity_id: Some(asset_id),
            payload: json!({ "asset": saved }),
        })
        .await;
    state.wakeup.notify();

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
