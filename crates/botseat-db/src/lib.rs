//! PostgreSQL 17 storage layer, migrations, native SKIP LOCKED job queue,
//! commit-ordered event log, idempotency store, and Portable Archive v1 for BotSeat.

pub mod archive;
pub mod crypto;
pub mod error;
pub mod events;
pub mod idempotency;
pub mod migrate;
pub mod pool;
pub mod queue;
pub mod repos;
pub mod storage_cleanup;

pub use archive::legacy_v1::{
    ALL_119_LEGACY_MODEL_TABLES, ALL_119_LEGACY_MODELS, LEGACY_EXPLICITLY_SKIPPED_MODELS,
    all_handled_legacy_models,
};
pub use archive::{
    ExportOptions, ExportSummary, ImportOptions, ImportSummary, PortableArchive,
    TOPOLOGICAL_TABLE_ORDER, verify_workspace_digest,
};
pub use crypto::{
    PasswordVerification, decrypt_secret, derive_dek, encrypt_secret, encryption_key_fingerprint,
    hash_password_argon2id, hash_password_legacy_scrypt, reencrypt_secret,
    verify_and_maybe_upgrade_password,
};
pub use error::DbError;
pub use events::{
    EVENTS_ADVISORY_LOCK_KEY1, EVENTS_ADVISORY_LOCK_KEY2, EVENTS_NOTIFY_CHANNEL, EventLogRepo,
    EventWindow, PublicEventWindow,
};
pub use idempotency::{IdempotencyAcquire, IdempotencyRepo, SideEffectCheck, SideEffectGuardRepo};
pub use migrate::{EXPECTED_PHYSICAL_TABLE_COUNT, MigrationReport, run_migrations};
pub use pool::{PgPoolFactory, validate_test_database_url};
pub use queue::{JOBS_NOTIFY_CHANNEL, JobFailOutcome, JobQueueRepo};
pub use repos::{
    AddMemoryInput, AuthoritativeRunContext, AutomationRepo, BotRepo, BoundBotPreservationInfo,
    CalDavWriteBackPrecondition, CancelledChannelRun, ChannelRepo, CleanupMachinesOutcome,
    ClearChannelHistoryOutcome, ComputersRepo, ConsumeCredentialApprovalOutcome,
    CreateRoutineInput, DelegationBatchResult, DeleteBotOutcome, DreamEligibility,
    DreamReviewDecision, DreamRunRow, EnrollDedupOutcome, EnrollMachineInput, EnterpriseRepo,
    FinalizeSourceCleanupReport, FreezeBotReport, HostMachineGrantsRepo, HubAuthoritativeBotRecord,
    HubDelegationSyncOutcome, ISOLATED_FINGERPRINT_PREFIX, IdentityRepo, InboundReceiptOutcome,
    IncomingHandoverRecord, InferenceProviderRepo, InferenceSelectionSettings, LibraryListPage,
    LibraryQuery, LibraryRepo, LibraryScopeCounts, LibraryTagFacet,
    MAX_CALDAV_SYNC_ACCOUNTS_PER_OWNER, ModelSettingsRepo, ModelUsageRepo, OutcomeEventMeta,
    OutcomeInboxItem, OutcomeInboxPage, OutcomeInboxQuery, OutcomeListFilter, OutcomeListPage,
    OutcomeMetricsView, OutcomeRecoveryPage, OutcomeRepo, OwnershipReconcileReport,
    PersonalComputerRemovalOutcome, PersonalUsageSummaryView, PluginRepo,
    PublicTranscriptionSettings, PublicWebProviderState, PublicWebProvidersView,
    PurgeTrashedLibraryReport, PushFailureView, QuestionActionResult, RemovedComputerFallback,
    ReportWorkOutcome, ResolvedWebRuntimeProvider, RetiredAgentRecord, RoutineTimezoneRecalcUpdate,
    RuntimeRepo, SaveTaskConfigurationOutcome, ScheduleFilter, SendMessageResult, Spec005BotRepo,
    Spec005CalendarRepo, Spec005ChatRepo, Spec005DreamRepo, Spec005GroupRepo, Spec005MemoryRepo,
    Spec005RoutineRepo, Spec005SkillRepo, Spec010PluginRepo, Spec011AssetsRepo, Spec011CollabRepo,
    Spec011HandoverRepo, Spec011PluginRepo, StageImportReport, StoredTranscriptionSettings,
    TaskSettingsRepo, TranscriptionSettingsUpdate, UpdateBotParams, UpdateRoutineInput, VoiceRepo,
    WEB_PROVIDER_ADVISORY_LOCK_KEY1, WEB_PROVIDER_ADVISORY_LOCK_KEY2, WebProviderCheckRecord,
    WebProviderSecretMutation, WebRuntimeDispatchPlan, WorkItemRecoveryView, WorkThreadSummary,
    WorkTranscriptItem, decrypt_voice_secret, encrypt_voice_secret, has_real_hardware_fingerprint,
    memory_revision_scope, normalize_skill_slug, release_bot_group_tasks_in_tx,
};
pub use repos::{
    BeginDeleteSideChatOutcome, BotTaskDetailView, BotTaskRunStep, BotTaskView, CancelTaskOutcome,
    CreateQuickTaskInput, CreateSideChatInput, CreateSideChatOutcome, CreateTaskWithSubagentInput,
    RoutineCredentialGrant, SideChatView, Spec023Repo, SteerTaskOutcome,
    UpsertRoutineCredentialGrantInput,
};
