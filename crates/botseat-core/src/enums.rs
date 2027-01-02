//! Shared domain enums aligned 1:1 with the 83-table PG17 schema CHECK constraints.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($variant:ident => $str_val:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        pub enum $name {
            $(
                #[serde(rename = $str_val)]
                $variant,
            )+
        }

        impl $name {
            pub const fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $str_val,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = CoreError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($str_val => Ok(Self::$variant),)+
                    other => Err(CoreError::validation(
                        "invalid_enum_value",
                        format!("Invalid value '{}' for {}", other, stringify!($name)),
                    )),
                }
            }
        }
    };
}

string_enum! {
    /// Deployment space mode.
    pub enum SpaceType {
        Personal => "personal",
        Enterprise => "enterprise",
    }
}

string_enum! {
    /// Server instance role resolved from BOTSEAT_SERVER_KIND.
    pub enum ServerKind {
        Personal => "personal",
        EnterpriseEmployeeInstance => "enterprise_employee_instance",
    }
}

string_enum! {
    /// Enterprise space policy state.
    pub enum SpacePolicyState {
        Active => "active",
        PausedUnverified => "paused_unverified",
        Revoked => "revoked",
        RestrictedExpired => "restricted_expired",
        Exiting => "exiting",
    }
}

string_enum! {
    /// Source of an authentication session (`sessions.source`).
    pub enum SessionSource {
        Local => "local",
        HubShadow => "hub_shadow",
    }
}

string_enum! {
    /// Password hashing algorithm stored in `users.password_algo`.
    pub enum PasswordAlgo {
        Argon2id => "argon2id",
        Scrypt => "scrypt",
    }
}

string_enum! {
    /// Strongly typed namespaces stored in `system_settings.namespace`.
    pub enum SettingsNamespace {
        Inference => "inference",
        Voice => "voice",
        Transcription => "transcription",
        ImageGeneration => "image_generation",
        WebSearch => "web_search",
        WebFetch => "web_fetch",
        WebToolProviders => "web_tool_providers",
        Tasks => "tasks",
        ComputerDisplay => "computer_display",
        BrowserNetwork => "browser_network",
        ComputerNetworkPolicy => "computer_network_policy",
        Apns => "apns",
        NotificationPreferences => "notification_preferences",
        UserLocation => "user_location",
        UserTimeZone => "user_time_zone",
        Features => "features",
        LibraryPreferences => "library_preferences",
        AutomationWebhookSettings => "automation_webhook_settings",
        MessagesAllowedRecipients => "messages_allowed_recipients",
        Sidebar => "sidebar",
        SidebarLayout => "sidebar_layout",
        ToolCatalog => "tool_catalog",
        OnlineDirectoryStats => "online_directory_stats",
        PersonalComputerSeed => "personal_computer_seed",
        PushRoute => "push_route",
        StoragePolicy => "storage_policy",
    }
}

string_enum! {
    /// Idempotency record lifecycle (`idempotency_keys.status`).
    pub enum IdempotencyStatus {
        Processing => "processing",
        Completed => "completed",
        Failed => "failed",
    }
}

string_enum! {
    /// Bot provisioning and lifecycle status (`bots.status`).
    pub enum BotStatus {
        Provisioning => "provisioning",
        Active => "active",
        Archived => "archived",
        Failed => "failed",
    }
}

string_enum! {
    /// Enterprise ownership and handover lifecycle (`bots.enterprise_lifecycle`).
    pub enum EnterpriseLifecycle {
        Active => "active",
        Frozen => "frozen",
        HandoverPending => "handover_pending",
        Transferred => "transferred",
    }
}

string_enum! {
    /// Bot internal checklist item status (`bot_todo_items.status`).
    pub enum BotTodoStatus {
        Pending => "pending",
        InProgress => "in_progress",
        Completed => "completed",
        Cancelled => "cancelled",
    }
}

string_enum! {
    /// Memory fact ownership scope (`memory_facts.scope`).
    pub enum MemoryScope {
        Agent => "agent",
        User => "user",
    }
}

string_enum! {
    /// Memory fact storage tier (`memory_facts.tier`).
    pub enum MemoryTier {
        Profile => "profile",
        Log => "log",
        Note => "note",
    }
}

string_enum! {
    /// Memory visibility class controlling handover export eligibility (`memory_facts.visibility_class`).
    pub enum MemoryVisibility {
        PersonalPrivate => "personal_private",
        BusinessApproved => "business_approved",
    }
}

string_enum! {
    /// Channel category (`channels.kind`).
    pub enum ChannelKind {
        BotDm => "bot_dm",
        BotSideChat => "bot_side_chat",
        AgentDm => "agent_dm",
        Group => "group",
        ExternalDm => "external_dm",
        EnterpriseChannel => "enterprise_channel",
    }
}

