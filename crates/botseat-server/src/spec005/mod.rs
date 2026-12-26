//! Spec 005 HTTP/CalDAV route mounting and shared in-process state (reply preview broker,
//! CalDAV 5s cache + 3D rate limiter, ICS rate limiter).

pub mod bots;
pub mod caldav;
pub mod calendar;
pub mod channels;
pub mod connector_transfer;
mod delivery;
mod documents;
pub mod external_calendar;
pub mod internal_tools;
pub mod reply_preview;
pub mod routines;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{any, delete, get, patch, post, put};

use crate::spec005::caldav::CalDavState;
use crate::spec005::calendar::SlidingRateLimiter;
use crate::spec005::reply_preview::ReplyPreviewBroker;
use crate::state::AppState;

/// Clone-friendly sub-state owned by `AppState` for Spec 005 features.
pub struct Spec005State {
    desktop_runners: delivery::DesktopRunners,
    pub reply_preview: Arc<ReplyPreviewBroker>,
    pub caldav: Arc<CalDavState>,
    pub ics_rate_limiter: Arc<SlidingRateLimiter>,
}

impl Default for Spec005State {
    fn default() -> Self {
        Self::new()
    }
}

impl Spec005State {
    pub fn new() -> Self {
        Self {
            desktop_runners: Default::default(),
            reply_preview: Arc::new(ReplyPreviewBroker::new()),
            caldav: Arc::new(CalDavState::new()),
            ics_rate_limiter: Arc::new(SlidingRateLimiter::new()),
        }
    }
}

