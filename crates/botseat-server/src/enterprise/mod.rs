//! Self-contained Spec 011 Enterprise Space & New-Gen BotSeat Hub collaboration module
//! (`FP-077` .. `FP-082`; `FP-097` formally cancelled per 2026-12-22 decision).

pub mod assignment;
pub mod bot_registration;
pub mod collab_routes;
pub(crate) mod delegation_chat;
pub mod handover_routes;
pub mod hub_client;
pub mod ownership_guard;
pub mod plugin_routes;
pub mod project;
pub mod project_schedules;
pub mod template_routes;

// Spec 024 project space group-chat routes
pub mod project_routes;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Extension, Path, State};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use botseat_plugins::EnterprisePluginPolicyService;
use serde_json::Value;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub use bot_registration::create_and_register_enterprise_bot;
pub use hub_client::EnterpriseHubClient;
pub use ownership_guard::enforce_bot_ownership_with_audit;

/// Shared enterprise services mounted in `AppState`.
#[derive(Clone)]
pub struct EnterpriseState {
    pub hub_client: Arc<EnterpriseHubClient>,
    pub plugin_policy: Arc<EnterprisePluginPolicyService>,
}

impl Default for EnterpriseState {
    fn default() -> Self {
        Self::new()
    }
}

impl EnterpriseState {
    pub fn new() -> Self {
        Self {
            hub_client: Arc::new(EnterpriseHubClient::new()),
            plugin_policy: Arc::new(EnterprisePluginPolicyService::new()),
        }
    }
}

/// `GET /api/enterprise/me/computers` — employee view proxy to Hub `GET /api/v1/me/computers`.
async fn get_me_computers(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_collab_disabled",
            "Enterprise computers view is only available in enterprise spaces",
        ));
    }
    let val = state
        .enterprise
        .hub_client
        .get_collab_json(&state.config, &auth.user_id, "/api/v1/me/computers")
        .await?;
    Ok(Json(val))
}

/// `GET /api/enterprise/me/computers/{id}` — employee view proxy to Hub `GET /api/v1/me/computers/:id`.
async fn get_me_computer_detail(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(computer_id): Path<String>,
) -> ApiResult<Json<Value>> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_collab_disabled",
            "Enterprise computers view is only available in enterprise spaces",
        ));
    }
    let val = state
        .enterprise
        .hub_client
        .get_collab_json(
            &state.config,
            &auth.user_id,
            &format!("/api/v1/me/computers/{computer_id}"),
        )
        .await?;
    Ok(Json(val))
}