string_enum! {
    /// Durable user-facing parallel task lifecycle (`bot_tasks.status`).
    pub enum BotTaskStatus {
        Queued => "queued",
        Running => "running",
        WaitingApproval => "waiting_approval",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

impl BotTaskStatus {
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::WaitingApproval)
    }

    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

string_enum! {
    /// Delivery channel mode recorded at task creation (`bot_tasks.delivery_mode`).
    pub enum BotTaskDeliveryMode {
        Panel => "panel",
        Legacy => "legacy",
    }
}

string_enum! {
    /// Origin of a steering message delivered to a subagent (`subagent_messages.sender_kind`).
    pub enum SubagentMessageSenderKind {
        ParentAgent => "parent_agent",
        UserSteer => "user_steer",
    }
}

string_enum! {
    /// Multi-bot group collaboration mode (`channels.group_mode`).
    pub enum GroupMode {
        Relay => "relay",
        Coordinated => "coordinated",
    }
}

string_enum! {
    /// Sender classification on channel messages (`channel_messages.sender_kind`).
    pub enum MessageSenderKind {
        User => "user",
        Agent => "agent",
        System => "system",
    }
}

string_enum! {
    /// Channel message delivery state (`channel_messages.message_status`).
    pub enum MessageStatus {
        Queued => "queued",
        Streaming => "streaming",
        Completed => "completed",
        Failed => "failed",
    }
}

string_enum! {
    /// Multi-bot relay round state (`channel_rounds.status`).
    pub enum ChannelRoundStatus {
        Queued => "queued",
        Running => "running",
        Completed => "completed",
        Failed => "failed",
    }
}

string_enum! {
    /// Individual bot delivery state inside a channel round (`channel_deliveries.status`).
    pub enum ChannelDeliveryStatus {
        Pending => "pending",
        Queued => "queued",
        Processing => "processing",
        Completed => "completed",
        Failed => "failed",
        Skipped => "skipped",
    }
}

string_enum! {
    /// Group task board item state (`group_tasks.status`).
    pub enum GroupTaskStatus {
        Open => "open",
        InProgress => "in_progress",
        Blocked => "blocked",
        Done => "done",
        Cancelled => "cancelled",
    }
}

string_enum! {
    /// Context session attachment mode (`context_sessions.continuity`).
    pub enum ContextContinuity {
        Empty => "empty",
        Attached => "attached",
        Detached => "detached",
    }
}

string_enum! {
    /// Execution run lifecycle (`runs.status`).
    pub enum RunStatus {
        Queued => "queued",
        Running => "running",
        Completed => "completed",
        Failed => "failed",
        Cancelled => "cancelled",
        Interrupted => "interrupted",
    }
}

string_enum! {
    /// Structured timeline item inside a run (`run_items.kind`).
    pub enum RunItemKind {
        AgentMessage => "agent_message",
        Reasoning => "reasoning",
        Command => "command",
        FileChange => "file_change",
        Tool => "tool",
        Compaction => "compaction",
        Error => "error",
    }
}

string_enum! {
    /// External side-effect verification state (`runs.external_side_effect_state` / `run_side_effects.state`).
    pub enum SideEffectState {
        None => "none",
        PendingVerify => "pending_verify",
        Confirmed => "confirmed",
    }
}

string_enum! {
    /// Native PG17 job queue classifications (`job_queue.queue_name`).
    pub enum JobQueueName {
        BotWake => "bot-wake",
        BotProvision => "bot-provision",
        TranscriptProject => "transcript-project",
        Automation => "automation",
        Outcome => "outcome",
        Push => "push",
        Maintenance => "maintenance",
        EnterpriseCollab => "enterprise-collab",
    }
}

string_enum! {
    /// Native PG17 job queue status (`job_queue.status`).
    pub enum JobStatus {
        Queued => "queued",
        Running => "running",
        Completed => "completed",
        DeadLetter => "dead_letter",
        Cancelled => "cancelled",
    }
}

string_enum! {
    /// Outbox delivery state (`outbox_deliveries.status`).
    pub enum OutboxStatus {
        Pending => "pending",
        Delivering => "delivering",
        Delivered => "delivered",
        Failed => "failed",
    }
}

string_enum! {
    /// Mobile push platform (`push_devices.platform`).
    pub enum PushPlatform {
        Ios => "ios",
        Android => "android",
    }
}

string_enum! {
    /// Push delivery channel (`push_devices.provider`).
    pub enum PushProvider {
        Apns => "apns",
        Fcm => "fcm",
        UnifiedPush => "unifiedpush",
        LocalStream => "local_stream",
    }
}

impl PushProvider {
    /// Platform a provider is valid for.
    pub const fn platform(&self) -> PushPlatform {
        match self {
            Self::Apns => PushPlatform::Ios,
            Self::Fcm | Self::UnifiedPush | Self::LocalStream => PushPlatform::Android,
        }
    }

    /// Whether this provider reaches devices through Apple/Google credentials and therefore
    /// depends on the server push route (`relay` / `direct`).
    pub const fn needs_vendor_route(&self) -> bool {
        matches!(self, Self::Apns | Self::Fcm)
    }
}

string_enum! {
    /// Server-wide push route (`system_settings` namespace `push_route`, field `mode`).
    pub enum PushRouteMode {
        LocalOnly => "local_only",
        Relay => "relay",
        Direct => "direct",
    }
}

string_enum! {
    /// Most recent delivery outcome recorded on `push_devices.last_delivery_result`.
    pub enum PushDeliveryResult {
        Delivered => "delivered",
        InvalidToken => "invalid_token",
        Retry => "retry",
        Rejected => "rejected",
        Skipped => "skipped",
    }
}

string_enum! {
    /// Unified Outcome categories (`outcomes.kind`).
    pub enum OutcomeKind {
        Standard => "standard",
        Tracked => "tracked",
        ScheduledOnce => "scheduled_once",
        Todo => "todo",
        ExploreIdea => "explore_idea",
        Note => "note",
    }
}

string_enum! {
    /// Outcome planning/review thread role (`outcome_threads.role`).
    pub enum OutcomeThreadRole {
        Planner => "planner",
        Reviewer => "reviewer",
    }
}

string_enum! {
    /// Outcome contract revision lifecycle (`outcome_contract_revisions.status`).
    pub enum ContractRevisionStatus {
        Draft => "draft",
        PendingApproval => "pending_approval",
        Approved => "approved",
        Superseded => "superseded",
        Closed => "closed",
    }
}

string_enum! {
    /// Acceptance criterion verification strategy (`outcome_criteria.verification_method`).
    pub enum VerificationMethod {
        HumanReview => "human_review",
        DeterministicCheck => "deterministic_check",
    }
}

string_enum! {
    /// Work item execution actor type (`outcome_work_items.executor_type`).
    pub enum WorkItemExecutorType {
        Agent => "agent",
        Human => "human",
        RemoteDelegation => "remote_delegation",
    }
}

string_enum! {
    /// Human action receipt review status (`outcome_human_receipts.status`).
    pub enum HumanReceiptStatus {
        Submitted => "submitted",
        Accepted => "accepted",
        Rejected => "rejected",
    }
}

string_enum! {
    /// Outcome output artifact category (`outcome_outputs.kind`).
    pub enum OutcomeOutputKind {
        FinalResult => "final_result",
        File => "file",
    }
}

string_enum! {
    /// 5-tier evidence credibility scale (`outcome_evidence.credibility`).
    pub enum EvidenceCredibility {
        DeterministicCheck => "deterministic_check",
        HumanConfirmed => "human_confirmed",
        ExternalRecord => "external_record",
        AgentReport => "agent_report",
        AiPrereview => "ai_prereview",
    }
}

impl EvidenceCredibility {
    /// Higher rank means stronger credibility (5 = highest, 1 = lowest).
    pub const fn rank(&self) -> u8 {
        match self {
            Self::DeterministicCheck => 5,
            Self::HumanConfirmed => 4,
            Self::ExternalRecord => 3,
            Self::AgentReport => 2,
            Self::AiPrereview => 1,
        }
    }

    /// Whether this credibility tier can independently support a required PASS review.
    pub const fn can_independently_support_pass(&self) -> bool {
        matches!(
            self,
            Self::DeterministicCheck | Self::HumanConfirmed | Self::ExternalRecord
        )
    }
}

string_enum! {
    /// Outcome acceptance review verdict (`outcome_reviews.result`).
    pub enum ReviewResult {
        Pass => "PASS",
        Fail => "FAIL",
        Unverified => "UNVERIFIED",
        WaivedByApprovedChange => "WAIVED_BY_APPROVED_CHANGE",
    }
}

string_enum! {
    /// Outcome decision card lifecycle (`outcome_decisions.status`).
    pub enum DecisionStatus {
        Open => "open",
        Presented => "presented",
        Resolved => "resolved",
        Expired => "expired",
        Withdrawn => "withdrawn",
    }
}

string_enum! {
    /// Library entry category (`library_entries.kind`).
    pub enum LibraryEntryKind {
        Note => "note",
        File => "file",
    }
}

string_enum! {
    /// Library entry creator classification (`library_entries.origin`).
    pub enum LibraryOrigin {
        User => "user",
        Bot => "bot",
    }
}

string_enum! {
    /// Routine trigger mode (`routines.schedule_kind`).
    pub enum RoutineScheduleKind {
        Cron => "cron",
        Interval => "interval",
        Event => "event",
    }
}

string_enum! {
    /// Routine execution invocation mode (`routine_executions.kind`).
    pub enum RoutineExecutionKind {
        Scheduled => "scheduled",
        Test => "test",
    }
}

string_enum! {
    /// Plugin installation status (`plugin_installations.status`).
    pub enum PluginInstallationStatus {
        Installed => "installed",
        Error => "error",
    }
}

string_enum! {
    /// Plugin connection health state (`plugin_connections.status`).
    pub enum PluginConnectionStatus {
        Disconnected => "disconnected",
        NeedsAuth => "needs_auth",
        Ready => "ready",
        Error => "error",
        Revoked => "revoked",
    }
}

string_enum! {
    /// Plugin tool invocation status (`plugin_invocations.status`).
    pub enum PluginInvocationStatus {
        Running => "running",
        Completed => "completed",
        Failed => "failed",
    }
}

string_enum! {
    /// External messaging outbound delivery status (`external_outbound_deliveries.status`).
    pub enum ExternalOutboundStatus {
        Pending => "pending",
        Sending => "sending",
        Delivered => "delivered",
        Failed => "failed",
        Uncertain => "uncertain",
    }
}

string_enum! {
    /// High-risk approval gate category (`approval_requests.kind`).
    pub enum ApprovalKind {
        BitwardenRead => "bitwarden_read",
        ComputerNetworkPolicy => "computer_network_policy",
        ExternalDraft => "external_draft",
        HostAction => "host_action",
        ImessageSend => "imessage_send",
        RoutineWebhookSecret => "routine_webhook_secret",
    }
}

string_enum! {
    /// Approval request lifecycle (`approval_requests.status`).
    pub enum ApprovalStatus {
        VerificationPending => "verification_pending",
        ApprovalPending => "approval_pending",
        Pending => "pending",
        Approved => "approved",
        Denied => "denied",
        Expired => "expired",
        Consumed => "consumed",
    }
}

string_enum! {
    /// Realtime voice session lifecycle (`voice_sessions.status`).
    pub enum VoiceSessionStatus {
        Created => "created",
        Active => "active",
        Closing => "closing",
        Ended => "ended",
        Failed => "failed",
    }
}

string_enum! {
    /// Virtual computer allocation role (`computers.role`).
    pub enum ComputerRole {
        Default => "default",
        Dedicated => "dedicated",
        Ephemeral => "ephemeral",
    }
}

string_enum! {
    /// 7-state virtual computer lifecycle (`computers.lifecycle_state`).
    pub enum ComputerLifecycleState {
        Provisioning => "provisioning",
        Ready => "ready",
        Degraded => "degraded",
        Draining => "draining",
        Frozen => "frozen",
        Revoked => "revoked",
        Reclaimed => "reclaimed",
    }
}

string_enum! {
    /// Host machine form factor (`host_machines.device_kind`).
    pub enum HostDeviceKind {
        Desktop => "desktop",
        Mobile => "mobile",
    }
}

string_enum! {
    /// Model usage accounting completeness (`model_usage_records.accounting_status`).
    pub enum AccountingStatus {
        Known => "known",
        Unknown => "unknown",
        NotApplicable => "not_applicable",
    }
}

string_enum! {
    /// Enterprise collaboration direction (`enterprise_delegations.direction` / `enterprise_collab_events.direction`).
    pub enum CollabDirection {
        Inbound => "inbound",
        Outbound => "outbound",
    }
}

string_enum! {
    /// Managed enterprise asset category (`enterprise_assets.asset_kind`).
    pub enum EnterpriseAssetKind {
        TemplateProvenance => "template_provenance",
        EnterpriseSkill => "enterprise_skill",
        KnowledgeMount => "knowledge_mount",
        HandoverManifest => "handover_manifest",
    }
}

string_enum! {
    /// Portable Archive v1 source schema identifier.
    pub enum ArchiveSourceKind {
        BotseatV1 => "botseat_v1",
        BotseatV2 => "botseat_v2",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_enum_strings_and_credibility_rules() {
        assert_eq!(JobQueueName::BotWake.as_str(), "bot-wake");
        assert_eq!(
            "enterprise-collab".parse::<JobQueueName>().unwrap(),
            JobQueueName::EnterpriseCollab
        );
        assert!("unknown-queue".parse::<JobQueueName>().is_err());

        assert!(EvidenceCredibility::DeterministicCheck.can_independently_support_pass());
        assert!(EvidenceCredibility::HumanConfirmed.can_independently_support_pass());
        assert!(EvidenceCredibility::ExternalRecord.can_independently_support_pass());
        assert!(!EvidenceCredibility::AgentReport.can_independently_support_pass());
        assert!(!EvidenceCredibility::AiPrereview.can_independently_support_pass());
        assert!(
            EvidenceCredibility::DeterministicCheck.rank()
                > EvidenceCredibility::AiPrereview.rank()
        );
    }
}
