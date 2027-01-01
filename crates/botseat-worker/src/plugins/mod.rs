//! Spec 010 background worker services:
//! - `PluginEventPoller` (`FP-072`): email/plugin event polling, ID namespacing, Routine matching, `-32601` 15m quiet backoff
//! - `ExternalInboundPoller` / `ExternalDeliveryService` / `ExternalReminderService` (`FP-074`)
//! - `PluginWorkSyncer` (`FP-074`): declarative work tracking + `plugin_work.changed` + Bot attribution folding
//! - `PluginNotificationDispatcher` (`FP-074`): concurrency=1 per subscription, same-platform dedup, 24h backoff

pub mod event_poller;
pub mod external_messaging;
pub mod notification_dispatcher;
pub(crate) mod oauth_tokens;
pub mod runtime_bridge;
pub mod work_sync;

pub use event_poller::{
    EmailEventTriggerConfig, MAX_EVENTS_PER_POLL_BATCH, PluginEventBatch, PluginEventPoller,
    PluginEventTriggerConfig, PollEventsOutcome, QUIET_UNSUPPORTED_BACKOFF_SECS, RawPluginEvent,
    format_email_event_block, format_plugin_event_block, namespace_plugin_event_id,
    validate_plugin_routine_trigger,
};
pub use external_messaging::{
    ExternalDeliveryOutcome, ExternalDeliveryService, ExternalInboundPoller,
    ExternalInboundTickReport, ExternalReminderService, OutboundTransport,
};
pub use notification_dispatcher::{NotificationDispatchTickReport, PluginNotificationDispatcher};
pub use runtime_bridge::{
    DbPluginToolBridge, LiveConnectorOutboundTransport, PluginDynamicNamespace, PluginToolBridge,
    Spec010BackgroundCoordinator, Spec010PeriodicPassReport,
};
pub use work_sync::{PluginWorkSyncer, WorkSyncReport};
