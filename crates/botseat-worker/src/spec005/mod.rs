//! Spec 005 background orchestration handlers registered on `WorkerRuntime` via `register_handler`,
//! plus `BotRunExecutor` port (`P0-1`) and `PromptContextAssembler` (`P1-9`) for Spec 007 wiring.

pub mod background_shells;
pub mod compaction;
pub mod curation;
pub mod daemon_executor;
pub mod dream;
pub mod executor;
pub mod internal_tool_bridge;
pub mod introduction;
pub mod memory_learning;
pub mod preview_publisher;
pub mod prompt_context;
pub mod relay;
pub mod routines;
pub mod skills_catalog;
pub mod subagents;

use std::sync::Arc;

use botseat_core::enums::JobQueueName;
use sqlx::PgPool;

use crate::runtime::WorkerRuntime;

pub use background_shells::{
    BackgroundShellMonitor, ShellCompletionRecordInput, ShellRevivalOutcome,
    record_shell_completion_and_enqueue_revival,
};
pub use daemon_executor::DaemonBotRunExecutor;
pub use executor::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, CurationTurnRequest, RoutineTurnRequest,
    SubagentTurnRequest,
};
pub use internal_tool_bridge::{
    CatalogNamespaceSummary, InternalToolCategory, InternalToolPlan, InternalToolTurnContext,
    InternalToolsHttpClient, build_internal_tool_descriptors, build_internal_tool_plan,
    build_internal_tool_plan_with_frozen, build_internal_tool_plan_with_frozen_and_routine_grants,
    render_dynamic_tool_catalog, render_dynamic_tool_catalog_with_caps,
    render_platform_tool_guidance, render_platform_tool_guidance_with_caps,
    render_rich_output_guidance,
};
pub use preview_publisher::{PreviewPublisher, retract_preview_directly};
pub use prompt_context::{AssembledPromptContext, PromptContextAssembler};

/// Register all Spec 005 queue handlers (`bot-wake`, `bot-provision`, `automation`) on `WorkerRuntime`.
///
/// When `executor` is `None` (before Spec 007 `NativeAgentLoop` is wired), turn-executing jobs
/// defer cleanly without fabricating `completed`/`blocked` outcomes or advancing curation baselines.
pub fn register_spec005_handlers(
    runtime: &mut WorkerRuntime,
    pool: PgPool,
    worker_id: String,
    executor: Option<Arc<dyn BotRunExecutor>>,
) {
    runtime.set_bot_run_executor(executor.clone());
    runtime.register_handler(
        JobQueueName::BotWake,
        4,
        Arc::new(relay::BotWakeQueueHandler::new(
            pool.clone(),
            worker_id,
            executor.clone(),
        )),
    );
    runtime.register_handler(
        JobQueueName::BotProvision,
        2,
        Arc::new(relay::BotProvisionQueueHandler::new(pool.clone())),
    );
    runtime.register_handler(
        JobQueueName::Automation,
        2,
        Arc::new(routines::AutomationQueueHandler::new(pool, executor)),
    );
}
