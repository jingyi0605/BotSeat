//! Self-contained Spec 007 routes & services module (merge-friendly plug-in for `router.rs`).

pub mod acp_admission;
pub mod browser_network;
pub mod docker_resources;
pub mod execution_environment;
pub mod network_policy;
pub mod screen_routes;

use axum::Router;
use axum::routing::{delete, get, patch, post};

use crate::state::AppState;

/// Assemble all Spec 007 HTTP & WebSocket routes under canonical `/api/*`.
pub fn router() -> Router<AppState> {
    Router::new()
        // VNC one-time ticket, WS proxy, takeover & computer-handoff (`FP-051`)
        .route(
            "/api/bots/{bot_id}/screen/vnc-ticket",
            post(screen_routes::post_vnc_ticket),
        )
        .route(
            "/api/bots/{bot_id}/screen/vnc",
            get(screen_routes::ws_vnc_proxy),
        )
        .route(
            "/api/bots/{bot_id}/screen/takeover",
            post(screen_routes::post_screen_takeover),
        )
        .route(
            "/api/bots/{bot_id}/screen/clipboard",
            post(screen_routes::post_screen_clipboard),
        )
        // Mobile screen compatibility endpoints (Spec 014 requirement 10.1)
        .route(
            "/api/bots/{bot_id}/screen",
            get(screen_routes::get_screen_status),
        )
        .route(
            "/api/bots/{bot_id}/screen/frame",
            get(screen_routes::get_screen_frame),
        )
        .route(
            "/api/bots/{bot_id}/screen/stream",
            get(screen_routes::get_screen_stream),
        )
        .route(
            "/api/bots/{bot_id}/screen/actions",
            post(screen_routes::post_screen_actions),
        )
        .route(
            "/api/bots/{bot_id}/screen/pause",
            post(screen_routes::post_screen_pause),
        )
        .route(
            "/api/channel-messages/{mid}/computer-handoff",
            post(screen_routes::post_computer_handoff),
        )
        // Private network firewall policy & computer display/policy endpoints (`FP-052`, `FP-053`)
        .route(
            "/api/server-settings/computer-network-policy",
            get(network_policy::get_network_policy).patch(network_policy::patch_network_policy),
        )
        .route(
            "/api/server-settings/computer-display",
            get(network_policy::get_computer_display)
                .put(network_policy::put_computer_display)
                .patch(network_policy::put_computer_display),
        )
        .route(
            "/api/internal/computer-network-policy",
            get(network_policy::get_internal_network_policy),
        )
        .route(
            "/api/internal/computer-display",
            get(network_policy::get_internal_computer_display),
        )
        // Browser network egress settings, probes & WS channels (`FP-054`, `FP-092`)
        .route(
            "/api/server-settings/browser-network",
            get(browser_network::get_browser_network).patch(browser_network::patch_browser_network),
        )
        .route(
            "/api/server-settings/browser-network/retry",
            post(browser_network::retry_browser_network),
        )
        .route(
            "/api/server-settings/browser-network/egress",
            post(browser_network::probe_browser_network_egress),
        )
        .route(
            "/api/server-settings/browser-network/quality",
            post(browser_network::probe_browser_network_quality),
        )
        .route(
            "/api/machines/channel/browser-network",
            get(browser_network::ws_machine_browser_network),
        )
        .route(
            "/api/internal/browser-network/channel",
            get(browser_network::ws_internal_browser_network),
        )
        .route(
            "/api/internal/browser-network/ws",
            get(browser_network::ws_internal_browser_network),
        )
        // Multi-computer personal CRUD & telemetry (`FP-056`)
        .route(
            "/api/execution-environments",
            get(execution_environment::list_execution_environments)
                .post(execution_environment::create_execution_environment),
        )
        .route(
            "/api/execution-environments/telemetry",
            get(execution_environment::get_execution_environments_telemetry),
        )
        .route(
            "/api/execution-environments/{id}",
            patch(execution_environment::patch_execution_environment)
                .delete(execution_environment::delete_execution_environment),
        )
        .route(
            "/api/execution-environments/{id}/test",
            post(execution_environment::test_execution_environment),
        )
        .route(
            "/api/execution-environments/{id}/resources",
            get(execution_environment::get_execution_environment_resources)
                .put(execution_environment::put_execution_environment_resources),
        )
        // Multi-computer internal Hub governance (`FP-056`)
        .route(
            "/api/internal/execution-environments",
            get(execution_environment::internal_list_execution_environments),
        )
        .route(
            "/api/internal/execution-environments/sync",
            post(execution_environment::internal_sync_execution_environments),
        )
        .route(
            "/api/internal/execution-environments/drain-switch",
            post(execution_environment::internal_drain_switch),
        )
        .route(
            "/api/internal/execution-environments/freeze-reclaim",
            post(execution_environment::internal_freeze_reclaim),
        )
        .route(
            "/api/internal/execution-environments/freeze-employee",
            post(execution_environment::internal_freeze_employee),
        )
        .route(
            "/api/internal/execution-environments/callback-verify",
            post(execution_environment::internal_callback_verify),
        )
        .route(
            "/api/internal/execution-environments/host-machine-policy",
            patch(execution_environment::internal_patch_host_machine_policy)
                .post(execution_environment::internal_patch_host_machine_policy),
        )
        .route(
            "/api/internal/execution-environments/{id}/health-probe",
            post(execution_environment::internal_health_probe),
        )
        // Controlled host machine grants (`FP-056`)
        .route(
            "/api/host-machine-grants",
            get(execution_environment::list_host_machine_grants)
                .post(execution_environment::create_host_machine_grant),
        )
        .route(
            "/api/host-machine-grants/{id}",
            delete(execution_environment::revoke_host_machine_grant),
        )
}
