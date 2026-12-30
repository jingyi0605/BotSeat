//! Full Axum HTTP/SSE router assembly with `/api/v0/*` -> `/api/*` normalization,
//! unified authentication & enterprise capability gate, and optional static Web hosting.

use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::HeaderValue;
use axum::middleware;
use axum::routing::{any, delete, get, patch, post, put};
use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer};

use crate::activity::routes as activity_routes;
use crate::assets::http as asset_http;
use crate::auth::routes as auth_routes;
use crate::auth_request::is_allowed_cors_origin;
use crate::bootstrap;
use crate::events::stream as event_stream;
use crate::health;
use crate::html_shell;
use crate::library;
use crate::middleware::auth::{ApiV0NormalizeLayer, auth_middleware};
use crate::notifications::push_route;
use crate::notifications::routes as notif_routes;
use crate::outcome;
use crate::runtime_ports;
use crate::search;
use crate::settings::{features, location, preferences, sidebar, time_zone, webhooks};
use crate::state::AppState;
use crate::stop::routes as stop_routes;
use crate::version;

/// Build the inner Axum `Router` (all routes registered under canonical `/api/*` and `/health`).
pub fn build_api_router(state: AppState) -> Router {
    let router = Router::new()
        // Health & Version (public)
        .route("/health", get(health::get_health))
        .route("/api/health", get(health::get_health))
        .route("/api/html-shell", get(html_shell::get_html_shell))
        .route("/api/system/version", get(version::get_system_version))
        // Auth endpoints (public + explicitly disabled direct paths)
        .route("/api/auth/config", get(auth_routes::auth_config))
        .route("/api/auth/setup", post(auth_routes::setup_owner))
        .route("/api/auth/setup/code", post(crate::auth::setup::issue_code))
        .route("/api/auth/setup/prepare", post(crate::auth::setup::prepare))
        .route(
            "/api/auth/setup/import",
            post(crate::auth::setup::import).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/auth/setup/import/{job_id}",
            get(crate::auth::setup::import_status),
        )
        .route(
            "/api/system/outcomego-import/prepare",
            post(crate::auth::setup::prepare_replace),
        )
        .route("/api/auth/login", post(auth_routes::auth_login))
        .route("/api/auth/sign-out", post(auth_routes::auth_sign_out))
        .route(
            "/api/auth/sign-in/username",
            post(auth_routes::disabled_auth_path),
        )
        .route(
            "/api/auth/sign-up/email",
            post(auth_routes::disabled_auth_path),
        )
        .route(
            "/api/auth/forget-password",
            post(auth_routes::disabled_auth_path),
        )
        .route(
            "/api/auth/reset-password",
            post(auth_routes::disabled_auth_path),
        )
        // Server updates, bootstrap, runtime, activity & busy-bots (`FP-019`)
        .route(
            "/api/system/update",
            get(version::get_system_update).post(version::post_system_update),
        )
        .route(
            "/api/system/update-channel",
            get(version::get_update_channel).put(version::put_update_channel),
        )
        .route("/api/system/activity", get(version::get_system_activity))
        .route("/api/system/busy-bots", get(version::get_busy_bots))
        .route(
            "/api/client-bootstrap",
            get(bootstrap::get_client_bootstrap),
        )
        .route("/api/client-runtime", get(bootstrap::get_client_runtime))
        // Internal control-plane endpoints (`BOTSEAT_CONTROL_TOKEN`)
        .route(
            "/api/internal/system/update-agent",
            post(version::post_internal_update_agent),
        )
        .route("/api/internal/busy-bots", get(version::get_busy_bots))
        .route(
            "/api/internal/shell-completions",
            post(version::post_internal_shell_completions),
        )
        .route(
            "/api/internal/automation-events",
            post(version::post_internal_automation_events),
        )
        .route(
            "/api/internal/models/authorize-step",
            post(version::post_internal_models_authorize_step),
        )
        .route(
            "/api/internal/machines/register",
            post(version::post_internal_machines_register),
        )
        .route(
            "/api/internal/machines/observe",
            get(crate::host_bridge::routes::get_internal_machines_observe)
                .post(version::post_internal_machines_observe),
        )
        .route(
            "/api/internal/machines/preferred",
            get(version::get_internal_machines_preferred),
        )
        .route(
            "/api/internal/enterprise/notification-route",
            get(push_route::get_internal_enterprise_route)
                .put(push_route::put_internal_enterprise_route)
                .delete(push_route::delete_internal_enterprise_route),
        )
        .route(
            "/api/internal/server-settings/notifications",
            get(notif_routes::get_internal_notification_settings)
                .put(notif_routes::put_internal_notification_settings)
                .delete(notif_routes::delete_internal_notification_settings),
        )
        .route(
            "/api/internal/acp-model-proxy/{*path}",
            any(runtime_ports::acp_model_proxy_handler),
        )
        // Commit-ordered incremental event stream (`FP-020`)
        .route("/api/events", get(event_stream::stream_events))
        .route("/api/events/poll", get(event_stream::poll_events))
        .route(
            "/api/notification-stream",
            get(event_stream::stream_notifications),
        )
        // SHA-256 content-addressed assets & full-text search (`FP-021`)
        .route(
            "/api/assets",
            post(asset_http::upload_asset).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/assets/{sha256}",
            get(asset_http::get_asset).head(asset_http::head_asset),
        )
        .route("/api/search", get(search::search_handler))
        // Mobile push, notification preferences, presence & read/mute (`FP-022`)
        .route(
            "/api/notification-devices",
            post(notif_routes::register_notification_device),
        )
        .route(
            "/api/notification-devices/{installation_id}",
            delete(notif_routes::delete_notification_device),
        )
        .route(
            "/api/notification-devices/{installation_id}/test",
            post(push_route::post_test_push),
        )
        .route(
            "/api/notification-route",
            get(push_route::get_notification_route).put(push_route::put_notification_route),
        )
        .route(
            "/api/notification-route/official-terms",
            get(push_route::get_official_terms),
        )
        .route(
            "/api/notification-presence",
            post(notif_routes::upsert_notification_presence)
                .put(notif_routes::upsert_notification_presence),
        )
        .route(
            "/api/notification-preferences",
            get(notif_routes::get_notification_preferences)
                .patch(notif_routes::patch_notification_preferences),
        )
        .route(
            "/api/notification-state",
            get(notif_routes::get_notification_state),
        )
        .route(
            "/api/channels/{id}/read",
            post(notif_routes::post_channel_read),
        )
        .route(
            "/api/channels/{id}/notification-mute",
            patch(notif_routes::patch_channel_notification_mute),
        )
        // Activity, Needs-Me, Plugin-Work & 3-layer Activity Status Panel (`FP-023`)
        .route("/api/activity", get(activity_routes::get_activity_handler))
        .route(
            "/api/activity/requests/{request_run_id}",
            get(activity_routes::get_activity_request_handler),
        )
        .route(
            "/api/activity/requests/{request_run_id}/stop",
            post(activity_routes::stop_activity_request_handler),
        )
        .route("/api/needs-me", get(activity_routes::get_needs_me_handler))
        .route(
            "/api/plugin-work",
            get(activity_routes::get_plugin_work_handler),
        )
        .route(
            "/api/plugin-work/{work_id}/acknowledge",
            post(activity_routes::acknowledge_plugin_work_handler),
        )
        .route(
            "/api/activity/panel",
            get(activity_routes::get_panel_overview_handler),
        )
        .route(
            "/api/activity/panel/bots/{bot_id}",
            get(activity_routes::get_panel_bot_handler),
        )
        .route(
            "/api/activity/panel/groups/{channel_id}",
            get(activity_routes::get_panel_group_handler),
        )
        .route(
            "/api/activity/panel/tasks/{task_id}",
            get(activity_routes::get_panel_task_handler),
        )
        .route(
            "/api/activity/panel/tasks/{task_id}/dismiss",
            post(activity_routes::dismiss_panel_task_handler),
        )
        .route(
            "/api/activity/panel/approvals/{approval_id}/approve",
            post(activity_routes::approve_panel_approval_handler),
        )
        .route(
            "/api/activity/panel/approvals/{approval_id}/reject",
            post(activity_routes::reject_panel_approval_handler),
        )
        // Immediate conversation stop (`FP-024`)
        .route(
            "/api/channels/{id}/branches",
            get(stop_routes::get_channel_branches_handler),
        )
        .route(
            "/api/channels/{id}/branches/{bid}/stop",
            post(stop_routes::stop_channel_branch_handler),
        )
        .route(
            "/api/runs/{id}/cancel",
            post(stop_routes::cancel_run_handler),
        )
        .route(
            "/api/channels/{id}/round/stop",
            post(stop_routes::stop_channel_round_handler),
        )
        .route("/api/bots/{id}/stop", post(stop_routes::stop_bot_handler))
        .route(
            "/api/user-preferences",
            get(preferences::get).patch(preferences::patch),
        )
        // System basic settings aggregation (`FP-025`)
        .route(
            "/api/time-zone",
            get(time_zone::get_time_zone).patch(time_zone::patch_time_zone),
        )
        .route(
            "/api/location",
            get(location::get_location)
                .put(location::put_location)
                .delete(location::delete_location),
        )
        .route("/api/location/sharing", put(location::put_location_sharing))
        .route(
            "/api/feature-settings",
            get(features::get_feature_settings).patch(features::patch_feature_settings),
        )
        // Keep both legacy API paths backed by one webhook base URL.
        .route(
            "/api/server-settings/automation-webhook-public-url",
            get(webhooks::get).put(webhooks::save).patch(webhooks::save),
        )
        .route(
            "/api/server-settings/plugin-webhook-base-url",
            get(webhooks::get).put(webhooks::save),
        )
        .route(
            "/api/server-settings/automation-webhook-public-url/check",
            post(webhooks::check),
        )
        .route("/api/settings", get(sidebar::get_root_settings))
        .route(
            "/api/settings/sidebar",
            get(sidebar::get_sidebar_layout).patch(sidebar::patch_sidebar_settings),
        )
        .route(
            "/api/active-agent",
            get(sidebar::get_active_agent).patch(sidebar::patch_active_agent),
        );

    let router = crate::spec005::mount_routes(router);
    let router = crate::spec023::mount_spec023_routes(router);
    let router = crate::model_gateway::mount_model_gateway_routes(router);
    // Enterprise space, collab, two-phase handover, templates/skills & enterprise plugin center (`Spec 011`)
    let router = crate::enterprise::mount_enterprise_routes(router);
    // Plugin lifecycle, MCP, OAuth 2.1, Device Link, External Drafts, Bitwarden & Platform Leverage (`Spec 010`)
    let router = crate::plugins::mount_plugin_routes(router);
    // Realtime voice sessions, multi-engine settings & dual-brain screen control (`Spec 009`)
    let router = crate::voice::mount_voice_routes(router);
    // Outcome delivery, decision inbox, human work, reviews, recovery & Materials Space (`Spec 006`)
    let router = outcome::mount_outcome_routes(router);
    // Storage usage summary and targeted cleanup (`Spec 022`)
    let router = crate::storage::mount_storage_routes(router);
    let cors_config = state.config.clone();
    let cors_layer = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(
            move |origin: &HeaderValue, _req_parts| {
                origin
                    .to_str()
                    .is_ok_and(|raw| is_allowed_cors_origin(raw, &cors_config))
            },
        ))
        .allow_methods(AllowMethods::mirror_request())
        .allow_headers(AllowHeaders::mirror_request())
        .allow_credentials(true)
        .max_age(Duration::from_secs(600));

    library::mount_library_routes(router)
        .merge(crate::spec007::router())
        .merge(crate::host_bridge::router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        // Mounted strictly BEFORE auth_middleware (outermost layer runs first):
        // strips forged internal headers and serves static Web files on non-reserved paths.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::web_static::web_static_middleware,
        ))
        // Outermost CORS layer handles preflight `OPTIONS` and credentialed responses for
        // native desktop/mobile WebView origins (`http(s)://tauri.localhost`, `tauri://localhost`,
        // `capacitor://localhost`) and configured `BOTSEAT_TRUSTED_ORIGINS`.
        .layer(cors_layer)
        .with_state(state)
}

/// Build the full HTTP service wrapped with `ApiV0NormalizeLayer` so `/api/v0/*` transparently
/// normalizes to `/api/*` before route matching.
pub fn build_app(state: AppState) -> crate::middleware::auth::ApiV0NormalizeService<Router> {
    use tower::Layer as _;
    let router = build_api_router(state);
    ApiV0NormalizeLayer.layer(router)
}