/// Mount all Spec 011 canonical `/api/*` routes (automatically reachable via `/api/v0/*` as well).
pub fn mount_enterprise_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // Cross-employee directory, channels, delegations, auto-accept rules & manifests (`FP-079`)
        .route(
            "/api/enterprise/collab/directory",
            get(collab_routes::get_directory),
        )
        .route(
            "/api/enterprise/collab/channels",
            get(collab_routes::list_enterprise_channels),
        )
        .route(
            "/api/enterprise/collab/channels/{id}/sync",
            post(collab_routes::sync_enterprise_channel),
        )
        .route(
            "/api/enterprise/collab/channels/{id}/messages",
            get(collab_routes::sync_enterprise_channel)
                .post(collab_routes::send_enterprise_channel_message),
        )
        .route(
            "/api/enterprise/collab/chat/{message_id}",
            post(delegation_chat::decide),
        )
        .route(
            "/api/enterprise/collab/delegations",
            get(collab_routes::list_delegations).post(collab_routes::create_delegation),
        )
        .route(
            "/api/enterprise/collab/delegations/{id}/assignment",
            post(assignment::retry),
        )
        .route(
            "/api/enterprise/collab/delegations/{id}/decision",
            post(collab_routes::decide_delegation),
        )
        .route(
            "/api/enterprise/collab/delegations/{id}/forward",
            post(collab_routes::forward_delegation),
        )
        .route(
            "/api/enterprise/collab/delegations/{id}/progress",
            post(collab_routes::report_delegation_progress),
        )
        .route(
            "/api/enterprise/collab/delegations/{id}/deliver",
            post(collab_routes::deliver_delegation),
        )
        .route(
            "/api/enterprise/collab/delegations/{id}/acceptance",
            post(collab_routes::accept_or_rework_delegation),
        )
        .route(
            "/api/enterprise/collab/auto-accept-rules",
            get(collab_routes::list_auto_accept_rules).post(collab_routes::create_auto_accept_rule),
        )
        .route(
            "/api/enterprise/collab/auto-accept-rules/{id}",
            put(collab_routes::update_auto_accept_rule)
                .delete(collab_routes::delete_auto_accept_rule),
        )
        .route(
            "/api/enterprise/collab/outcomes/{id}/handover-manifest",
            put(collab_routes::upsert_handover_manifest),
        )
        .route(
            "/api/enterprise/collab/handover-manifests/{id}/resume",
            post(collab_routes::resume_handover_manifest),
        )
        .route(
            "/api/enterprise/collab/outbox/flush",
            post(collab_routes::flush_collab_outbox),
        )
        .route(
            "/api/internal/enterprise/primary-bot",
            get(project::primary),
        )
        .route(
            "/api/internal/enterprise/collab/events",
            post(collab_routes::internal_ingest_collab_events),
        )
        .route(
            "/api/internal/enterprise/collab/revocations",
            post(collab_routes::internal_handle_revocation),
        )
        // Project Space Primary-Bot Cross-Instance Group Chat (`Hub Spec 014` §3.3.5)
        .route(
            "/api/enterprise/projects",
            get(project_routes::list_enterprise_projects),
        )
        .route(
            "/api/enterprise/projects/{id}/seats",
            get(project_routes::list_project_seats),
        )
        .route(
            "/api/enterprise/projects/{id}/seats/{seat_id}/authorization",
            post(project_routes::authorize_project_seat),
        )
        .route(
            "/api/enterprise/projects/{id}/messages",
            get(project_routes::get_project_messages).post(project_routes::post_project_message),
        )
        .route(
            "/api/enterprise/projects/{id}/deliveries/{delivery_id}/review",
            post(project_routes::review_project_deliverable_as_owner),
        )
        // Project Space Knowledge Base Proxy (`Spec 024.1` Task 2.1)
        .route(
            "/api/enterprise/projects/{id}/knowledge",
            get(project_routes::list_project_knowledge)
                .post(project_routes::upload_project_knowledge)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/enterprise/projects/{id}/knowledge/{item_id}",
            get(project_routes::get_project_knowledge_content)
                .delete(project_routes::delete_project_knowledge_item),
        )
        .route(
            "/api/enterprise/projects/{id}/knowledge/{item_id}/content",
            get(project_routes::get_project_knowledge_content),
        )
        .route(
            "/api/enterprise/projects/{id}/deliveries/{delivery_id}/knowledge",
            post(project_routes::save_delivery_to_project_knowledge),
        )
        // Project Space Registered Schedules (`Spec 024.1` Task 2.2)
        .route(
            "/api/enterprise/projects/{id}/schedules",
            get(project_schedules::list_project_schedules)
                .post(project_schedules::create_project_schedule),
        )
        .route(
            "/api/enterprise/projects/{id}/schedules/{routine_id}",
            get(project_schedules::get_project_schedule)
                .patch(project_schedules::patch_project_schedule)
                .delete(project_schedules::delete_project_schedule),
        )
        .route(
            "/api/enterprise/projects/{id}/schedules/{routine_id}/toggle",
            post(project_schedules::toggle_project_schedule),
        )
        .route(
            "/api/enterprise/projects/{id}/schedules/{routine_id}/test-run",
            post(project_schedules::test_run_project_schedule),
        )
        .route(
            "/api/internal/enterprise/projects/{id}/relay-reply",
            post(project_routes::internal_relay_project_reply),
        )
        .route(
            "/api/internal/enterprise/projects/{id}/knowledge/{item_id}/download",
            get(project_routes::internal_download_project_knowledge),
        )
        .route(
            "/api/internal/enterprise/projects/{id}/schedules/{routine_id}/check-gate",
            post(project_schedules::internal_check_project_schedule_gate),
        )
        .route(
            "/api/internal/enterprise/projects/{id}/schedules/{routine_id}/report-run",
            post(project_schedules::internal_report_project_schedule_run),
        )
        // Receiving employee handover progress (Spec 011.1, read-only)
        .route(
            "/api/enterprise/handover/incoming",
            get(handover_routes::get_incoming_handovers),
        )
        // Two-phase Bot offboarding handover internal control plane (`FP-080`, 10 endpoints)
        .route(
            "/api/internal/handover/freeze",
            post(handover_routes::post_freeze),
        )
        .route(
            "/api/internal/handover/unfreeze",
            post(handover_routes::post_unfreeze),
        )
        .route(
            "/api/internal/handover/export",
            post(handover_routes::post_export),
        )
        .route(
            "/api/internal/handover/rollback-export",
            post(handover_routes::post_rollback_export),
        )
        .route(
            "/api/internal/handover/stage-import",
            post(handover_routes::post_stage_import),
        )
        .route(
            "/api/internal/handover/cleanup-staged",
            post(handover_routes::post_cleanup_staged),
        )
        .route(
            "/api/internal/handover/activate",
            post(handover_routes::post_activate),
        )
        .route(
            "/api/internal/handover/reconcile-timeout",
            post(handover_routes::post_reconcile_timeout),
        )
        .route(
            "/api/internal/handover/finalize-source-cleanup",
            post(handover_routes::post_finalize_source_cleanup),
        )
        .route(
            "/api/internal/handover/reconcile-ownership",
            post(handover_routes::post_reconcile_ownership),
        )
        // Enterprise Templates, Knowledge Files, Skills & Policy Directives (`FP-081`)
        .route(
            "/api/enterprise/templates/permissions",
            get(template_routes::get_template_permissions),
        )
        .route(
            "/api/enterprise/templates/assets",
            get(template_routes::get_template_assets),
        )
        .route(
            "/api/enterprise/templates/submissions/mine",
            get(template_routes::get_my_submissions),
        )
        .route(
            "/api/enterprise/templates/catalog",
            get(template_routes::get_template_catalog),
        )
        .route(
            "/api/enterprise/templates/catalog/{id}",
            get(template_routes::get_template_catalog_item),
        )
        .route(
            "/api/enterprise/templates/export-preview",
            post(template_routes::post_export_preview),
        )
        .route(
            "/api/enterprise/templates/submissions",
            post(template_routes::post_submit_template),
        )
        .route(
            "/api/enterprise/templates/knowledge-files",
            post(template_routes::post_upload_knowledge_file).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/enterprise/templates/knowledge-files/{id}/download",
            get(template_routes::get_download_knowledge_file),
        )
        .route(
            "/api/enterprise/templates/{id}/preflight",
            post(template_routes::post_preflight_template),
        )
        .route(
            "/api/enterprise/templates/{id}/import-bot",
            post(template_routes::post_import_bot_template),
        )
        .route(
            "/api/enterprise/templates/{id}/instantiate-outcome",
            post(template_routes::post_instantiate_outcome_template),
        )
        .route(
            "/api/enterprise/templates/directives/pull",
            post(template_routes::post_pull_directives),
        )
        .route(
            "/api/enterprise/templates/provenance",
            get(template_routes::list_provenance),
        )
        .route(
            "/api/enterprise/templates/provenance/{entity_type}/{entity_id}",
            get(template_routes::get_entity_provenance),
        )
        .route(
            "/api/enterprise/templates/provenance/{entity_type}/{entity_id}/reauthorize",
            post(template_routes::post_reauthorize_provenance),
        )
        .route(
            "/api/enterprise/skills/catalog",
            get(template_routes::get_enterprise_skills_catalog),
        )
        .route(
            "/api/enterprise/skills/{asset_id}/install",
            post(template_routes::post_install_enterprise_skill)
                .delete(template_routes::delete_uninstall_enterprise_skill),
        )
        .route(
            "/api/enterprise/skills/sync-policy",
            post(template_routes::post_sync_skills_policy),
        )
        .route(
            "/api/internal/templates/directives",
            post(template_routes::post_internal_directives),
        )
        // Enterprise Plugin Center (`FP-082`)
        .route(
            "/api/plugins/catalog",
            get(plugin_routes::get_plugin_catalog),
        )
        .route(
            "/api/plugins/installed",
            get(plugin_routes::get_installed_plugins),
        )
        .route(
            "/api/plugins/{plugin_key}/install",
            post(plugin_routes::post_install_plugin),
        )
        .route(
            "/api/plugins/{plugin_key}/connections",
            post(plugin_routes::post_connect_plugin),
        )
        .route(
            "/api/plugins/connections/{id}",
            delete(plugin_routes::delete_plugin_connection),
        )
        .route(
            "/api/plugins/{plugin_key}/invoke",
            post(plugin_routes::post_invoke_plugin_tool),
        )
        .route(
            "/api/plugins/sources",
            post(plugin_routes::post_add_plugin_source),
        )
        // Employee enterprise computers proxy (`FP-077` / `Spec 007` bridge)
        .route("/api/enterprise/me/computers", get(get_me_computers))
        .route(
            "/api/enterprise/me/computers/{id}",
            get(get_me_computer_detail),
        )
}
