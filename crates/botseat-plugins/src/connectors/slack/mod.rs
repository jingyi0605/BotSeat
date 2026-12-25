//! Native Rust personal-account Slack connector (`slack-stealth`, `Spec 010.8`).

pub mod client;
pub mod inbound_events;
pub mod server;
pub mod tools;
pub mod watcher;

pub use client::{
    DEFAULT_SLACK_API_BASE, DEFAULT_SLACK_WEB_BASE, ResolvedSlackBootstrap, SlackApiClient,
    SlackApiError, SlackCredentials, SlackDiscoveredWorkspace, SlackWorkspaceInfo,
    SlackXoxcBootstrapOutcome, bootstrap_xoxc_from_xoxd, decode_d_cookie_value,
    extract_xoxc_candidates_from_body, is_slack_session_expired_code,
    is_slack_session_expired_message, normalize_d_cookie_for_wire, normalize_slack_domain,
    validate_slack_credentials,
};
pub use inbound_events::{
    SlackInboundEvents, SlackIncomingEvent, SlackPollResponse, slack_message_event_id,
};
pub use server::{run_slack_stdio_server, serve_slack_over_stdio};
pub use tools::{
    SLACK_POLL_EVENTS_TOOL, SLACK_WRITE_TOOLS, SlackAccount, dispatch_slack_tool,
    slack_tool_descriptors,
};
pub use watcher::{
    DEFAULT_POLL_MAX_REQ_PER_MIN, SlackWatcherHandle, SlackWatcherMode, SlackWatcherStatus,
    spawn_slack_watcher, spawn_slack_watcher_with_budget,
};
