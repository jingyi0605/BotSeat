//! Strongly-typed PostgreSQL 17 repositories across all 8 data domains.

pub mod automation;
pub mod bot;
pub mod channel;
pub mod computers;
pub mod enterprise;
pub mod host_machine_grants;
pub mod identity;
pub mod inference_providers;
pub mod library;
pub mod model_usage;
pub mod outcome;
pub mod plugin;
pub mod runtime;
pub mod spec005_bots;
pub mod spec005_calendar;
pub mod spec005_chat;
pub mod spec005_dreams;
pub mod spec005_groups;
pub mod spec005_memory;
pub mod spec005_routines;
pub mod spec005_skills;
pub mod spec010_plugins;
pub mod spec011_assets;
pub mod spec011_collab;
pub mod spec011_handover;
pub mod spec011_plugins;
pub mod spec023_tasks_side_chats;
pub mod system_settings_models;
pub mod task_settings;
pub mod voice;

pub use automation::AutomationRepo;
pub use bot::BotRepo;
pub use channel::ChannelRepo;
pub use computers::{
    BoundBotPreservationInfo, ComputersRepo, PersonalComputerRemovalOutcome,
    RemovedComputerFallback,
};
pub use enterprise::EnterpriseRepo;
pub use host_machine_grants::{
    CleanupMachinesOutcome, EnrollDedupOutcome, EnrollMachineInput, HostMachineGrantsRepo,
    ISOLATED_FINGERPRINT_PREFIX, has_real_hardware_fingerprint,
};
pub use identity::IdentityRepo;
pub use inference_providers::InferenceProviderRepo;
pub use library::{
    LibraryListPage, LibraryQuery, LibraryRepo, LibraryScopeCounts, LibraryTagFacet,
    PurgeTrashedLibraryReport,
};
pub use model_usage::{ModelUsageRepo, PersonalUsageSummaryView};
pub use outcome::{
    OutcomeEventMeta, OutcomeInboxItem, OutcomeInboxPage, OutcomeInboxQuery, OutcomeListFilter,
    OutcomeListPage, OutcomeMetricsView, OutcomeRecoveryPage, OutcomeRepo, PushFailureView,
    WorkItemRecoveryView, WorkThreadSummary, WorkTranscriptItem,
};
pub use plugin::PluginRepo;
pub use runtime::{AuthoritativeRunContext, RuntimeRepo};
pub use spec005_bots::{
    DeleteBotOutcome, Spec005BotRepo, UpdateBotParams, release_bot_group_tasks_in_tx,
};
pub use spec005_calendar::{
    CalDavWriteBackPrecondition, MAX_CALDAV_SYNC_ACCOUNTS_PER_OWNER, ScheduleFilter,
    Spec005CalendarRepo,
};
pub use spec005_chat::{
    CancelledChannelRun, ClearChannelHistoryOutcome, QuestionActionResult, SendMessageResult,
    Spec005ChatRepo,
};
pub use spec005_dreams::{DreamEligibility, DreamReviewDecision, DreamRunRow, Spec005DreamRepo};
pub use spec005_groups::{DelegationBatchResult, ReportWorkOutcome, Spec005GroupRepo};
pub use spec005_memory::{AddMemoryInput, Spec005MemoryRepo, memory_revision_scope};
pub use spec005_routines::{
    CreateRoutineInput, RoutineTimezoneRecalcUpdate, Spec005RoutineRepo, UpdateRoutineInput,
};
pub use spec005_skills::{Spec005SkillRepo, normalize_skill_slug};
pub use spec010_plugins::{
    ConsumeCredentialApprovalOutcome, InboundReceiptOutcome, LockedConnectionWrite,
    RoutineCredentialGrant, Spec010PluginRepo, UpsertRoutineCredentialGrantInput,
};
pub use spec011_assets::Spec011AssetsRepo;
pub use spec011_collab::{HubDelegationSyncOutcome, Spec011CollabRepo};
pub use spec011_handover::{
    FinalizeSourceCleanupReport, FreezeBotReport, HubAuthoritativeBotRecord,
    IncomingHandoverRecord, OwnershipReconcileReport, RetiredAgentRecord, Spec011HandoverRepo,
    StageImportReport,
};
pub use spec011_plugins::Spec011PluginRepo;
pub use spec023_tasks_side_chats::{
    BeginDeleteSideChatOutcome, BotTaskDetailView, BotTaskRunStep, BotTaskView, CancelTaskOutcome,
    CreateQuickTaskInput, CreateSideChatInput, CreateSideChatOutcome, CreateTaskWithSubagentInput,
    SideChatView, Spec023Repo, SteerTaskOutcome,
};
pub use system_settings_models::{
    InferenceSelectionSettings, ModelSettingsRepo, PublicTranscriptionSettings,
    PublicWebProviderState, PublicWebProvidersView, ResolvedWebRuntimeProvider,
    StoredTranscriptionSettings, TranscriptionSettingsUpdate, WEB_PROVIDER_ADVISORY_LOCK_KEY1,
    WEB_PROVIDER_ADVISORY_LOCK_KEY2, WebProviderCheckRecord, WebProviderSecretMutation,
    WebRuntimeDispatchPlan,
};
pub use task_settings::{SaveTaskConfigurationOutcome, TaskSettingsRepo};
pub use voice::{VoiceRepo, decrypt_voice_secret, encrypt_voice_secret};