/// Mount all Spec 005 routes onto the canonical Axum router (note: `/api/v0/*` is already
/// normalized to `/api/*` by `ApiV0NormalizeLayer`, and overlapping Spec 004 routes are untouched).
pub fn mount_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/desktop-jobs/pending", get(delivery::pending_jobs))
        .route("/api/desktop-jobs/runner", post(delivery::runner))
        .route(
            "/api/channel-messages/{mid}/desktop-job/{action}",
            post(delivery::desktop_job).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        // 1.1 Bots, Templates, Identity, Memory, Snapshots, Curation & Skills (`FP-026`, `FP-027`, `FP-029`)
        .route(
            "/api/profile",
            get(crate::profile::get_profile).patch(crate::profile::patch_profile),
        )
        .route(
            "/api/profile/avatar",
            get(crate::profile::get_profile_avatar)
                .put(crate::profile::put_profile_avatar)
                .delete(crate::profile::delete_profile_avatar)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route("/api/bots", get(bots::list_bots).post(bots::create_bot))
        .route(
            "/api/bots/{id}",
            get(bots::get_bot)
                .patch(bots::patch_bot)
                .delete(bots::delete_bot),
        )
        .route("/api/bots/{id}/archive", post(bots::archive_bot))
        .route(
            "/api/bots/{id}/clear-history",
            post(bots::clear_bot_history),
        )
        .route("/api/bots/{id}/retry", post(bots::retry_bot))
        .route(
            "/api/bots/{id}/avatar",
            get(bots::get_bot_avatar)
                .put(bots::put_bot_avatar)
                .delete(bots::delete_bot_avatar)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route("/api/bots/{id}/transcript", get(bots::get_bot_transcript))
        .route(
            "/api/channel-messages/{mid}/bot-template/recipe",
            get(bots::get_message_bot_template_recipe),
        )
        .route(
            "/api/channel-messages/{mid}/bot-template",
            post(bots::install_bot_template_from_message),
        )
        .route(
            "/api/bots/{id}/identity/revisions",
            get(bots::list_identity_revisions),
        )
        .route(
            "/api/bots/{id}/identity/revisions/{rid}",
            get(bots::get_identity_revision),
        )
        .route(
            "/api/bots/{id}/identity/revisions/{rid}/restore",
            post(bots::restore_identity_revision),
        )
        .route(
            "/api/bots/{id}/memories",
            get(bots::list_bot_memories)
                .post(bots::add_bot_memory)
                .delete(bots::clear_bot_memories),
        )
        .route(
            "/api/bots/{id}/memories/{mid}",
            patch(bots::patch_bot_memory).delete(bots::delete_bot_memory),
        )
        .route(
            "/api/bots/{id}/memory-snapshots",
            get(bots::list_memory_snapshots),
        )
        .route(
            "/api/bots/{id}/memory-snapshots/{sid}",
            get(bots::get_memory_snapshot),
        )
        .route(
            "/api/bots/{id}/memory-snapshots/{sid}/restore",
            post(bots::restore_memory_snapshot),
        )
        .route(
            "/api/bots/{id}/memory-curation",
            get(bots::get_memory_curation).patch(bots::patch_memory_curation),
        )
        .route(
            "/api/bots/{id}/memory-curation/run",
            post(bots::run_memory_curation_now),
        )
        .route("/api/bots/{id}/dreams", get(bots::list_dreams))
        .route("/api/bots/{id}/dreams/{rid}", get(bots::get_dream))
        .route(
            "/api/bots/{id}/dreams/{rid}/review",
            post(bots::review_dream),
        )
        .route(
            "/api/plugin-skills",
            get(bots::list_plugin_skills).post(bots::create_plugin_skill),
        )
        .route(
            "/api/plugin-skills/{id}",
            put(bots::update_plugin_skill).delete(bots::delete_plugin_skill),
        )
        // 1.2 Channels, Conversations, Reply Preview, Cards, Coordination & Group Tasks (`FP-030`..`FP-034`)
        .route(
            "/api/channels",
            get(channels::list_channels).post(channels::create_channel),
        )
        .route("/api/groups", get(channels::list_groups))
        .route(
            "/api/channels/{id}",
            get(channels::get_channel_detail).delete(channels::delete_channel),
        )
        .route("/api/conversations/{id}", get(channels::get_conversation))
        .route(
            "/api/conversations/{id}/messages",
            post(channels::post_conversation_message),
        )
        .route(
            "/api/channels/{id}/history",
            get(channels::get_channel_history),
        )
        .route(
            "/api/channels/{id}/activity",
            get(channels::get_channel_activity),
        )
        .route(
            "/api/channels/{id}/reply-preview",
            get(channels::get_reply_preview),
        )
        .route(
            "/api/channels/{id}/library",
            get(channels::get_channel_library),
        )
        .route(
            "/api/channels/{id}/client-state",
            get(channels::get_channel_client_state),
        )
        .route(
            "/api/channels/{id}/messages",
            post(channels::post_channel_message),
        )
        .route(
            "/api/channels/{id}/message-deliveries/{client_id}",
            get(channels::get_message_delivery),
        )
        .route(
            "/api/channels/{id}/name",
            patch(channels::patch_channel_name),
        )
        .route(
            "/api/channels/{id}/profile",
            patch(channels::patch_channel_profile),
        )
        .route(
            "/api/channels/{id}/hidden",
            patch(channels::patch_channel_hidden),
        )
        .route(
            "/api/channels/{id}/avatar",
            get(channels::get_channel_avatar)
                .put(channels::put_channel_avatar)
                .delete(channels::delete_channel_avatar)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route(
            "/api/channels/{id}/members",
            put(channels::put_channel_members),
        )
        .route(
            "/api/channels/{id}/coordination",
            patch(channels::patch_channel_coordination),
        )
        .route(
            "/api/channels/{id}/tasks",
            get(channels::list_channel_tasks),
        )
        .route(
            "/api/channels/{id}/tasks/{number}",
            patch(channels::patch_channel_task),
        )
        .route(
            "/api/channel-messages/{mid}/context",
            get(channels::get_message_context),
        )
        .route(
            "/api/channel-messages/{mid}/reaction",
            post(channels::post_message_reaction),
        )
        .route(
            "/api/channel-messages/{mid}/widget-response",
            post(channels::post_widget_response),
        )
        .route(
            "/api/channel-messages/{mid}/widget-dismiss",
            post(channels::post_widget_dismiss),
        )
        .route(
            "/api/channel-messages/{mid}/user-form",
            post(channels::post_user_form),
        )
        .route(
            "/api/channel-messages/{mid}/user-form/prefill",
            post(channels::post_user_form_prefill),
        )
        .route(
            "/api/channel-messages/{mid}/secret",
            post(channels::post_message_secret),
        )
        // Internal Agent Tool Dispatch (`BOTSEAT_CONTROL_TOKEN`)
        .route(
            "/api/internal/tools/call",
            post(internal_tools::post_internal_tool_call)
                .layer(DefaultBodyLimit::max(10 * 1024 * 1024)),
        )
        .route(
            "/api/internal/connector-transfer",
            post(connector_transfer::post_internal_connector_transfer).layer(
                DefaultBodyLimit::max(
                    botseat_core::tool_contracts::CONNECTOR_TRANSFER_MAX_BYTES as usize,
                ),
            ),
        )
        .route(
            "/api/internal/channels/{channel_id}/deliver-file",
            post(delivery::deliver_internal_file).layer(DefaultBodyLimit::max(
                botseat_core::sandbox::MAX_SANDBOX_CHAT_FILE_BYTES as usize,
            )),
        )
        .route(
            "/api/internal/channels/{channel_id}/attachments/{sha256}",
            get(delivery::download_internal_attachment),
        )
        // 1.3 Routines & Automation Webhooks (`FP-036`)
        .route(
            "/api/bots/{id}/routines",
            get(routines::list_bot_routines).post(routines::create_bot_routine),
        )
        .route(
            "/api/channels/{id}/routines",
            get(routines::list_channel_routines).post(routines::create_channel_routine),
        )
        .route(
            "/api/routines/{id}",
            get(routines::get_routine)
                .patch(routines::patch_routine)
                .delete(routines::delete_routine),
        )
        .route("/api/routines/{id}/pause", post(routines::pause_routine))
        .route("/api/routines/{id}/resume", post(routines::resume_routine))
        .route("/api/routines/{id}/test", post(routines::test_routine))
        .route(
            "/api/routines/{id}/executions",
            get(routines::list_routine_executions),
        )
        .route(
            "/api/routines/{id}/webhook",
            get(routines::get_routine_webhook),
        )
        .route(
            "/api/server-settings/automation-webhooks",
            get(routines::list_automation_webhooks).post(routines::create_automation_webhook),
        )
        .route(
            "/api/server-settings/automation-webhooks/{id}",
            delete(routines::delete_automation_webhook),
        )
        .route(
            "/api/server-settings/automation-webhooks/{id}/connect",
            post(routines::connect_automation_webhook),
        )
        .route(
            "/api/server-settings/automation-webhook-public-url",
            get(routines::get_webhook_public_url).patch(routines::patch_webhook_public_url),
        )
        .route(
            "/api/server-settings/automation-webhook-public-url/check",
            post(routines::check_webhook_public_url),
        )
        .route(
            "/api/automation-hooks/{id}",
            post(routines::post_inbound_automation_hook),
        )
        .route(
            "/api/automation-hooks/{id}/{*rest}",
            post(routines::post_inbound_automation_hook_subpath),
        )
        // 1.3 Schedule, External Overlay, ICS Feeds & CalDAV (`FP-037`)
        .route("/api/schedule", get(calendar::get_schedule))
        .route(
            "/api/schedule/external/calendars",
            get(external_calendar::get_external_calendars),
        )
        .route(
            "/api/schedule/external",
            get(external_calendar::get_external_schedule_events),
        )
        .route(
            "/api/calendar/feeds",
            get(calendar::list_calendar_feeds).post(calendar::create_calendar_feed),
        )
        .route(
            "/api/calendar/feeds/{id}/rotate",
            post(calendar::rotate_calendar_feed),
        )
        .route(
            "/api/calendar/feeds/{id}",
            delete(calendar::delete_calendar_feed),
        )
        .route(
            "/calendar/feed/{token_ics}",
            get(calendar::get_public_ics_feed),
        )
        .route(
            "/api/calendar/capabilities",
            get(calendar::get_calendar_capabilities),
        )
        .route(
            "/api/calendar/sync-accounts",
            get(calendar::list_sync_accounts).post(calendar::create_sync_account),
        )
        .route(
            "/api/calendar/sync-accounts/{id}",
            patch(calendar::patch_sync_account).delete(calendar::delete_sync_account),
        )
        .route(
            "/api/calendar/sync-accounts/{id}/rotate",
            post(calendar::rotate_sync_account),
        )
        // CalDAV discovery and protocol endpoints (always Basic-authenticated)
        .route(
            "/.well-known/caldav",
            any(caldav::well_known_caldav_redirect),
        )
        .route("/caldav", any(caldav::caldav_root_handler))
        .route("/caldav/", any(caldav::caldav_root_handler))
        .route("/caldav/{*path}", any(caldav::caldav_subpath_handler))
}
