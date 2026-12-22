//! BotSeat background scheduler, queue runtime, and native APNs/FCM push dispatcher.

pub mod outcome;
pub mod push;
pub mod runtime;
pub mod spec005;
pub mod usage_projection;

pub use botseat_core;
pub use botseat_db;
pub use outcome::{
    DispatchPassReport, MAX_CONCURRENT_WORK_ITEMS_PER_BOT, OutcomePeriodicReport,
    OutcomeQueueHandler, OutcomeTurnContext, OutcomeTurnExecutor, TurnExecutionOutcome,
    WorkItemExecutionContext, WorkItemExecutionOutcome, WorkItemOutputPayload,
    resolve_safe_worker_output_path, run_outcome_periodic_tick, spawn_outcome_scheduler,
};
pub use push::{
    ApnsClient, ApnsConfig, ApnsEnvironment, DrainReport, FcmClient, FcmConfig,
    NotificationRouting, PushError, PushNotificationDispatcher, PushOutboxPayload,
    retry_backoff_secs, suppress_mobile_notification,
};
pub use runtime::{
    JobHandler, OUTBOX_DELIVERING_STALE_SECS, StartupRecoveryReport, WakeupCallback, WorkerConfig,
    WorkerHandle, WorkerRuntime,
};
pub use usage_projection::{UsageProjectionService, UsageReportedEvent};
