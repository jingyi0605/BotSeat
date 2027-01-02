//! BotSeat background scheduler, queue runtime, worker-side `NativeAgentLoop`,
//! BYO `SandboxDriver` registry, `AgentHomeStore`, `AgentTurnJobHandler`,
//! `SandboxBillingWatchdog`, and native APNs/FCM push dispatcher.

pub mod acp_projection;
pub mod agent_loop;
pub mod dispatch_router;
pub mod enterprise;
pub mod model_provider;
pub mod outcome;
pub mod plugins;
pub mod push;
pub mod runtime;
pub mod sandbox;
pub mod spec005;
pub mod storage_policy;
pub mod turn_worker;
pub mod usage_projection;
pub mod voice;
pub mod web_search;

pub use acp_projection::{AcpEventProjector, AcpProjectionContext, ProjectedAcpEvent};
pub use agent_loop::{
    AgentTurnConfig, AgentTurnMessage, AgentTurnOutcome, CustomToolHandler, DynamicToolCatalog,
    ModelToolCall, ModelTurnInput, ModelTurnOutput, ModelTurnProvider, NativeAgentLoop,
    ToolDescriptor, WebSearchProvider,
};
pub use botseat_core;
pub use botseat_db;
pub use dispatch_router::DispatchRouter;
pub use enterprise::{
    DIRECTIVE_POLL_DEGRADE_THRESHOLD, EnterpriseSyncConfig,
    apply_runtime_policy_updates_from_value, enforce_startup_ownership_reconciliation_fail_closed,
    flush_enterprise_collab_outbox, poll_enterprise_policy_directives,
    poll_enterprise_policy_directives_with_plugin_policy,
    reconcile_enterprise_ownership_on_startup, retry_retired_agent_cleanups,
    sync_builtin_plugin_catalog_best_effort, sync_enterprise_effective_policy,
};
pub use model_provider::{
    RoutedModelRuntime, RoutedModelRuntimeConfig, TurnModelContext, VoiceSpeechStreamContext,
};
pub use outcome::{
    DaemonOutcomeTurnExecutor, DispatchPassReport, MAX_CONCURRENT_WORK_ITEMS_PER_BOT,
    OutcomePeriodicReport, OutcomeQueueHandler, OutcomeTurnContext, OutcomeTurnExecutor,
    TurnExecutionOutcome, WorkItemExecutionContext, WorkItemExecutionOutcome,
    WorkItemOutputPayload, resolve_safe_worker_output_path, run_outcome_periodic_tick,
    spawn_outcome_scheduler,
};
pub use plugins::{
    DbPluginToolBridge, LiveConnectorOutboundTransport, PluginToolBridge,
    Spec010BackgroundCoordinator, Spec010PeriodicPassReport,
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
pub use sandbox::{
    AgentHomeStore, BillingGuardrailAction, BoatConfig, BoatDriver, DaytonaConfig, DaytonaDriver,
    DockerComputerConfig, DockerComputerDriver, E2bConfig, E2bDriver, HomeStoreBackend,
    LocalVmConfig, LocalVmDriver, LocalVolumeHomeBackend, NoneDriver, OsSandboxConfig,
    OsSandboxDriver, SandboxDriverRegistry, SandboxExecutionDriver, SandboxInstanceHandle,
    WuyingConfig, WuyingDriver, build_driver_from_computer, evaluate_billing_guardrails,
};
pub use spec005::{
    BackgroundShellMonitor, DaemonBotRunExecutor, ShellCompletionRecordInput, ShellRevivalOutcome,
    record_shell_completion_and_enqueue_revival,
};
pub use storage_policy::{
    StorageAutoCleanupPaths, StorageAutoCleanupReport, run_storage_auto_cleanup_once,
};
pub use turn_worker::{
    AgentTurnJobHandler, BotWakeMultiplexHandler, SandboxBillingWatchdog, WatchdogSweepReport,
};
pub use usage_projection::{UsageProjectionService, UsageReportedEvent};
pub use web_search::DbWebSearchProvider;
