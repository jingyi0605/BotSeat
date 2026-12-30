//! Legacy v1 (119 real `botseat_*` Prisma tables) -> Portable Archive v1 (83-table canonical JSONL) exporter.
//! Uses real PostgreSQL physical table names (`botseat_*`) and explicit column mappings aligned with
//! `specs/002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md` §2.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use botseat_core::bot::{default_robot_look, is_valid_robot_color, is_valid_robot_icon};
use botseat_core::enums::ArchiveSourceKind;
use botseat_core::ids::sha256_hex;
use botseat_core::models::{JsonlFileDigest, PortableArchiveManifest};
use chrono::Utc;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::archive::legacy_crypto::{
    decrypt_legacy_apns_private_key, decrypt_legacy_voice_secret, encrypt_jsonb_secret,
};
use crate::archive::legacy_providers::{
    export_transcription_setting, extract_legacy_inference_providers,
};
use crate::archive::{
    ExportOptions, ExportSummary, PORTABLE_ARCHIVE_SCHEMA_VERSION, TOPOLOGICAL_TABLE_ORDER,
    encode_pg_bytea_hex, export_assets_from_entries, hash_directory_tree,
    topological_sort_self_ref,
};
use crate::crypto::{encrypt_secret, encryption_key_fingerprint};
use crate::error::DbError;

/// Authoritative complete list of all 119 legacy Prisma models and their real PG physical table names (`@@map`).
pub const ALL_119_LEGACY_MODEL_TABLES: &[(&str, &str)] = &[
    ("User", "botseat_user"),
    ("Account", "botseat_account"),
    ("Verification", "botseat_verification"),
    ("Session", "botseat_session"),
    (
        "ImageGenerationSettings",
        "botseat_image_generation_settings",
    ),
    ("TaskSettings", "botseat_task_settings"),
    ("WebSearchSettings", "botseat_web_search_settings"),
    ("WebFetchSettings", "botseat_web_fetch_settings"),
    ("WebToolProvider", "botseat_web_tool_provider"),
    (
        "AutomationWebhookSettings",
        "botseat_automation_webhook_settings",
    ),
    (
        "MessagesAllowedRecipient",
        "botseat_messages_allowed_recipient",
    ),
    (
        "ComputerDisplaySettings",
        "botseat_computer_display_settings",
    ),
    ("BrowserNetworkSettings", "botseat_browser_network_settings"),
    ("ComputerNetworkPolicy", "botseat_computer_network_policy"),
    ("ApnsSettings", "botseat_apns_settings"),
    ("UserLocation", "botseat_user_location"),
    ("UserTimeZoneSettings", "botseat_user_time_zone_settings"),
    ("FeatureSettings", "botseat_feature_settings"),
    (
        "NotificationPreferences",
        "botseat_notification_preferences",
    ),
    ("VoiceSettings", "botseat_voice_settings"),
    ("LibraryPreferences", "botseat_library_preferences"),
    ("NotificationPresence", "botseat_notification_presence"),
    ("IdempotencyRecord", "botseat_idempotency_record"),
    ("Bot", "botseat_bot"),
    ("BotConnectorState", "botseat_bot_connector_state"),
    ("BotIdentityRevision", "botseat_bot_identity_revision"),
    ("TodoItem", "botseat_todo_item"),
    ("MemoryFact", "botseat_memory_fact"),
    ("MemoryRevision", "botseat_memory_revision"),
    ("BotMemorySnapshot", "botseat_bot_memory_snapshot"),
    ("BotMemoryCuration", "botseat_bot_memory_curation"),
    ("MemoryReviewLease", "botseat_memory_review_lease"),
    ("SavedSkill", "botseat_saved_skill"),
    ("PluginPrivateSkill", "botseat_plugin_private_skill"),
    ("Channel", "botseat_channel"),
    ("ChannelMember", "botseat_channel_member"),
    ("ChannelMessage", "botseat_channel_message"),
    ("Message", "botseat_message"),
    ("Conversation", "botseat_conversation"),
    ("ChannelNotification", "botseat_channel_notification"),
    ("ChannelRound", "botseat_channel_round"),
    ("ChannelDelivery", "botseat_channel_delivery"),
    ("ChannelReadState", "botseat_channel_read_state"),
    ("GroupGoal", "botseat_group_goal"),
    ("GroupTask", "botseat_group_task"),
    ("GroupTaskRequest", "botseat_group_task_request"),
    ("ContextSession", "botseat_context_session"),
    ("ContextCompaction", "botseat_context_compaction"),
    ("ContextPromptSnapshot", "botseat_context_prompt_snapshot"),
    ("AgentFileState", "botseat_agent_file_state"),
    ("Run", "botseat_run"),
    ("RunItem", "botseat_run_item"),
    ("RunSideEffectRecord", "botseat_run_side_effect_record"),
    ("AutomationResult", "botseat_automation_result"),
    ("BotRunLease", "botseat_bot_run_lease"),
    ("RetiredAgent", "botseat_retired_agent"),
    ("Subagent", "botseat_subagent"),
    ("SubagentAttempt", "botseat_subagent_attempt"),
    ("Event", "botseat_event"),
    ("InboxEvent", "botseat_inbox_event"),
    ("OutboxDelivery", "botseat_outbox_delivery"),
    ("PushDevice", "botseat_push_device"),
    ("Outcome", "botseat_outcome"),
    ("OutcomeBrief", "botseat_outcome_brief"),
    ("ActivityDigest", "botseat_activity_digest"),
    ("OutcomeThread", "botseat_outcome_thread"),
    ("OutcomeThreadTurn", "botseat_outcome_thread_turn"),
    (
        "OutcomeContractRevision",
        "botseat_outcome_contract_revision",
    ),
    (
        "OutcomeAcceptanceCriterion",
        "botseat_outcome_acceptance_criterion",
    ),
    ("OutcomeWorkItem", "botseat_outcome_work_item"),
    (
        "OutcomeHumanActionCard",
        "botseat_outcome_human_action_card",
    ),
    ("OutcomeHumanReceipt", "botseat_outcome_human_receipt"),
    ("OutcomeOutput", "botseat_outcome_output"),
    ("OutcomeEvidence", "botseat_outcome_evidence"),
    ("OutcomeReview", "botseat_outcome_review"),
    ("OutcomeDecision", "botseat_outcome_decision"),
    ("OutcomeAutoAcceptRule", "botseat_outcome_auto_accept_rule"),
    ("LibraryEntry", "botseat_library_entry"),
    ("LibraryOutcomeLink", "botseat_library_outcome_link"),
    ("Routine", "botseat_routine"),
    ("RoutineRevision", "botseat_routine_revision"),
    ("RoutineExecution", "botseat_routine_execution"),
    ("AutomationWebhook", "botseat_automation_webhook"),
    ("CalendarFeedToken", "botseat_calendar_feed_token"),
    ("CalendarSyncAccount", "botseat_calendar_sync_account"),
    ("CalendarSyncResource", "botseat_calendar_sync_resource"),
    ("SearchDocument", "botseat_search_document"),
    ("PluginSource", "botseat_plugin_source"),
    ("PluginInstallation", "botseat_plugin_installation"),
    ("PluginDraft", "botseat_plugin_draft"),
    ("PluginConnection", "botseat_plugin_connection"),
    ("PluginInvocation", "botseat_plugin_invocation"),
    ("PluginWorkItem", "botseat_plugin_work_item"),
    ("PluginActivity", "botseat_plugin_activity"),
    (
        "PluginNotificationSubscription",
        "botseat_plugin_notification_subscription",
    ),
    ("ConnectorFileTransfer", "botseat_connector_file_transfer"),
    (
        "ExternalMessagingBinding",
        "botseat_external_messaging_binding",
    ),
    ("ExternalChannelMapping", "botseat_external_channel_mapping"),
    ("ExternalMessageReceipt", "botseat_external_message_receipt"),
    (
        "ExternalOutboundDelivery",
        "botseat_external_outbound_delivery",
    ),
    ("BitwardenReadApproval", "botseat_bitwarden_read_approval"),
    (
        "ComputerNetworkPolicyApproval",
        "botseat_computer_network_policy_approval",
    ),
    ("ProcessSecret", "botseat_process_secret"),
    ("VoiceSession", "botseat_voice_session"),
    ("VoiceTurn", "botseat_voice_turn"),
    ("Computer", "botseat_computer"),
    ("HostMachine", "botseat_host_machine"),
    ("HostMachineGrant", "botseat_host_machine_grant"),
    ("ModelUsageRecord", "botseat_model_usage_record"),
    ("BotHandoverRecord", "botseat_bot_handover_record"),
    (
        "EnterpriseChannelBinding",
        "botseat_enterprise_channel_binding",
    ),
    ("EnterpriseDelegation", "botseat_enterprise_delegation"),
    (
        "EnterpriseDelegationAutoAcceptRule",
        "botseat_enterprise_delegation_auto_accept_rule",
    ),
    (
        "EnterpriseCollabInboxEvent",
        "botseat_enterprise_collab_inbox_event",
    ),
    ("EnterpriseCollabOutbox", "botseat_enterprise_collab_outbox"),
    ("TemplateProvenance", "botseat_template_provenance"),
    (
        "OutcomeHandoverManifest",
        "botseat_outcome_handover_manifest",
    ),
    (
        "EnterpriseSkillInstallation",
        "botseat_enterprise_skill_installation",
    ),
    (
        "EnterpriseKnowledgeMount",
        "botseat_enterprise_knowledge_mount",
    ),
];

/// Convenience slice of all 119 legacy Prisma model names.
pub const ALL_119_LEGACY_MODELS: &[&str] = &[
    "User",
    "Account",
    "Verification",
    "Session",
    "ImageGenerationSettings",
    "TaskSettings",
    "WebSearchSettings",
    "WebFetchSettings",
    "WebToolProvider",
    "AutomationWebhookSettings",
    "MessagesAllowedRecipient",
    "ComputerDisplaySettings",
    "BrowserNetworkSettings",
    "ComputerNetworkPolicy",
    "ApnsSettings",
    "UserLocation",
    "UserTimeZoneSettings",
    "FeatureSettings",
    "NotificationPreferences",
    "VoiceSettings",
    "LibraryPreferences",
    "NotificationPresence",
    "IdempotencyRecord",
    "Bot",
    "BotConnectorState",
    "BotIdentityRevision",
    "TodoItem",
    "MemoryFact",
    "MemoryRevision",
    "BotMemorySnapshot",
    "BotMemoryCuration",
    "MemoryReviewLease",
    "SavedSkill",
    "PluginPrivateSkill",
    "Channel",
    "ChannelMember",
    "ChannelMessage",
    "Message",
    "Conversation",
    "ChannelNotification",
    "ChannelRound",
    "ChannelDelivery",
    "ChannelReadState",
    "GroupGoal",
    "GroupTask",
    "GroupTaskRequest",
    "ContextSession",
    "ContextCompaction",
    "ContextPromptSnapshot",
    "AgentFileState",
    "Run",
    "RunItem",
    "RunSideEffectRecord",
    "AutomationResult",
    "BotRunLease",
    "RetiredAgent",
    "Subagent",
    "SubagentAttempt",
    "Event",
    "InboxEvent",
    "OutboxDelivery",
    "PushDevice",
    "Outcome",
    "OutcomeBrief",
    "ActivityDigest",
    "OutcomeThread",
    "OutcomeThreadTurn",
    "OutcomeContractRevision",
    "OutcomeAcceptanceCriterion",
    "OutcomeWorkItem",
    "OutcomeHumanActionCard",
    "OutcomeHumanReceipt",
    "OutcomeOutput",
    "OutcomeEvidence",
    "OutcomeReview",
    "OutcomeDecision",
    "OutcomeAutoAcceptRule",
    "LibraryEntry",
    "LibraryOutcomeLink",
    "Routine",
    "RoutineRevision",
    "RoutineExecution",
    "AutomationWebhook",
    "CalendarFeedToken",
    "CalendarSyncAccount",
    "CalendarSyncResource",
    "SearchDocument",
    "PluginSource",
    "PluginInstallation",
    "PluginDraft",
    "PluginConnection",
    "PluginInvocation",
    "PluginWorkItem",
    "PluginActivity",
    "PluginNotificationSubscription",
    "ConnectorFileTransfer",
    "ExternalMessagingBinding",
    "ExternalChannelMapping",
    "ExternalMessageReceipt",
    "ExternalOutboundDelivery",
    "BitwardenReadApproval",
    "ComputerNetworkPolicyApproval",
    "ProcessSecret",
    "VoiceSession",
    "VoiceTurn",
    "Computer",
    "HostMachine",
    "HostMachineGrant",
    "ModelUsageRecord",
    "BotHandoverRecord",
    "EnterpriseChannelBinding",
    "EnterpriseDelegation",
    "EnterpriseDelegationAutoAcceptRule",
    "EnterpriseCollabInboxEvent",
    "EnterpriseCollabOutbox",
    "TemplateProvenance",
    "OutcomeHandoverManifest",
    "EnterpriseSkillInstallation",
    "EnterpriseKnowledgeMount",
];

/// Legacy models explicitly declared non-migrated by product decision (users re-login / re-verify).
pub const LEGACY_EXPLICITLY_SKIPPED_MODELS: &[&str] = &["Session", "Verification"];

struct LegacyTableSpec {
    model: &'static str,
    pg_table: &'static str,
    target_table: &'static str,
    order_by: Option<&'static str>,
}

/// Direct / explicitly transformed legacy PG tables (`botseat_*`).
const LEGACY_DIRECT_TABLES: &[LegacyTableSpec] = &[
    LegacyTableSpec {
        model: "User",
        pg_table: "botseat_user",
        target_table: "users",
        order_by: None,
    },
    LegacyTableSpec {
        model: "NotificationPresence",
        pg_table: "botseat_notification_presence",
        target_table: "notification_presences",
        order_by: None,
    },
    LegacyTableSpec {
        model: "IdempotencyRecord",
        pg_table: "botseat_idempotency_record",
        target_table: "idempotency_keys",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Bot",
        pg_table: "botseat_bot",
        target_table: "bots",
        order_by: None,
    },
    LegacyTableSpec {
        model: "BotIdentityRevision",
        pg_table: "botseat_bot_identity_revision",
        target_table: "bot_identity_revisions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "TodoItem",
        pg_table: "botseat_todo_item",
        target_table: "bot_todo_items",
        order_by: None,
    },
    LegacyTableSpec {
        model: "MemoryFact",
        pg_table: "botseat_memory_fact",
        target_table: "memory_facts",
        order_by: None,
    },
    LegacyTableSpec {
        model: "MemoryRevision",
        pg_table: "botseat_memory_revision",
        target_table: "memory_revisions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "BotMemorySnapshot",
        pg_table: "botseat_bot_memory_snapshot",
        target_table: "memory_snapshots",
        order_by: None,
    },
    LegacyTableSpec {
        model: "BotMemoryCuration",
        pg_table: "botseat_bot_memory_curation",
        target_table: "memory_curations",
        order_by: None,
    },
    LegacyTableSpec {
        model: "SavedSkill",
        pg_table: "botseat_saved_skill",
        target_table: "saved_skills",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Channel",
        pg_table: "botseat_channel",
        target_table: "channels",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ChannelMember",
        pg_table: "botseat_channel_member",
        target_table: "channel_members",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ChannelMessage",
        pg_table: "botseat_channel_message",
        target_table: "channel_messages",
        order_by: Some("sequence ASC"),
    },
    LegacyTableSpec {
        model: "ChannelNotification",
        pg_table: "botseat_channel_notification",
        target_table: "channel_notifications",
        order_by: Some("sequence ASC"),
    },
    LegacyTableSpec {
        model: "ChannelRound",
        pg_table: "botseat_channel_round",
        target_table: "channel_rounds",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ChannelDelivery",
        pg_table: "botseat_channel_delivery",
        target_table: "channel_deliveries",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ChannelReadState",
        pg_table: "botseat_channel_read_state",
        target_table: "channel_read_states",
        order_by: None,
    },
    LegacyTableSpec {
        model: "GroupGoal",
        pg_table: "botseat_group_goal",
        target_table: "group_goals",
        order_by: None,
    },
    LegacyTableSpec {
        model: "GroupTask",
        pg_table: "botseat_group_task",
        target_table: "group_tasks",
        order_by: None,
    },
    LegacyTableSpec {
        model: "GroupTaskRequest",
        pg_table: "botseat_group_task_request",
        target_table: "group_task_requests",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ContextSession",
        pg_table: "botseat_context_session",
        target_table: "context_sessions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Run",
        pg_table: "botseat_run",
        target_table: "runs",
        order_by: None,
    },
    LegacyTableSpec {
        model: "RunItem",
        pg_table: "botseat_run_item",
        target_table: "run_items",
        order_by: Some("created_at ASC, id ASC"),
    },
    LegacyTableSpec {
        model: "RunSideEffectRecord",
        pg_table: "botseat_run_side_effect_record",
        target_table: "run_side_effects",
        order_by: None,
    },
    LegacyTableSpec {
        model: "AutomationResult",
        pg_table: "botseat_automation_result",
        target_table: "automation_results",
        order_by: None,
    },
    LegacyTableSpec {
        model: "BotRunLease",
        pg_table: "botseat_bot_run_lease",
        target_table: "bot_run_leases",
        order_by: None,
    },
    LegacyTableSpec {
        model: "RetiredAgent",
        pg_table: "botseat_retired_agent",
        target_table: "retired_agents",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Subagent",
        pg_table: "botseat_subagent",
        target_table: "subagents",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Event",
        pg_table: "botseat_event",
        target_table: "events",
        order_by: Some("sequence ASC"),
    },
    LegacyTableSpec {
        model: "OutboxDelivery",
        pg_table: "botseat_outbox_delivery",
        target_table: "outbox_deliveries",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PushDevice",
        pg_table: "botseat_push_device",
        target_table: "push_devices",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Outcome",
        pg_table: "botseat_outcome",
        target_table: "outcomes",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeThread",
        pg_table: "botseat_outcome_thread",
        target_table: "outcome_threads",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeThreadTurn",
        pg_table: "botseat_outcome_thread_turn",
        target_table: "outcome_thread_turns",
        order_by: Some("created_at ASC, id ASC"),
    },
    LegacyTableSpec {
        model: "OutcomeContractRevision",
        pg_table: "botseat_outcome_contract_revision",
        target_table: "outcome_contract_revisions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeAcceptanceCriterion",
        pg_table: "botseat_outcome_acceptance_criterion",
        target_table: "outcome_criteria",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeWorkItem",
        pg_table: "botseat_outcome_work_item",
        target_table: "outcome_work_items",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeHumanActionCard",
        pg_table: "botseat_outcome_human_action_card",
        target_table: "outcome_human_action_cards",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeHumanReceipt",
        pg_table: "botseat_outcome_human_receipt",
        target_table: "outcome_human_receipts",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeOutput",
        pg_table: "botseat_outcome_output",
        target_table: "outcome_outputs",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeEvidence",
        pg_table: "botseat_outcome_evidence",
        target_table: "outcome_evidence",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeReview",
        pg_table: "botseat_outcome_review",
        target_table: "outcome_reviews",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeDecision",
        pg_table: "botseat_outcome_decision",
        target_table: "outcome_decisions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "OutcomeAutoAcceptRule",
        pg_table: "botseat_outcome_auto_accept_rule",
        target_table: "outcome_auto_accept_rules",
        order_by: None,
    },
    LegacyTableSpec {
        model: "LibraryEntry",
        pg_table: "botseat_library_entry",
        target_table: "library_entries",
        order_by: None,
    },
    LegacyTableSpec {
        model: "Routine",
        pg_table: "botseat_routine",
        target_table: "routines",
        order_by: None,
    },
    LegacyTableSpec {
        model: "RoutineRevision",
        pg_table: "botseat_routine_revision",
        target_table: "routine_revisions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "RoutineExecution",
        pg_table: "botseat_routine_execution",
        target_table: "routine_executions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "AutomationWebhook",
        pg_table: "botseat_automation_webhook",
        target_table: "automation_webhooks",
        order_by: None,
    },
    LegacyTableSpec {
        model: "CalendarFeedToken",
        pg_table: "botseat_calendar_feed_token",
        target_table: "calendar_feeds",
        order_by: None,
    },
    LegacyTableSpec {
        model: "CalendarSyncAccount",
        pg_table: "botseat_calendar_sync_account",
        target_table: "calendar_sync_accounts",
        order_by: None,
    },
    LegacyTableSpec {
        model: "SearchDocument",
        pg_table: "botseat_search_document",
        target_table: "search_documents",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginSource",
        pg_table: "botseat_plugin_source",
        target_table: "plugin_sources",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginInstallation",
        pg_table: "botseat_plugin_installation",
        target_table: "plugin_installations",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginDraft",
        pg_table: "botseat_plugin_draft",
        target_table: "plugin_drafts",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginConnection",
        pg_table: "botseat_plugin_connection",
        target_table: "plugin_connections",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginInvocation",
        pg_table: "botseat_plugin_invocation",
        target_table: "plugin_invocations",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginWorkItem",
        pg_table: "botseat_plugin_work_item",
        target_table: "plugin_work_items",
        order_by: None,
    },
    LegacyTableSpec {
        model: "PluginActivity",
        pg_table: "botseat_plugin_activity",
        target_table: "plugin_activities",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ExternalMessagingBinding",
        pg_table: "botseat_external_messaging_binding",
        target_table: "external_messaging_bindings",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ExternalChannelMapping",
        pg_table: "botseat_external_channel_mapping",
        target_table: "external_channel_mappings",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ExternalMessageReceipt",
        pg_table: "botseat_external_message_receipt",
        target_table: "external_message_receipts",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ExternalOutboundDelivery",
        pg_table: "botseat_external_outbound_delivery",
        target_table: "external_outbound_deliveries",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ProcessSecret",
        pg_table: "botseat_process_secret",
        target_table: "process_secrets",
        order_by: None,
    },
    LegacyTableSpec {
        model: "VoiceSession",
        pg_table: "botseat_voice_session",
        target_table: "voice_sessions",
        order_by: None,
    },
    LegacyTableSpec {
        model: "VoiceTurn",
        pg_table: "botseat_voice_turn",
        target_table: "voice_turns",
        order_by: Some("created_at ASC, id ASC"),
    },
    LegacyTableSpec {
        model: "Computer",
        pg_table: "botseat_computer",
        target_table: "computers",
        order_by: None,
    },
    LegacyTableSpec {
        model: "HostMachine",
        pg_table: "botseat_host_machine",
        target_table: "host_machines",
        order_by: None,
    },
    LegacyTableSpec {
        model: "HostMachineGrant",
        pg_table: "botseat_host_machine_grant",
        target_table: "host_machine_grants",
        order_by: None,
    },
    LegacyTableSpec {
        model: "ModelUsageRecord",
        pg_table: "botseat_model_usage_record",
        target_table: "model_usage_records",
        order_by: None,
    },
    LegacyTableSpec {
        model: "BotHandoverRecord",
        pg_table: "botseat_bot_handover_record",
        target_table: "bot_handovers",
        order_by: None,
    },
    LegacyTableSpec {
        model: "EnterpriseChannelBinding",
        pg_table: "botseat_enterprise_channel_binding",
        target_table: "enterprise_channel_bindings",
        order_by: None,
    },
    LegacyTableSpec {
        model: "EnterpriseDelegation",
        pg_table: "botseat_enterprise_delegation",
        target_table: "enterprise_delegations",
        order_by: None,
    },
    LegacyTableSpec {
        model: "EnterpriseDelegationAutoAcceptRule",
        pg_table: "botseat_enterprise_delegation_auto_accept_rule",
        target_table: "enterprise_delegation_rules",
        order_by: None,
    },
];

/// Legacy singleton settings tables folded into `03 system_settings`.
const LEGACY_SETTINGS_SINGLETONS: &[(&str, &str, &str)] = &[
    (
        "ImageGenerationSettings",
        "botseat_image_generation_settings",
        "image_generation",
    ),
    ("TaskSettings", "botseat_task_settings", "tasks"),
    (
        "WebSearchSettings",
        "botseat_web_search_settings",
        "web_search",
    ),
    (
        "WebFetchSettings",
        "botseat_web_fetch_settings",
        "web_fetch",
    ),
    (
        "AutomationWebhookSettings",
        "botseat_automation_webhook_settings",
        "automation_webhook_settings",
    ),
    (
        "ComputerDisplaySettings",
        "botseat_computer_display_settings",
        "computer_display",
    ),
    (
        "BrowserNetworkSettings",
        "botseat_browser_network_settings",
        "browser_network",
    ),
    (
        "ComputerNetworkPolicy",
        "botseat_computer_network_policy",
        "computer_network_policy",
    ),
    ("ApnsSettings", "botseat_apns_settings", "apns"),
    ("UserLocation", "botseat_user_location", "user_location"),
    (
        "UserTimeZoneSettings",
        "botseat_user_time_zone_settings",
        "user_time_zone",
    ),
    ("FeatureSettings", "botseat_feature_settings", "features"),
    (
        "NotificationPreferences",
        "botseat_notification_preferences",
        "notification_preferences",
    ),
    ("VoiceSettings", "botseat_voice_settings", "voice"),
    (
        "LibraryPreferences",
        "botseat_library_preferences",
        "library_preferences",
    ),
];

/// Legacy multi-row settings tables folded into `03 system_settings`.
const LEGACY_SETTINGS_COLLECTIONS: &[(&str, &str, &str, &str)] = &[
    (
        "WebToolProvider",
        "botseat_web_tool_provider",
        "web_tool_providers",
        "providers",
    ),
    (
        "MessagesAllowedRecipient",
        "botseat_messages_allowed_recipient",
        "messages_allowed_recipients",
        "recipients",
    ),
];

/// Legacy folded / multi-to-one models handled by dedicated adapters.
const LEGACY_FOLDED_MODELS: &[(&str, &str)] = &[
    ("Account", "botseat_account"),
    ("BotConnectorState", "botseat_bot_connector_state"),
    ("MemoryReviewLease", "botseat_memory_review_lease"),
    ("PluginPrivateSkill", "botseat_plugin_private_skill"),
    ("Conversation", "botseat_conversation"),
    ("Message", "botseat_message"),
    ("ContextCompaction", "botseat_context_compaction"),
    ("ContextPromptSnapshot", "botseat_context_prompt_snapshot"),
    ("AgentFileState", "botseat_agent_file_state"),
    ("SubagentAttempt", "botseat_subagent_attempt"),
    ("InboxEvent", "botseat_inbox_event"),
    ("OutcomeBrief", "botseat_outcome_brief"),
    ("ActivityDigest", "botseat_activity_digest"),
    ("LibraryOutcomeLink", "botseat_library_outcome_link"),
    ("CalendarSyncResource", "botseat_calendar_sync_resource"),
    (
        "PluginNotificationSubscription",
        "botseat_plugin_notification_subscription",
    ),
    ("ConnectorFileTransfer", "botseat_connector_file_transfer"),
    ("BitwardenReadApproval", "botseat_bitwarden_read_approval"),
    (
        "ComputerNetworkPolicyApproval",
        "botseat_computer_network_policy_approval",
    ),
    (
        "EnterpriseCollabInboxEvent",
        "botseat_enterprise_collab_inbox_event",
    ),
    ("EnterpriseCollabOutbox", "botseat_enterprise_collab_outbox"),
    ("TemplateProvenance", "botseat_template_provenance"),
    (
        "OutcomeHandoverManifest",
        "botseat_outcome_handover_manifest",
    ),
    (
        "EnterpriseSkillInstallation",
        "botseat_enterprise_skill_installation",
    ),
    (
        "EnterpriseKnowledgeMount",
        "botseat_enterprise_knowledge_mount",
    ),
];

/// Returns the complete set of all legacy Prisma model names handled (converted or explicitly skipped).
pub fn all_handled_legacy_models() -> BTreeSet<&'static str> {
    let mut set = BTreeSet::new();
    for m in LEGACY_DIRECT_TABLES {
        set.insert(m.model);
    }
    for &(m, _, _) in LEGACY_SETTINGS_SINGLETONS {
        set.insert(m);
    }
    for &(m, _, _, _) in LEGACY_SETTINGS_COLLECTIONS {
        set.insert(m);
    }
    for &(m, _) in LEGACY_FOLDED_MODELS {
        set.insert(m);
    }
    for &m in LEGACY_EXPLICITLY_SKIPPED_MODELS {
        set.insert(m);
    }
    set
}

/// Shared lookup context constructed during a single legacy v1 snapshot export.
struct LegacyExportCtx<'a> {
    source_secret: &'a [u8],
    auth_secret: &'a [u8],
    control_token: Option<&'a [u8]>,
    asset_root: Option<&'a Path>,
    agent_data_root: Option<&'a Path>,
    default_owner_id: String,
    installation_plugin_keys: HashMap<String, String>,
    connection_platforms: HashMap<String, String>,
    known_context_sessions: HashSet<String>,
    group_channel_ids: HashSet<String>,
    skipped_routine_ids: HashSet<String>,
    first_criterion_by_revision: HashMap<String, String>,
    known_assets: HashSet<String>,
    asset_entries: Vec<(String, String, i64)>,
    extra_asset_files: HashMap<String, PathBuf>,
    new_assets: Vec<Value>,
    run_item_seq: HashMap<String, i32>,
    thread_turn_seq: HashMap<String, i32>,
    voice_turn_seq: HashMap<String, i32>,
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn extract_sha256_from_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let candidate = trimmed.strip_prefix("asset:").unwrap_or(trimmed);
    if is_valid_sha256_hex(candidate) {
        Some(candidate.to_ascii_lowercase())
    } else {
        None
    }
}

impl<'a> LegacyExportCtx<'a> {
    fn register_asset_sha(
        &mut self,
        sha: String,
        mut byte_size: i64,
        mut mime_type: String,
        original_name: Value,
        storage_path: Option<String>,
    ) -> String {
        if (byte_size <= 0 || mime_type == "application/octet-stream")
            && let Some(root) = self.asset_root
        {
            // Read OutcomeGo's `<assetId>.json` sidecar or stat `<assetId>.blob` when metadata is sparse.
            let meta_path = root.join(format!("{sha}.json"));
            if let Ok(raw) = std::fs::read(&meta_path)
                && let Ok(meta) = serde_json::from_slice::<Value>(&raw)
            {
                if byte_size <= 0
                    && let Some(sz) = meta.get("byteSize").and_then(Value::as_i64)
                {
                    byte_size = sz;
                }
                if mime_type == "application/octet-stream"
                    && let Some(mt) = meta.get("mimeType").and_then(Value::as_str)
                    && !mt.is_empty()
                {
                    mime_type = mt.to_owned();
                }
            }
            if byte_size <= 0 {
                for candidate in [
                    root.join(format!("{sha}.blob")),
                    if sha.len() >= 2 {
                        root.join(&sha[0..2]).join(&sha)
                    } else {
                        root.join(&sha)
                    },
                    root.join(&sha),
                ] {
                    if let Ok(m) = std::fs::metadata(&candidate)
                        && m.is_file()
                    {
                        byte_size = m.len() as i64;
                        break;
                    }
                }
            }
        }

        let resolved_path = storage_path.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            if sha.len() >= 2 {
                format!("{}/{sha}", &sha[0..2])
            } else {
                sha.clone()
            }
        });

        if self.known_assets.insert(sha.clone()) {
            let now_val = json!(Utc::now());
            self.new_assets.push(json!({
                "sha256": sha,
                "byte_size": byte_size,
                "mime_type": mime_type,
                "original_name": original_name,
                "storage_path": resolved_path,
                "ref_count": 1,
                "created_at": now_val,
                "last_accessed_at": now_val,
            }));
            self.asset_entries
                .push((sha.clone(), resolved_path, byte_size));
        }
        sha
    }

    fn register_asset_from_ref(&mut self, asset_ref: &Value) -> Option<String> {
        if let Some(s) = asset_ref.as_str() {
            let sha = extract_sha256_from_str(s)?;
            return Some(self.register_asset_sha(
                sha,
                0,
                "application/octet-stream".to_owned(),
                Value::Null,
                None,
            ));
        }
        let obj = asset_ref.as_object()?;
        let sha = obj
            .get("sha256")
            .or_else(|| obj.get("assetId"))
            .or_else(|| obj.get("asset_id"))
            .and_then(Value::as_str)
            .and_then(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(
                        trimmed
                            .strip_prefix("asset:")
                            .unwrap_or(trimmed)
                            .to_ascii_lowercase(),
                    )
                }
            })
            .or_else(|| {
                obj.get("assetRef")
                    .or_else(|| obj.get("asset_ref"))
                    .and_then(Value::as_str)
                    .and_then(extract_sha256_from_str)
            })?;
        if sha.is_empty() {
            return None;
        }
        let byte_size = obj
            .get("byteSize")
            .or_else(|| obj.get("byte_size"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let storage_path = obj
            .get("storagePath")
            .or_else(|| obj.get("storage_path"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mime_type = obj
            .get("mimeType")
            .or_else(|| obj.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream")
            .to_owned();
        let original_name = obj
            .get("originalName")
            .or_else(|| obj.get("original_name"))
            .or_else(|| obj.get("fileName"))
            .or_else(|| obj.get("file_name"))
            .cloned()
            .unwrap_or(Value::Null);
        Some(self.register_asset_sha(sha, byte_size, mime_type, original_name, storage_path))
    }

    fn register_assets_from_array(&mut self, val: &Value) {
        if let Some(arr) = val.as_array() {
            for item in arr {
                let _ = self.register_asset_from_ref(item);
            }
        }
    }
}

pub async fn export_legacy_v1(
    pool: &PgPool,
    archive_dir: &Path,
    opts: &ExportOptions,
) -> Result<ExportSummary, DbError> {
    export_for_transfer(pool, archive_dir, opts, &opts.auth_secret).await
}

/// Decode legacy credentials locally and encrypt the archive with a separate transfer key.
pub async fn export_for_transfer(
    pool: &PgPool,
    archive_dir: &Path,
    opts: &ExportOptions,
    archive_key: &[u8],
) -> Result<ExportSummary, DbError> {
    export_for_transfer_with_progress(pool, archive_dir, opts, archive_key, |_, _| {}).await
}

/// Same as `export_for_transfer`, with fine-grained stage progress callbacks `(percent, message)`
/// covering table snapshot reads (`0..50%`), JSONL serialization (`50..78%`), asset packaging
/// (`78..90%`), and workspace digest hashing (`90..100%`).
pub async fn export_for_transfer_with_progress<F>(
    pool: &PgPool,
    archive_dir: &Path,
    opts: &ExportOptions,
    archive_key: &[u8],
    mut on_progress: F,
) -> Result<ExportSummary, DbError>
where
    F: FnMut(f64, String),
{
    on_progress(
        2.0,
        "Opening consistent read-only snapshot on OutcomeGo database".to_owned(),
    );
    let data_dir = archive_dir.join("data");
    let assets_out_dir = archive_dir.join("assets");
    tokio::fs::create_dir_all(&data_dir).await?;
    tokio::fs::create_dir_all(&assets_out_dir).await?;

    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let snapshot_txid: String = sqlx::query_scalar("SELECT pg_current_snapshot()::text")
        .fetch_one(&mut *tx)
        .await?;

    let pg_tables: Vec<String> =
        sqlx::query_scalar("SELECT tablename FROM pg_tables WHERE schemaname = 'public'")
            .fetch_all(&mut *tx)
            .await?;
    let existing_tables = LegacyTableMap::from_pg_tables(pg_tables);

    let mut bucketed: BTreeMap<String, Vec<Value>> = BTreeMap::new();

    // Pre-pass: read users, plugin installations, plugin connections, conversations & context_sessions
    // so downstream rows have exact lookup maps (zero guesswork or orphaned FKs).
    let raw_users = if existing_tables.contains("botseat_user") {
        fetch_pg_rows(&mut tx, &existing_tables, "botseat_user", None).await?
    } else {
        Vec::new()
    };
    let default_owner_id = raw_users
        .first()
        .and_then(|u| u.get("id").and_then(Value::as_str))
        .unwrap_or("local-owner")
        .to_owned();

    let mut installation_plugin_keys = HashMap::new();
    if existing_tables.contains("botseat_plugin_installation") {
        for r in fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_plugin_installation",
            None,
        )
        .await?
        {
            if let (Some(id), Some(pk)) = (
                r.get("id").and_then(Value::as_str),
                r.get("plugin_key").and_then(Value::as_str),
            ) {
                installation_plugin_keys.insert(id.to_owned(), pk.to_owned());
            }
        }
    }

    let mut connection_platforms = HashMap::new();
    if existing_tables.contains("botseat_plugin_connection") {
        for r in fetch_pg_rows(&mut tx, &existing_tables, "botseat_plugin_connection", None).await?
        {
            if let Some(id) = r.get("id").and_then(Value::as_str) {
                let plat = r
                    .get("connector_key")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        r.get("installation_id")
                            .and_then(Value::as_str)
                            .and_then(|iid| installation_plugin_keys.get(iid).map(String::as_str))
                    })
                    .unwrap_or("external");
                connection_platforms.insert(id.to_owned(), plat.to_owned());
            }
        }
    }

    let mut known_context_sessions = HashSet::new();
    for tbl in ["botseat_conversation", "botseat_context_session"] {
        if existing_tables.contains(tbl) {
            for r in fetch_pg_rows(&mut tx, &existing_tables, tbl, None).await? {
                if let Some(id) = r.get("id").and_then(Value::as_str) {
                    known_context_sessions.insert(id.to_owned());
                }
            }
        }
    }

    let mut group_channel_ids = HashSet::new();
    if existing_tables.contains("botseat_channel") {
        for r in fetch_pg_rows(&mut tx, &existing_tables, "botseat_channel", None).await? {
            if r.get("kind").and_then(Value::as_str) == Some("group")
                && let Some(id) = r.get("id").and_then(Value::as_str)
            {
                group_channel_ids.insert(id.to_owned());
            }
        }
    }

    let mut skipped_routine_ids = HashSet::new();
    if existing_tables.contains("botseat_routine") {
        for r in fetch_pg_rows(&mut tx, &existing_tables, "botseat_routine", None).await? {
            if r.get("deleted_at").is_some_and(|v| !v.is_null())
                && let Some(id) = r.get("id").and_then(Value::as_str)
            {
                skipped_routine_ids.insert(id.to_owned());
            }
        }
    }

    let mut first_criterion_by_revision = HashMap::new();
    if existing_tables.contains("botseat_outcome_acceptance_criterion") {
        for r in fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_outcome_acceptance_criterion",
            Some("ordinal ASC, id ASC"),
        )
        .await?
        {
            if let (Some(rev_id), Some(cid)) = (
                r.get("contract_revision_id").and_then(Value::as_str),
                r.get("id").and_then(Value::as_str),
            ) {
                first_criterion_by_revision
                    .entry(rev_id.to_owned())
                    .or_insert_with(|| cid.to_owned());
            }
        }
    }

    let mut ctx = LegacyExportCtx {
        source_secret: &opts.auth_secret,
        auth_secret: archive_key,
        control_token: opts.control_token.as_deref(),
        asset_root: opts.asset_root.as_deref(),
        agent_data_root: opts.agent_data_root.as_deref(),
        default_owner_id,
        installation_plugin_keys,
        connection_platforms,
        known_context_sessions,
        group_channel_ids,
        skipped_routine_ids,
        first_criterion_by_revision,
        known_assets: HashSet::new(),
        asset_entries: Vec::new(),
        extra_asset_files: HashMap::new(),
        new_assets: Vec::new(),
        run_item_seq: HashMap::new(),
        thread_turn_seq: HashMap::new(),
        voice_turn_seq: HashMap::new(),
    };

    // Optional legacy `inference_providers` / `assets` if present in a custom legacy fixture
    for &(opt_tbl, target_tbl) in &[
        ("botseat_inference_provider", "inference_providers"),
        ("botseat_asset", "assets"),
    ] {
        if existing_tables.contains(opt_tbl) {
            let rows = fetch_pg_rows(&mut tx, &existing_tables, opt_tbl, None).await?;
            for r in rows {
                if target_tbl == "assets"
                    && let Some(sha) = r.get("sha256").and_then(Value::as_str)
                {
                    let size = r.get("byte_size").and_then(Value::as_i64).unwrap_or(0);
                    let path = r
                        .get("storage_path")
                        .and_then(Value::as_str)
                        .unwrap_or(sha)
                        .to_owned();
                    ctx.known_assets.insert(sha.to_owned());
                    ctx.asset_entries.push((sha.to_owned(), path, size));
                }
                bucketed.entry(target_tbl.to_owned()).or_default().push(r);
            }
        }
    }

    // 1. Transform all 75 direct legacy PG tables (`botseat_*`) with explicit column adapters.
    let direct_total = LEGACY_DIRECT_TABLES.len().max(1);
    let mut last_export_emit = std::time::Instant::now();
    for (idx, spec) in LEGACY_DIRECT_TABLES.iter().enumerate() {
        if !existing_tables.contains(spec.pg_table) {
            continue;
        }
        let rows = fetch_pg_rows(&mut tx, &existing_tables, spec.pg_table, spec.order_by).await?;
        let target_rows = bucketed.entry(spec.target_table.to_owned()).or_default();
        for raw in rows {
            if let Some(transformed) = transform_direct_table_row(spec.model, raw, &mut ctx)? {
                target_rows.push(transformed);
            }
        }
        if last_export_emit.elapsed() >= std::time::Duration::from_millis(250)
            || idx + 1 == LEGACY_DIRECT_TABLES.len()
        {
            let pct = 5.0 + 35.0 * ((idx + 1) as f64 / direct_total as f64);
            on_progress(
                pct,
                format!(
                    "Reading legacy tables ({}/{}: {})",
                    idx + 1,
                    LEGACY_DIRECT_TABLES.len(),
                    spec.target_table
                ),
            );
            last_export_emit = std::time::Instant::now();
        }
    }

    // Ensure at least the fallback default owner user exists if bots/push_devices reference it.
    let needs_default_user = bucketed.get("bots").is_some_and(|v| !v.is_empty())
        || bucketed.get("push_devices").is_some_and(|v| !v.is_empty());
    if needs_default_user
        && !bucketed.get("users").is_some_and(|u| {
            u.iter()
                .any(|x| x.get("id").and_then(Value::as_str) == Some(&ctx.default_owner_id))
        })
    {
        let now_val = json!(Utc::now());
        bucketed.entry("users".to_owned()).or_default().push(json!({
            "id": ctx.default_owner_id,
            "username": "owner",
            "display_name": "Local Owner",
            "account_source": "local",
            "password_algo": "argon2id",
            "is_shadow": false,
            "created_at": now_val,
            "updated_at": now_val,
        }));
    }

    // 2. Account (`botseat_account`) -> merge password into `users.password_hash` and enforce `scrypt` algo.
    if existing_tables.contains("botseat_account") {
        let accounts = fetch_pg_rows(&mut tx, &existing_tables, "botseat_account", None).await?;
        let users = bucketed.entry("users".to_owned()).or_default();
        for raw in accounts {
            let Some(user_id) = raw.get("user_id").and_then(Value::as_str) else {
                continue;
            };
            let pw = raw
                .get("password")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if let Some(password_hash) = pw {
                let user_val = users
                    .iter_mut()
                    .find(|u| u.get("id").and_then(Value::as_str) == Some(user_id))
                    .ok_or_else(|| {
                        DbError::archive(
                            "orphan_legacy_record",
                            format!("botseat_account references missing user_id '{user_id}'"),
                        )
                    })?;
                if let Some(u_obj) = user_val.as_object_mut() {
                    let has_pw = u_obj
                        .get("password_hash")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    if !has_pw {
                        u_obj.insert(
                            "password_hash".to_owned(),
                            Value::String(password_hash.to_owned()),
                        );
                    }
                }
            }
        }
    }
    if let Some(users) = bucketed.get_mut("users") {
        for u in users {
            if let Some(obj) = u.as_object_mut()
                && let Some(hash) = obj.get("password_hash").and_then(Value::as_str)
                && !hash.is_empty()
            {
                let algo = if hash.starts_with("$argon2") {
                    "argon2id"
                } else {
                    "scrypt"
                };
                obj.insert("password_algo".to_owned(), Value::String(algo.to_owned()));
            }
        }
    }

    // 3. Fold 17 legacy settings tables (15 singletons + 2 multi-row collections) into `system_settings`
    //    aligned to BotSeat runtime camelCase schemas and re-encrypting legacy AES-GCM secrets.
    let mut settings_by_ns: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for &(model, pg_table, namespace) in LEGACY_SETTINGS_SINGLETONS {
        if !existing_tables.contains(pg_table) {
            continue;
        }
        let rows = fetch_pg_rows(&mut tx, &existing_tables, pg_table, None).await?;
        if rows.is_empty() {
            continue;
        }
        if model == "UserLocation" {
            let mut by_user = Map::new();
            let mut latest_updated = json!(Utc::now());
            for raw in rows {
                let norm = normalize_object_keys_snake_recursive(raw);
                if let Some(u) = norm.get("updated_at").filter(|v| !v.is_null()) {
                    latest_updated = u.clone();
                }
                let owner_key = norm
                    .get("owner_key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| ctx.default_owner_id.clone());
                let sharing_enabled = norm
                    .get("sharing_enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let sharing_rev = norm
                    .get("sharing_revision")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let fix = match (
                    norm.get("latitude").and_then(Value::as_f64),
                    norm.get("longitude").and_then(Value::as_f64),
                ) {
                    (Some(lat), Some(lon)) => json!({
                        "latitude": lat,
                        "longitude": lon,
                        "accuracyMeters": norm.get("accuracy_meters").cloned().unwrap_or(Value::Null),
                        "capturedAt": norm.get("captured_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                        "device": norm.get("device").and_then(Value::as_str).unwrap_or("legacy"),
                    }),
                    _ => Value::Null,
                };
                by_user.insert(
                    owner_key,
                    json!({
                        "sharing": {
                            "enabled": sharing_enabled,
                            "revision": sharing_rev,
                        },
                        "location": fix,
                    }),
                );
            }
            let mut row = Map::new();
            row.insert("namespace".to_owned(), Value::String(namespace.to_owned()));
            row.insert("value".to_owned(), Value::Object(by_user));
            row.insert("version".to_owned(), json!(1));
            row.insert("updated_at".to_owned(), latest_updated);
            settings_by_ns.insert(namespace.to_owned(), row);
            continue;
        }

        if let Some(first) = rows.into_iter().next() {
            let mut norm = normalize_object_keys_snake_recursive(first);
            let version = norm.remove("version").and_then(|v| v.as_i64()).unwrap_or(1);
            let updated_at = norm
                .remove("updated_at")
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| json!(Utc::now()));
            let value_obj = transform_legacy_singleton_setting(model, norm, &ctx)?;
            let mut row = Map::new();
            row.insert("namespace".to_owned(), Value::String(namespace.to_owned()));
            row.insert("value".to_owned(), Value::Object(value_obj));
            row.insert("version".to_owned(), json!(version));
            row.insert("updated_at".to_owned(), updated_at);
            settings_by_ns.insert(namespace.to_owned(), row);
        }
    }
    for &(model, pg_table, namespace, list_key) in LEGACY_SETTINGS_COLLECTIONS {
        if !existing_tables.contains(pg_table) {
            continue;
        }
        let rows = fetch_pg_rows(&mut tx, &existing_tables, pg_table, None).await?;
        if rows.is_empty() {
            continue;
        }
        if model == "WebToolProvider" {
            let mut latest_updated: Option<Value> = None;
            let mut entries_map = Map::new();
            for raw in rows {
                let norm = normalize_object_keys_snake_recursive(raw);
                if let Some(u) = norm.get("updated_at").filter(|v| !v.is_null()) {
                    latest_updated = Some(u.clone());
                }
                let Some(tool) = norm.get("tool").and_then(Value::as_str) else {
                    continue;
                };
                let Some(provider) = norm.get("provider").and_then(Value::as_str) else {
                    continue;
                };
                let key = format!("{tool}:{provider}");
                let (encrypted_secret, secret_fingerprint) = match norm
                    .get("secret")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(plain) => (
                        Some(encrypt_jsonb_secret(ctx.auth_secret, plain)?),
                        Some(sha256_hex(plain.as_bytes())),
                    ),
                    None => (None, None),
                };
                let check = match (
                    norm.get("check_status").and_then(Value::as_str),
                    norm.get("checked_at").filter(|v| !v.is_null()),
                ) {
                    (Some(st), Some(at)) => json!({
                        "status": st,
                        "message": norm.get("check_message").and_then(Value::as_str).unwrap_or(""),
                        "checkedAt": at,
                    }),
                    _ => Value::Null,
                };
                entries_map.insert(
                    key,
                    json!({
                        "encryptedSecret": encrypted_secret,
                        "secretFingerprint": secret_fingerprint,
                        "check": check,
                    }),
                );
            }
            let mut row = Map::new();
            row.insert("namespace".to_owned(), Value::String(namespace.to_owned()));
            row.insert("value".to_owned(), Value::Object(entries_map));
            row.insert("version".to_owned(), json!(1));
            row.insert(
                "updated_at".to_owned(),
                latest_updated.unwrap_or_else(|| json!(Utc::now())),
            );
            settings_by_ns.insert(namespace.to_owned(), row);
            continue;
        }

        let mut latest_updated: Option<Value> = None;
        let mut max_version = 1i64;
        let mut items = Vec::with_capacity(rows.len());
        for raw in rows {
            let norm = normalize_object_keys_snake_recursive(raw);
            if let Some(v) = norm.get("version").and_then(Value::as_i64) {
                max_version = max_version.max(v);
            }
            if let Some(u) = norm.get("updated_at").filter(|v| !v.is_null()) {
                latest_updated = Some(u.clone());
            }
            items.push(Value::Object(norm));
        }
        let mut row = Map::new();
        row.insert("namespace".to_owned(), Value::String(namespace.to_owned()));
        row.insert("value".to_owned(), json!({ list_key: items }));
        row.insert("version".to_owned(), json!(max_version));
        row.insert(
            "updated_at".to_owned(),
            latest_updated.unwrap_or_else(|| json!(Utc::now())),
        );
        settings_by_ns.insert(namespace.to_owned(), row);
    }

    // 3b. Extract OutcomeGo file-backed inference providers (`/home/box/.pi/agent/*`) and
    //     transcription config (`<agent-data>/transcription.json`) when directories are provided.
    if let Some(pi_dir) = opts.pi_agent_dir.as_deref() {
        let (extracted_providers, inference_sel) =
            extract_legacy_inference_providers(pi_dir, archive_key)?;
        if !extracted_providers.is_empty() {
            let target = bucketed
                .entry("inference_providers".to_owned())
                .or_default();
            let existing_ids: HashSet<String> = target
                .iter()
                .filter_map(|p| p.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect();
            for prov in extracted_providers {
                if let Some(id) = prov.get("id").and_then(Value::as_str)
                    && !existing_ids.contains(id)
                {
                    target.push(prov);
                }
            }
        }
        if let Some(sel) = inference_sel
            && !settings_by_ns.contains_key("inference")
        {
            let mut row = Map::new();
            row.insert(
                "namespace".to_owned(),
                Value::String("inference".to_owned()),
            );
            row.insert("value".to_owned(), sel);
            row.insert("version".to_owned(), json!(1));
            row.insert("updated_at".to_owned(), json!(Utc::now()));
            settings_by_ns.insert("inference".to_owned(), row);
        }
    }
    if let Some(ad_root) = opts.agent_data_root.as_deref()
        && let Some(trans_val) =
            export_transcription_setting(ad_root, &opts.auth_secret, archive_key)?
    {
        let mut row = Map::new();
        row.insert(
            "namespace".to_owned(),
            Value::String("transcription".to_owned()),
        );
        row.insert("value".to_owned(), trans_val);
        row.insert("version".to_owned(), json!(1));
        row.insert("updated_at".to_owned(), json!(Utc::now()));
        settings_by_ns.insert("transcription".to_owned(), row);
    }

    // 3b. OutcomeGo `agent-data/settings.json` (`pinnedAgentIds`, `sidebarSections`, `sidebarMeta`)
    //     -> `system_settings[sidebar_layout]` keyed by owner user id.
    if let Some(ad_root) = opts.agent_data_root.as_deref()
        && let Some(sidebar_val) = export_sidebar_layout_setting(ad_root, &ctx.default_owner_id)
    {
        let mut row = Map::new();
        row.insert(
            "namespace".to_owned(),
            Value::String("sidebar_layout".to_owned()),
        );
        row.insert("value".to_owned(), sidebar_val);
        row.insert("version".to_owned(), json!(1));
        row.insert("updated_at".to_owned(), json!(Utc::now()));
        settings_by_ns.insert("sidebar_layout".to_owned(), row);
    }

    // 4. PluginNotificationSubscription (`botseat_plugin_notification_subscription`) -> `system_settings[notification_preferences]`
    if existing_tables.contains("botseat_plugin_notification_subscription") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_plugin_notification_subscription",
            None,
        )
        .await?;
        if !rows.is_empty() {
            let subs: Vec<Value> = rows
                .into_iter()
                .map(|r| Value::Object(normalize_object_keys_snake_recursive(r)))
                .collect();
            let entry = get_or_init_setting(&mut settings_by_ns, "notification_preferences");
            if let Some(val_obj) = entry.get_mut("value").and_then(Value::as_object_mut) {
                val_obj.insert("plugin_subscriptions".to_owned(), Value::Array(subs));
            }
        }
    }

    // 5. BotConnectorState (`botseat_bot_connector_state`: bot_id, platform, connected, disconnected_at)
    //    Merge into matching `external_messaging_bindings` by `(bot_id, platform)`; fallback into `bots.preferences`.
    if existing_tables.contains("botseat_bot_connector_state") {
        let states = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_bot_connector_state",
            None,
        )
        .await?;
        for raw in states {
            let bot_id = req_str(&raw, "bot_id", "botseat_bot_connector_state")?;
            let platform = req_str(&raw, "platform", "botseat_bot_connector_state")?;
            let state_payload = json!({
                "connected": raw.get("connected").cloned().unwrap_or(json!(true)),
                "disconnected_at": raw.get("disconnected_at").cloned().unwrap_or(Value::Null),
                "updated_at": raw.get("updated_at").cloned().unwrap_or(Value::Null),
            });
            let mut merged = false;
            if let Some(bindings) = bucketed.get_mut("external_messaging_bindings")
                && let Some(b) = bindings.iter_mut().find(|b| {
                    b.get("bot_id").and_then(Value::as_str) == Some(bot_id)
                        && b.get("platform").and_then(Value::as_str) == Some(platform)
                })
                && let Some(cfg) = b.get_mut("config").and_then(Value::as_object_mut)
            {
                cfg.insert("connector_state".to_owned(), state_payload.clone());
                merged = true;
            }
            if !merged {
                let bot = bucketed
                    .get_mut("bots")
                    .and_then(|bs| {
                        bs.iter_mut()
                            .find(|b| b.get("id").and_then(Value::as_str) == Some(bot_id))
                    })
                    .ok_or_else(|| {
                        DbError::archive(
                            "orphan_legacy_record",
                            format!(
                                "botseat_bot_connector_state references missing bot_id '{bot_id}'"
                            ),
                        )
                    })?;
                if let Some(prefs) = bot.get_mut("preferences").and_then(Value::as_object_mut) {
                    let states_map = prefs
                        .entry("connector_states".to_owned())
                        .or_insert_with(|| json!({}));
                    if let Some(m) = states_map.as_object_mut() {
                        m.insert(platform.to_owned(), state_payload);
                    }
                }
            }
        }
    }

    // 6. MemoryReviewLease (`botseat_memory_review_lease`: bot_id, owner_id, expires_at) -> `memory_curations`
    if existing_tables.contains("botseat_memory_review_lease") {
        let leases = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_memory_review_lease",
            None,
        )
        .await?;
        let curations = bucketed.entry("memory_curations".to_owned()).or_default();
        for raw in leases {
            let bot_id = req_str(&raw, "bot_id", "botseat_memory_review_lease")?;
            let owner_id = raw.get("owner_id").cloned().unwrap_or(Value::Null);
            let expires_at = raw.get("expires_at").cloned().unwrap_or(Value::Null);
            if let Some(existing) = curations
                .iter_mut()
                .find(|c| c.get("bot_id").and_then(Value::as_str) == Some(bot_id))
                && let Some(c_obj) = existing.as_object_mut()
            {
                c_obj.insert("lease_owner_id".to_owned(), owner_id);
                c_obj.insert("lease_expires_at".to_owned(), expires_at);
            } else {
                let now_val = json!(Utc::now());
                curations.push(json!({
                    "bot_id": bot_id,
                    "enabled": false,
                    "lease_owner_id": owner_id,
                    "lease_expires_at": expires_at,
                    "created_at": now_val,
                    "updated_at": now_val,
                }));
            }
        }
    }

    // 7. PluginPrivateSkill (`botseat_plugin_private_skill`: id, name, description, body, files, enabled_bot_ids) -> `saved_skills`
    if existing_tables.contains("botseat_plugin_private_skill") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_plugin_private_skill",
            None,
        )
        .await?;
        let skills = bucketed.entry("saved_skills".to_owned()).or_default();
        for raw in rows {
            let raw_id = req_str(&raw, "id", "botseat_plugin_private_skill")?;
            let id = ensure_uuid_str(raw_id);
            let name = req_str(&raw, "name", "botseat_plugin_private_skill")?;
            let slug = format!("{}-{}", slugify(name), &id[..8]);
            let bot_id = raw
                .get("enabled_bot_ids")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(ensure_uuid_str);
            skills.push(json!({
                "id": id,
                "bot_id": bot_id,
                "slug": slug,
                "name": name,
                "description": raw.get("description").cloned().unwrap_or(Value::Null),
                "frontmatter": json!({
                    "files": raw.get("files").cloned().unwrap_or_else(|| json!({})),
                    "enabled_bot_ids": raw.get("enabled_bot_ids").cloned().unwrap_or_else(|| json!([])),
                }),
                "body": raw.get("body").and_then(Value::as_str).unwrap_or(""),
                "source_plugin_id": "plugin_private",
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }

    // 8. Conversation (`botseat_conversation`: id, bot_id, continuity, compaction_epoch) -> `context_sessions`
    if existing_tables.contains("botseat_conversation") {
        let rows = fetch_pg_rows(&mut tx, &existing_tables, "botseat_conversation", None).await?;
        let sessions = bucketed.entry("context_sessions".to_owned()).or_default();
        for raw in rows {
            let id = req_str(&raw, "id", "botseat_conversation")?;
            if sessions
                .iter()
                .any(|s| s.get("id").and_then(Value::as_str) == Some(id))
            {
                continue;
            }
            sessions.push(json!({
                "id": id,
                "bot_id": req_str(&raw, "bot_id", "botseat_conversation")?,
                "scope": "conversation",
                "scope_id": id,
                "continuity": raw.get("continuity").and_then(Value::as_str).unwrap_or("empty"),
                "compaction_epoch": raw.get("compaction_epoch").and_then(Value::as_i64).unwrap_or(0),
                "prompt_snapshot": json!({}),
                "compactions": json!([]),
                "file_states": json!({}),
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }

    // 9. Message (`botseat_message`: id, bot_id, conversation_id, run_id, client_id, upstream_item_id, role, content, status)
    //    In OutcomeGo, user-facing DM chat lives in `outcomego_channel_message`, whereas
    //    `outcomego_message` stores internal LLM prompt/completion history (including routine,
    //    background_revival, `[SANDHIDDENPROMPT]`, and `<timestamp><user_query>` wrappers).
    //    Only fall back to `botseat_message` for bots that have NO `bot_dm` messages in
    //    `channel_messages`, and filter out internal/background LLM prompts.
    if existing_tables.contains("botseat_message") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_message",
            Some("created_at ASC, id ASC"),
        )
        .await?;
        if !rows.is_empty() {
            let mut bot_dm_channels: HashMap<String, String> = HashMap::new();
            let dm_channel_ids: HashSet<String> = bucketed
                .get("channels")
                .into_iter()
                .flatten()
                .filter(|c| c.get("kind").and_then(Value::as_str) == Some("bot_dm"))
                .filter_map(|c| c.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect();
            if let Some(members) = bucketed.get("channel_members") {
                for m in members {
                    if let (Some(cid), Some(bid)) = (
                        m.get("channel_id").and_then(Value::as_str),
                        m.get("bot_id").and_then(Value::as_str),
                    ) && dm_channel_ids.contains(cid)
                    {
                        bot_dm_channels
                            .entry(bid.to_owned())
                            .or_insert_with(|| cid.to_owned());
                    }
                }
            }

            let channels_with_messages: HashSet<String> = bucketed
                .get("channel_messages")
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    m.get("channel_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .collect();
            let bots_with_dm_messages: HashSet<String> = bot_dm_channels
                .iter()
                .filter(|(_, cid)| channels_with_messages.contains(cid.as_str()))
                .map(|(bid, _)| bid.clone())
                .collect();
            let run_origin_by_id: HashMap<String, String> = bucketed
                .get("runs")
                .into_iter()
                .flatten()
                .filter_map(|r| {
                    let id = r.get("id").and_then(Value::as_str)?;
                    let origin = r.get("origin").and_then(Value::as_str)?;
                    Some((id.to_owned(), origin.to_owned()))
                })
                .collect();
            let hidden_bots: HashSet<String> = bucketed
                .get("bots")
                .into_iter()
                .flatten()
                .filter(|b| {
                    b.get("preferences")
                        .and_then(|p| p.get("hidden_from_sidebar"))
                        .and_then(Value::as_bool)
                        == Some(true)
                })
                .filter_map(|b| b.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect();

            let mut next_seq: i64 = bucketed
                .get("channel_messages")
                .into_iter()
                .flatten()
                .filter_map(|m| m.get("sequence").and_then(Value::as_i64))
                .max()
                .unwrap_or(0)
                + 1;

            for raw in rows {
                let bot_id = req_str(&raw, "bot_id", "botseat_message")?.to_owned();
                if bots_with_dm_messages.contains(&bot_id) {
                    continue;
                }
                if let Some(run_id) = raw.get("run_id").and_then(Value::as_str)
                    && let Some(origin) = run_origin_by_id.get(run_id)
                    && is_internal_legacy_run_origin(origin)
                {
                    continue;
                }
                let role = raw.get("role").and_then(Value::as_str).unwrap_or("user");
                let raw_content = raw.get("content").and_then(Value::as_str).unwrap_or("");
                if role == "user" && is_internal_legacy_prompt_content(raw_content) {
                    continue;
                }
                let cleaned_content = if role == "user" {
                    unwrap_legacy_user_query(raw_content)
                } else {
                    raw_content.to_owned()
                };

                let channel_id = if let Some(cid) = bot_dm_channels.get(&bot_id) {
                    cid.clone()
                } else {
                    let synth_cid = stable_uuid_str(&format!("legacy-bot-dm:{bot_id}"));
                    let now_val = raw
                        .get("created_at")
                        .cloned()
                        .unwrap_or_else(|| json!(Utc::now()));
                    bucketed
                        .entry("channels".to_owned())
                        .or_default()
                        .push(json!({
                            "id": synth_cid,
                            "kind": "bot_dm",
                            "direct_key": format!("legacy-dm:{bot_id}"),
                            "group_mode": "relay",
                            "notifications_muted": false,
                            "muted_through_notification_seq": 0,
                            "hidden_from_sidebar": hidden_bots.contains(&bot_id),
                            "metadata": json!({ "synthesized_from": "botseat_message" }),
                            "created_at": now_val,
                            "updated_at": now_val,
                        }));
                    bucketed
                        .entry("channel_members".to_owned())
                        .or_default()
                        .push(json!({
                            "channel_id": synth_cid,
                            "bot_id": bot_id,
                            "ordinal": 0,
                            "created_at": now_val,
                        }));
                    bot_dm_channels.insert(bot_id.clone(), synth_cid.clone());
                    synth_cid
                };

                let sender_kind = match role {
                    "assistant" | "agent" => "agent",
                    "system" => "system",
                    _ => "user",
                };
                let sender_bot_id = if sender_kind == "agent" {
                    Value::String(bot_id.clone())
                } else {
                    Value::Null
                };
                let client_id = raw.get("client_id").cloned().unwrap_or(Value::Null);
                let client_id_scope = if client_id.is_null() {
                    Value::Null
                } else {
                    Value::String("legacy_message".to_owned())
                };
                bucketed
                    .entry("channel_messages".to_owned())
                    .or_default()
                    .push(json!({
                        "id": req_str(&raw, "id", "botseat_message")?,
                        "sequence": next_seq,
                        "channel_id": channel_id,
                        "sender_kind": sender_kind,
                        "sender_bot_id": sender_bot_id,
                        "source_run_id": raw.get("run_id").cloned().unwrap_or(Value::Null),
                        "conversation_source": "conversation",
                        "upstream_item_id": raw.get("upstream_item_id").cloned().unwrap_or(Value::Null),
                        "message_status": raw.get("status").and_then(Value::as_str).unwrap_or("completed"),
                        "client_id": client_id,
                        "client_id_scope": client_id_scope,
                        "content": cleaned_content,
                        "metadata": json!({
                            "legacy_conversation_id": raw.get("conversation_id").cloned().unwrap_or(Value::Null),
                        }),
                        "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                        "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                    }));
                next_seq += 1;
            }
        }
    }

    // 10. ContextCompaction / ContextPromptSnapshot / AgentFileState -> fold into `context_sessions`.
    if existing_tables.contains("botseat_context_compaction") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_context_compaction",
            Some("sequence ASC, id ASC"),
        )
        .await?;
        let sessions = bucketed.entry("context_sessions".to_owned()).or_default();
        for raw in rows {
            let sid = req_str(&raw, "context_session_id", "botseat_context_compaction")?;
            let sess = sessions
                .iter_mut()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(sid))
                .ok_or_else(|| {
                    DbError::archive(
                        "orphan_legacy_record",
                        format!("botseat_context_compaction references missing context_session_id '{sid}'"),
                    )
                })?;
            if let Some(arr) = sess.get_mut("compactions").and_then(Value::as_array_mut) {
                arr.push(raw);
            }
        }
    }
    if existing_tables.contains("botseat_context_prompt_snapshot") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_context_prompt_snapshot",
            None,
        )
        .await?;
        let sessions = bucketed.entry("context_sessions".to_owned()).or_default();
        for raw in rows {
            let sid = req_str(
                &raw,
                "context_session_id",
                "botseat_context_prompt_snapshot",
            )?;
            let sess = sessions
                .iter_mut()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(sid))
                .ok_or_else(|| {
                    DbError::archive(
                        "orphan_legacy_record",
                        format!("botseat_context_prompt_snapshot references missing context_session_id '{sid}'"),
                    )
                })?;
            if let Some(obj) = sess.as_object_mut() {
                obj.insert("prompt_snapshot".to_owned(), raw);
            }
        }
    }
    if existing_tables.contains("botseat_agent_file_state") {
        let rows =
            fetch_pg_rows(&mut tx, &existing_tables, "botseat_agent_file_state", None).await?;
        for raw in rows {
            let path = req_str(&raw, "path", "botseat_agent_file_state")?.to_owned();
            if let Some(bot_id) = raw
                .get("bot_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            {
                let sessions = bucketed.entry("context_sessions".to_owned()).or_default();
                if let Some(sess) = sessions
                    .iter_mut()
                    .find(|s| s.get("bot_id").and_then(Value::as_str) == Some(bot_id.as_str()))
                    && let Some(map) = sess.get_mut("file_states").and_then(Value::as_object_mut)
                {
                    map.insert(path, raw);
                } else {
                    let now_val = json!(Utc::now());
                    let synth_id = stable_uuid_str(&format!("legacy-file-states:{bot_id}"));
                    let mut fs_map = Map::new();
                    fs_map.insert(path, raw);
                    sessions.push(json!({
                        "id": synth_id,
                        "bot_id": bot_id,
                        "scope": "agent_file_states",
                        "scope_id": bot_id,
                        "continuity": "detached",
                        "compaction_epoch": 0,
                        "prompt_snapshot": json!({}),
                        "compactions": json!([]),
                        "file_states": Value::Object(fs_map),
                        "created_at": now_val,
                        "updated_at": now_val,
                    }));
                }
            } else {
                // Global file state (bot_id IS NULL) -> preserve in `system_settings[features]`.
                let entry = get_or_init_setting(&mut settings_by_ns, "features");
                if let Some(val_obj) = entry.get_mut("value").and_then(Value::as_object_mut) {
                    let map = val_obj
                        .entry("global_agent_file_states".to_owned())
                        .or_insert_with(|| json!({}));
                    if let Some(m) = map.as_object_mut() {
                        m.insert(path, raw);
                    }
                }
            }
        }
    }

    // 11. SubagentAttempt (`botseat_subagent_attempt`) -> fold into `subagents.attempts_json`.
    if existing_tables.contains("botseat_subagent_attempt") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_subagent_attempt",
            Some("created_at ASC, id ASC"),
        )
        .await?;
        let subagents = bucketed.entry("subagents".to_owned()).or_default();
        for raw in rows {
            let sub_id = req_str(&raw, "subagent_id", "botseat_subagent_attempt")?;
            let sub = subagents
                .iter_mut()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(sub_id))
                .ok_or_else(|| {
                    DbError::archive(
                        "orphan_legacy_record",
                        format!(
                            "botseat_subagent_attempt references missing subagent_id '{sub_id}'"
                        ),
                    )
                })?;
            if let Some(arr) = sub.get_mut("attempts_json").and_then(Value::as_array_mut) {
                arr.push(raw);
            }
        }
    }

    // 12. InboxEvent (`botseat_inbox_event`) -> active/unfinished rows mapped to `job_queue`.
    if existing_tables.contains("botseat_inbox_event") {
        let rows = fetch_pg_rows(&mut tx, &existing_tables, "botseat_inbox_event", None).await?;
        let jobs = bucketed.entry("job_queue".to_owned()).or_default();
        for raw in rows {
            let status = raw
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            if status == "completed" {
                continue;
            }
            let mapped_status = match status {
                "processing" => "running",
                "failed" => "dead_letter",
                _ => "queued",
            };
            let ev_type = raw
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("bot-wake");
            let queue_name = map_legacy_inbox_queue(ev_type);
            let mut payload = raw.get("payload").cloned().unwrap_or_else(|| json!({}));
            if let Some(p_obj) = payload.as_object_mut() {
                p_obj.insert("legacy_type".to_owned(), Value::String(ev_type.to_owned()));
                p_obj.insert(
                    "bot_id".to_owned(),
                    raw.get("bot_id").cloned().unwrap_or(Value::Null),
                );
                p_obj.insert(
                    "run_id".to_owned(),
                    raw.get("run_id").cloned().unwrap_or(Value::Null),
                );
            }
            jobs.push(json!({
                "id": req_str(&raw, "id", "botseat_inbox_event")?,
                "queue_name": queue_name,
                "dedupe_key": raw.get("idempotency_key").cloned().unwrap_or(Value::Null),
                "status": mapped_status,
                "priority": raw.get("priority").and_then(Value::as_i64).unwrap_or(0),
                "payload": payload,
                "run_at": raw.get("available_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "attempts": raw.get("attempts").and_then(Value::as_i64).unwrap_or(0),
                "max_attempts": 5,
                "last_error": stringify_optional_json(raw.get("error")),
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }

    // 13. OutcomeBrief (`botseat_outcome_brief`) & ActivityDigest (`botseat_activity_digest`) -> `outcomes.brief_cache`.
    if existing_tables.contains("botseat_outcome_brief") {
        let rows = fetch_pg_rows(&mut tx, &existing_tables, "botseat_outcome_brief", None).await?;
        let outcomes = bucketed.entry("outcomes".to_owned()).or_default();
        for raw in rows {
            let oid = req_str(&raw, "outcome_id", "botseat_outcome_brief")?;
            let outcome = outcomes
                .iter_mut()
                .find(|o| o.get("id").and_then(Value::as_str) == Some(oid))
                .ok_or_else(|| {
                    DbError::archive(
                        "orphan_legacy_record",
                        format!("botseat_outcome_brief references missing outcome_id '{oid}'"),
                    )
                })?;
            insert_brief_cache_entry(outcome, "brief", raw);
        }
    }
    if existing_tables.contains("botseat_activity_digest") {
        let rows =
            fetch_pg_rows(&mut tx, &existing_tables, "botseat_activity_digest", None).await?;
        let outcomes = bucketed.entry("outcomes".to_owned()).or_default();
        for raw in rows {
            let item_id = req_str(&raw, "item_id", "botseat_activity_digest")?.to_owned();
            let candidate_oid = item_id.strip_prefix("outcome:").unwrap_or(&item_id);
            if let Some(outcome) = outcomes
                .iter_mut()
                .find(|o| o.get("id").and_then(Value::as_str) == Some(candidate_oid))
            {
                insert_brief_cache_entry(outcome, "activity_digest", raw);
            } else {
                // Non-outcome activity digest -> preserve under `system_settings[tasks].activity_digests`.
                let entry = get_or_init_setting(&mut settings_by_ns, "tasks");
                if let Some(val_obj) = entry.get_mut("value").and_then(Value::as_object_mut) {
                    let map = val_obj
                        .entry("activity_digests".to_owned())
                        .or_insert_with(|| json!({}));
                    if let Some(m) = map.as_object_mut() {
                        m.insert(item_id, raw);
                    }
                }
            }
        }
    }

    // 14. LibraryOutcomeLink (`botseat_library_outcome_link`: id, entry_id, outcome_id, relation) -> `library_entries.outcome_links`.
    if existing_tables.contains("botseat_library_outcome_link") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_library_outcome_link",
            None,
        )
        .await?;
        let entries = bucketed.entry("library_entries".to_owned()).or_default();
        for raw in rows {
            let eid = req_str(&raw, "entry_id", "botseat_library_outcome_link")?;
            let entry = entries
                .iter_mut()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(eid))
                .ok_or_else(|| {
                    DbError::archive(
                        "orphan_legacy_record",
                        format!("botseat_library_outcome_link references missing entry_id '{eid}'"),
                    )
                })?;
            if let Some(arr) = entry.get_mut("outcome_links").and_then(Value::as_array_mut) {
                arr.push(raw);
            }
        }
    }

    // 15. CalendarSyncResource (`botseat_calendar_sync_resource`: id, account_id, ...) -> `calendar_sync_accounts.resources`.
    if existing_tables.contains("botseat_calendar_sync_resource") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_calendar_sync_resource",
            None,
        )
        .await?;
        let accounts = bucketed
            .entry("calendar_sync_accounts".to_owned())
            .or_default();
        for raw in rows {
            let aid = req_str(&raw, "account_id", "botseat_calendar_sync_resource")?;
            let acc = accounts
                .iter_mut()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(aid))
                .ok_or_else(|| {
                    DbError::archive(
                        "orphan_legacy_record",
                        format!(
                            "botseat_calendar_sync_resource references missing account_id '{aid}'"
                        ),
                    )
                })?;
            if let Some(arr) = acc.get_mut("resources").and_then(Value::as_array_mut) {
                arr.push(raw);
            }
        }
    }

    // 16. ConnectorFileTransfer (`botseat_connector_file_transfer`) -> `assets`
    if existing_tables.contains("botseat_connector_file_transfer") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_connector_file_transfer",
            None,
        )
        .await?;
        for raw in rows {
            let res_obj = raw.get("result").and_then(Value::as_object);
            let sha = res_obj
                .and_then(|o| {
                    o.get("sha256")
                        .or_else(|| o.get("assetId"))
                        .or_else(|| o.get("asset_id"))
                        .and_then(Value::as_str)
                        .and_then(extract_sha256_from_str)
                })
                .unwrap_or_else(|| {
                    let fp = raw
                        .get("fingerprint")
                        .and_then(Value::as_str)
                        .unwrap_or("empty");
                    if is_valid_sha256_hex(fp) {
                        fp.to_ascii_lowercase()
                    } else {
                        sha256_hex(fp.as_bytes())
                    }
                });
            let byte_size = res_obj
                .and_then(|o| {
                    o.get("byteSize")
                        .or_else(|| o.get("byte_size"))
                        .and_then(Value::as_i64)
                })
                .unwrap_or(0);
            let storage_path = res_obj.and_then(|o| {
                o.get("storagePath")
                    .or_else(|| o.get("storage_path"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            });
            let mime_type = res_obj
                .and_then(|o| {
                    o.get("mimeType")
                        .or_else(|| o.get("mime_type"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("application/octet-stream")
                .to_owned();
            let orig = res_obj
                .and_then(|o| o.get("originalName").or_else(|| o.get("fileName")).cloned())
                .unwrap_or(Value::Null);
            let _ = ctx.register_asset_sha(sha, byte_size, mime_type, orig, storage_path);
        }
    }

    // Flush any newly materialized assets from `assetRef` / `ConnectorFileTransfer` into `bucketed["assets"]`.
    if !ctx.new_assets.is_empty() {
        bucketed
            .entry("assets".to_owned())
            .or_default()
            .append(&mut ctx.new_assets);
    }

    // 17. BitwardenReadApproval & ComputerNetworkPolicyApproval -> `approval_requests`
    if existing_tables.contains("botseat_bitwarden_read_approval") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_bitwarden_read_approval",
            None,
        )
        .await?;
        let target = bucketed.entry("approval_requests".to_owned()).or_default();
        for raw in rows {
            let created_at = raw
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_bitwarden_read_approval")?,
                "kind": "bitwarden_read",
                "owner_user_id": ctx.default_owner_id,
                "bot_id": raw.get("bot_id").cloned().unwrap_or(Value::Null),
                "run_id": raw.get("source_run_id").cloned().unwrap_or(Value::Null),
                "channel_id": raw.get("channel_id").cloned().unwrap_or(Value::Null),
                "message_id": raw.get("widget_message_id").cloned().unwrap_or(Value::Null),
                "source_call_id": Value::Null,
                "status": raw.get("status").and_then(Value::as_str).unwrap_or("pending"),
                "policy_version": Value::Null,
                "read_lease_digest": raw.get("lease_token_hash").cloned().unwrap_or(Value::Null),
                "request_payload": json!({
                    "connection_id": raw.get("connection_id").cloned().unwrap_or(Value::Null),
                    "instance_name": raw.get("instance_name").cloned().unwrap_or(Value::Null),
                    "candidates": raw.get("candidates").cloned().unwrap_or(Value::Null),
                    "item_id": raw.get("item_id").cloned().unwrap_or(Value::Null),
                    "title": raw.get("title").cloned().unwrap_or(Value::Null),
                    "hostname": raw.get("hostname").cloned().unwrap_or(Value::Null),
                    "lease_expires_at": raw.get("lease_expires_at").cloned().unwrap_or(Value::Null),
                }),
                "decision_payload": Value::Null,
                "expires_at": raw.get("expires_at").cloned().unwrap_or(Value::Null),
                "decided_at": raw.get("approved_at").cloned().unwrap_or(Value::Null),
                "consumed_at": raw.get("consumed_at").cloned().unwrap_or(Value::Null),
                "created_at": created_at,
                "updated_at": created_at,
            }));
        }
    }
    if existing_tables.contains("botseat_computer_network_policy_approval") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_computer_network_policy_approval",
            None,
        )
        .await?;
        let target = bucketed.entry("approval_requests".to_owned()).or_default();
        for raw in rows {
            let created_at = raw
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_computer_network_policy_approval")?,
                "kind": "computer_network_policy",
                "owner_user_id": ctx.default_owner_id,
                "bot_id": raw.get("bot_id").cloned().unwrap_or(Value::Null),
                "run_id": raw.get("source_run_id").cloned().unwrap_or(Value::Null),
                "channel_id": raw.get("channel_id").cloned().unwrap_or(Value::Null),
                "message_id": raw.get("widget_message_id").cloned().unwrap_or(Value::Null),
                "source_call_id": raw.get("source_call_id").cloned().unwrap_or(Value::Null),
                "status": raw.get("status").and_then(Value::as_str).unwrap_or("verification_pending"),
                "policy_version": raw.get("expected_revision").cloned().unwrap_or(Value::Null),
                "read_lease_digest": Value::Null,
                "request_payload": json!({
                    "computer_id": raw.get("computer_id").cloned().unwrap_or(Value::Null),
                    "expected_revision": raw.get("expected_revision").cloned().unwrap_or(Value::Null),
                    "mode": raw.get("mode").cloned().unwrap_or(Value::Null),
                    "rules": raw.get("rules").cloned().unwrap_or_else(|| json!([])),
                }),
                "decision_payload": Value::Null,
                "expires_at": raw.get("expires_at").cloned().unwrap_or(Value::Null),
                "decided_at": raw.get("approved_at").cloned().unwrap_or(Value::Null),
                "consumed_at": raw.get("consumed_at").cloned().unwrap_or(Value::Null),
                "created_at": created_at,
                "updated_at": created_at,
            }));
        }
    }

    // 18. EnterpriseCollabInboxEvent & EnterpriseCollabOutbox -> `enterprise_collab_events`
    if existing_tables.contains("botseat_enterprise_collab_inbox_event") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_enterprise_collab_inbox_event",
            None,
        )
        .await?;
        let target = bucketed
            .entry("enterprise_collab_events".to_owned())
            .or_default();
        for raw in rows {
            let created_at = raw
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_enterprise_collab_inbox_event")?,
                "direction": "inbound",
                "enterprise_id": req_str(&raw, "enterprise_id", "botseat_enterprise_collab_inbox_event")?,
                "dedupe_key": req_str(&raw, "hub_event_id", "botseat_enterprise_collab_inbox_event")?,
                "event_type": req_str(&raw, "event_type", "botseat_enterprise_collab_inbox_event")?,
                "hub_delegation_id": raw.get("hub_delegation_id").cloned().unwrap_or(Value::Null),
                "hub_channel_id": raw.get("hub_channel_id").cloned().unwrap_or(Value::Null),
                "payload": raw.get("payload").cloned().unwrap_or_else(|| json!({})),
                "status": raw.get("status").and_then(Value::as_str).unwrap_or("processed"),
                "attempts": 1,
                "available_at": created_at,
                "processed_at": raw.get("processed_at").cloned().unwrap_or(Value::Null),
                "last_error": Value::Null,
                "created_at": created_at,
            }));
        }
    }
    if existing_tables.contains("botseat_enterprise_collab_outbox") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_enterprise_collab_outbox",
            None,
        )
        .await?;
        let target = bucketed
            .entry("enterprise_collab_events".to_owned())
            .or_default();
        for raw in rows {
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_enterprise_collab_outbox")?,
                "direction": "outbound",
                "enterprise_id": req_str(&raw, "enterprise_id", "botseat_enterprise_collab_outbox")?,
                "dedupe_key": req_str(&raw, "delivery_key", "botseat_enterprise_collab_outbox")?,
                "event_type": req_str(&raw, "topic", "botseat_enterprise_collab_outbox")?,
                "hub_delegation_id": raw.get("entity_id").cloned().unwrap_or(Value::Null),
                "hub_channel_id": Value::Null,
                "payload": raw.get("payload").cloned().unwrap_or_else(|| json!({})),
                "status": raw.get("status").and_then(Value::as_str).unwrap_or("pending"),
                "attempts": raw.get("attempts").and_then(Value::as_i64).unwrap_or(0),
                "available_at": raw.get("available_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "processed_at": raw.get("delivered_at").cloned().unwrap_or(Value::Null),
                "last_error": stringify_optional_json(raw.get("error")),
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }

    // 19. TemplateProvenance / OutcomeHandoverManifest / EnterpriseSkillInstallation / EnterpriseKnowledgeMount -> `enterprise_assets`
    if existing_tables.contains("botseat_template_provenance") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_template_provenance",
            None,
        )
        .await?;
        let target = bucketed.entry("enterprise_assets".to_owned()).or_default();
        for raw in rows {
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_template_provenance")?,
                "asset_kind": "template_provenance",
                "enterprise_id": req_str(&raw, "space_id", "botseat_template_provenance")?,
                "owner_user_id": ctx.default_owner_id,
                "bot_id": Value::Null,
                "entity_type": raw.get("entity_type").cloned().unwrap_or(Value::Null),
                "entity_id": raw.get("entity_id").cloned().unwrap_or(Value::Null),
                "asset_key": req_str(&raw, "template_id", "botseat_template_provenance")?,
                "asset_version": req_str(&raw, "template_version", "botseat_template_provenance")?,
                "policy_version": raw.get("policy_version").cloned().unwrap_or(Value::Null),
                "policy_status": raw.get("policy_status").and_then(Value::as_str).unwrap_or("active"),
                "content_sha256": Value::Null,
                "local_rel_path": Value::Null,
                "metadata": json!({
                    "reauth_summary": raw.get("reauth_summary").cloned().unwrap_or_else(|| json!({})),
                    "last_checked_at": raw.get("last_checked_at").cloned().unwrap_or(Value::Null),
                }),
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }
    if existing_tables.contains("botseat_outcome_handover_manifest") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_outcome_handover_manifest",
            None,
        )
        .await?;
        let target = bucketed.entry("enterprise_assets".to_owned()).or_default();
        for raw in rows {
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_outcome_handover_manifest")?,
                "asset_kind": "handover_manifest",
                "enterprise_id": req_str(&raw, "enterprise_id", "botseat_outcome_handover_manifest")?,
                "owner_user_id": req_str(&raw, "owner_user_id", "botseat_outcome_handover_manifest")?,
                "bot_id": Value::Null,
                "entity_type": "outcome",
                "entity_id": raw.get("outcome_id").cloned().unwrap_or(Value::Null),
                "asset_key": req_str(&raw, "outcome_ref", "botseat_outcome_handover_manifest")?,
                "asset_version": raw.get("manifest_revision").and_then(Value::as_i64).unwrap_or(1).to_string(),
                "policy_version": Value::Null,
                "policy_status": raw.get("sync_status").and_then(Value::as_str).unwrap_or("synced"),
                "content_sha256": raw.get("content_hash").cloned().unwrap_or(Value::Null),
                "local_rel_path": Value::Null,
                "metadata": json!({
                    "payload": raw.get("payload").cloned().unwrap_or_else(|| json!({})),
                    "last_synced_at": raw.get("last_synced_at").cloned().unwrap_or(Value::Null),
                }),
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }
    if existing_tables.contains("botseat_enterprise_skill_installation") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_enterprise_skill_installation",
            None,
        )
        .await?;
        let target = bucketed.entry("enterprise_assets".to_owned()).or_default();
        for raw in rows {
            let installed_at = raw
                .get("installed_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_enterprise_skill_installation")?,
                "asset_kind": "enterprise_skill",
                "enterprise_id": req_str(&raw, "enterprise_id", "botseat_enterprise_skill_installation")?,
                "owner_user_id": req_str(&raw, "owner_user_id", "botseat_enterprise_skill_installation")?,
                "bot_id": raw.get("bot_id").cloned().unwrap_or(Value::Null),
                "entity_type": raw.get("scope_type").cloned().unwrap_or(Value::Null),
                "entity_id": raw.get("asset_id").cloned().unwrap_or(Value::Null),
                "asset_key": req_str(&raw, "asset_key", "botseat_enterprise_skill_installation")?,
                "asset_version": req_str(&raw, "asset_version", "botseat_enterprise_skill_installation")?,
                "policy_version": raw.get("last_policy_version").cloned().unwrap_or(Value::Null),
                "policy_status": raw.get("policy_status").and_then(Value::as_str).unwrap_or("active"),
                "content_sha256": raw.get("content_sha256").cloned().unwrap_or(Value::Null),
                "local_rel_path": raw.get("local_rel_path").cloned().unwrap_or(Value::Null),
                "metadata": json!({
                    "asset_id": raw.get("asset_id").cloned().unwrap_or(Value::Null),
                    "asset_name": raw.get("asset_name").cloned().unwrap_or(Value::Null),
                    "saved_skill_slug": raw.get("saved_skill_slug").cloned().unwrap_or(Value::Null),
                    "suspended_reason": raw.get("suspended_reason").cloned().unwrap_or(Value::Null),
                }),
                "created_at": installed_at,
                "updated_at": raw.get("updated_at").cloned().unwrap_or(installed_at),
            }));
        }
    }
    if existing_tables.contains("botseat_enterprise_knowledge_mount") {
        let rows = fetch_pg_rows(
            &mut tx,
            &existing_tables,
            "botseat_enterprise_knowledge_mount",
            None,
        )
        .await?;
        let target = bucketed.entry("enterprise_assets".to_owned()).or_default();
        for raw in rows {
            target.push(json!({
                "id": req_str(&raw, "id", "botseat_enterprise_knowledge_mount")?,
                "asset_kind": "knowledge_mount",
                "enterprise_id": req_str(&raw, "enterprise_id", "botseat_enterprise_knowledge_mount")?,
                "owner_user_id": ctx.default_owner_id,
                "bot_id": raw.get("bot_id").cloned().unwrap_or(Value::Null),
                "entity_type": "knowledge_file",
                "entity_id": raw.get("file_id").cloned().unwrap_or(Value::Null),
                "asset_key": raw
                    .get("asset_key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| raw.get("file_id").and_then(Value::as_str))
                    .unwrap_or("knowledge"),
                "asset_version": "1",
                "policy_version": Value::Null,
                "policy_status": raw.get("policy_status").and_then(Value::as_str).unwrap_or("active"),
                "content_sha256": raw.get("sha256").cloned().unwrap_or(Value::Null),
                "local_rel_path": raw.get("local_rel_path").cloned().unwrap_or(Value::Null),
                "metadata": json!({
                    "asset_id": raw.get("asset_id").cloned().unwrap_or(Value::Null),
                    "file_id": raw.get("file_id").cloned().unwrap_or(Value::Null),
                    "original_filename": raw.get("original_filename").cloned().unwrap_or(Value::Null),
                    "normalized_filename": raw.get("normalized_filename").cloned().unwrap_or(Value::Null),
                    "normalized_format": raw.get("normalized_format").cloned().unwrap_or(Value::Null),
                    "suspended_reason": raw.get("suspended_reason").cloned().unwrap_or(Value::Null),
                }),
                "created_at": raw.get("created_at").cloned().unwrap_or_else(|| json!(Utc::now())),
                "updated_at": raw.get("updated_at").cloned().unwrap_or_else(|| json!(Utc::now())),
            }));
        }
    }

    // Ensure any `external_channel_mappings` row with `channel_id = NULL` (standard OutcomeGo
    // `bot_dm` routing) is bound to the bot's `bot_dm` channel so BotSeat's `NOT NULL` FK passes.
    if let Some(mappings) = bucketed.get("external_channel_mappings") {
        let needs_fix = mappings
            .iter()
            .any(|m| m.get("channel_id").is_none_or(Value::is_null));
        if needs_fix {
            let mut bot_dm_channels: HashMap<String, String> = HashMap::new();
            let dm_ids: HashSet<String> = bucketed
                .get("channels")
                .into_iter()
                .flatten()
                .filter(|c| c.get("kind").and_then(Value::as_str) == Some("bot_dm"))
                .filter_map(|c| c.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect();
            if let Some(members) = bucketed.get("channel_members") {
                for mem in members {
                    if let (Some(cid), Some(bid)) = (
                        mem.get("channel_id").and_then(Value::as_str),
                        mem.get("bot_id").and_then(Value::as_str),
                    ) && dm_ids.contains(cid)
                    {
                        bot_dm_channels
                            .entry(bid.to_owned())
                            .or_insert_with(|| cid.to_owned());
                    }
                }
            }
            let mut synth_channels = Vec::new();
            let mut synth_members = Vec::new();
            if let Some(mappings_mut) = bucketed.get_mut("external_channel_mappings") {
                for m in mappings_mut.iter_mut() {
                    if m.get("channel_id").is_some_and(|v| !v.is_null()) {
                        continue;
                    }
                    let Some(bot_id) = m
                        .get("bot_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                    else {
                        continue;
                    };
                    let resolved_cid = if let Some(cid) = bot_dm_channels.get(&bot_id) {
                        cid.clone()
                    } else {
                        let synth_cid = stable_uuid_str(&format!("legacy-bot-dm:{bot_id}"));
                        let now_val = m
                            .get("created_at")
                            .cloned()
                            .unwrap_or_else(|| json!(Utc::now()));
                        synth_channels.push(json!({
                            "id": synth_cid,
                            "kind": "bot_dm",
                            "direct_key": format!("bot:{bot_id}"),
                            "group_mode": "relay",
                            "notifications_muted": false,
                            "muted_through_notification_seq": 0,
                            "hidden_from_sidebar": false,
                            "metadata": json!({ "synthesized_from": "external_channel_mapping" }),
                            "created_at": now_val,
                            "updated_at": now_val,
                        }));
                        synth_members.push(json!({
                            "channel_id": synth_cid,
                            "bot_id": bot_id,
                            "ordinal": 0,
                            "created_at": now_val,
                        }));
                        bot_dm_channels.insert(bot_id, synth_cid.clone());
                        synth_cid
                    };
                    if let Some(obj) = m.as_object_mut() {
                        obj.insert("channel_id".to_owned(), Value::String(resolved_cid));
                    }
                }
            }
            if !synth_channels.is_empty() {
                bucketed
                    .entry("channels".to_owned())
                    .or_default()
                    .extend(synth_channels);
                bucketed
                    .entry("channel_members".to_owned())
                    .or_default()
                    .extend(synth_members);
            }
        }
    }

    // Ensure subagent child bots and their `bot_dm` channels stay hidden from the sidebar.
    propagate_hidden_sidebar_flags(&mut bucketed);

    // Deduplicate per-channel legacy `sequence` values into globally unique sequences required by
    // BotSeat v2 (`channel_messages_sequence_key`, `channel_notifications_pkey`) and remap cursors.
    normalize_legacy_global_sequences(&mut bucketed);

    // Flush system_settings (after all fold adapters had a chance to append to it).
    if !settings_by_ns.is_empty() {
        bucketed.insert(
            "system_settings".to_owned(),
            settings_by_ns.into_values().map(Value::Object).collect(),
        );
    }

    // Ensure multi-level `group_tasks` are topologically sorted parent-before-child.
    if let Some(tasks) = bucketed.get_mut("group_tasks") {
        *tasks = topological_sort_self_ref(tasks, "id", "parent_id");
    }

    tx.commit().await?;

    // Write canonical JSONL files in exact 84-table topological order.
    let non_empty_tables = TOPOLOGICAL_TABLE_ORDER
        .iter()
        .filter(|&&t| bucketed.get(t).is_some_and(|r| !r.is_empty()))
        .count()
        .max(1);
    on_progress(
        50.0,
        format!("Writing {non_empty_tables} canonical JSONL table snapshots"),
    );
    let mut jsonl_files = Vec::new();
    let mut total_records = 0u64;
    let mut written_tables = 0usize;

    for &table in TOPOLOGICAL_TABLE_ORDER {
        let Some(rows) = bucketed.get(table) else {
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        let mut buf = Vec::new();
        for val in rows {
            let line = serde_json::to_string(val)?;
            buf.extend_from_slice(line.as_bytes());
            buf.push(b'\n');
        }
        let rel_path = format!("data/{table}.jsonl");
        tokio::fs::write(archive_dir.join(&rel_path), &buf).await?;
        let count = rows.len() as u64;
        total_records += count;
        written_tables += 1;
        jsonl_files.push(JsonlFileDigest {
            table: table.to_owned(),
            path: rel_path,
            sha256: sha256_hex(&buf),
            record_count: count,
        });
        if last_export_emit.elapsed() >= std::time::Duration::from_millis(250)
            || written_tables == non_empty_tables
        {
            let pct = 50.0 + 28.0 * (written_tables as f64 / non_empty_tables as f64);
            on_progress(
                pct,
                format!(
                    "Serialized {written_tables}/{non_empty_tables} tables ({total_records} records)"
                ),
            );
            last_export_emit = std::time::Instant::now();
        }
    }

    on_progress(
        80.0,
        format!(
            "Verifying and copying {} referenced assets",
            ctx.asset_entries.len()
        ),
    );
    ctx.asset_entries.sort_by(|a, b| a.0.cmp(&b.0));
    let assets = export_assets_from_entries(
        &ctx.asset_entries,
        opts.asset_root.as_deref(),
        opts.agent_data_root.as_deref(),
        Some(&ctx.extra_asset_files),
        &assets_out_dir,
    )
    .await?;
    let workspace_digest = match opts.workspace_root.as_deref() {
        Some(ws) => {
            on_progress(90.0, "Computing workspace integrity digest".to_owned());
            Some(hash_directory_tree(ws).await?)
        }
        None => None,
    };

    let manifest = PortableArchiveManifest {
        schema_version: PORTABLE_ARCHIVE_SCHEMA_VERSION,
        exported_at: Utc::now(),
        source_kind: ArchiveSourceKind::BotseatV1,
        snapshot_txid,
        encryption_key_fingerprint: encryption_key_fingerprint(archive_key)?,
        jsonl_files,
        assets,
        workspace_digest,
        companion_volumes: opts.companion_volumes.clone(),
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    tokio::fs::write(archive_dir.join("manifest.json"), &manifest_bytes).await?;
    on_progress(
        100.0,
        format!(
            "Exported {} records across {} tables ({} assets)",
            total_records,
            manifest.jsonl_files.len(),
            manifest.assets.len()
        ),
    );

    Ok(ExportSummary {
        manifest,
        total_records,
    })
}

/// Explicit per-model column transformation mapping real legacy `botseat_*` columns to 84-table targets.
/// Returns `Ok(None)` when a legacy row should be intentionally omitted (e.g., soft-deleted routine
/// or orphan record referencing a deleted parent).
fn transform_direct_table_row(
    model: &str,
    raw: Value,
    ctx: &mut LegacyExportCtx<'_>,
) -> Result<Option<Value>, DbError> {
    let mut m = match raw {
        Value::Object(obj) => obj,
        _ => Map::new(),
    };

    match model {
        "User" => {
            if let Some(name) = m.remove("name") {
                m.entry("display_name".to_owned()).or_insert(name);
            }
            if let Some(img) = m
                .remove("image")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                && let Some(sha) = extract_sha256_from_str(&img)
            {
                let sha = ctx.register_asset_sha(sha, 0, "image/png".to_owned(), Value::Null, None);
                m.entry("avatar_sha256".to_owned())
                    .or_insert(Value::String(sha));
            }
            m.entry("account_source".to_owned())
                .or_insert_with(|| Value::String("local".to_owned()));
            m.entry("password_algo".to_owned())
                .or_insert_with(|| Value::String("argon2id".to_owned()));
            m.entry("is_shadow".to_owned()).or_insert(json!(false));
        }
        "NotificationPresence" => {
            if let Some(seq) = m.remove("sequence") {
                m.insert("client_seq".to_owned(), seq);
            }
            m.entry("user_id".to_owned())
                .or_insert_with(|| Value::String(ctx.default_owner_id.clone()));
            m.entry("active".to_owned()).or_insert(json!(true));
        }
        "IdempotencyRecord" => {
            if let Some(resp) = m.remove("response") {
                m.insert("response_body".to_owned(), resp);
            }
        }
        "Bot" => {
            // 47 legacy columns -> 27 physical columns + structured JSONB folding (`inference_config`, `drafting_policy`, `preferences`).
            let owner = m
                .get("owner_user_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_user_id".to_owned(), Value::String(owner));

            let lifecycle = m
                .remove("enterprise_lifecycle_status")
                .or_else(|| m.remove("enterprise_lifecycle"))
                .unwrap_or_else(|| Value::String("active".to_owned()));
            m.insert("enterprise_lifecycle".to_owned(), lifecycle);

            if let Some(fr) = m.remove("frozen_reason") {
                m.insert("freeze_reason".to_owned(), fr);
            }
            if let Some(cid) = m.remove("assigned_computer_id") {
                m.insert("target_computer_id".to_owned(), cid);
            }
            if let Some(dir) = m.remove("default_directory") {
                m.insert("default_working_directory".to_owned(), dir);
            }

            let notifications_enabled = m
                .remove("notifications_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            m.entry("notify_level".to_owned()).or_insert_with(|| {
                Value::String(
                    if notifications_enabled {
                        "every_message"
                    } else {
                        "final_only"
                    }
                    .to_owned(),
                )
            });

            // Fold inference & runtime fields into `bots.inference_config` JSONB.
            let mut inf_cfg = Map::new();
            for k in [
                "inference_provider",
                "inference_model",
                "inference_reasoning",
                "runtime_engine",
                "runtime_adapter_id",
                "runtime_session_id",
                "runtime_session_path",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    inf_cfg.insert(k.to_owned(), v);
                }
            }
            if !inf_cfg.is_empty() {
                m.insert("inference_config".to_owned(), Value::Object(inf_cfg));
            }

            // Fold drafting controls into `bots.drafting_policy` JSONB.
            let mut draft_pol = Map::new();
            for k in ["drafting_disabled", "draft_allowed_recipients"] {
                if let Some(v) = m.remove(k) {
                    draft_pol.insert(k.to_owned(), v);
                }
            }
            m.insert("drafting_policy".to_owned(), Value::Object(draft_pol));

            // Normalize legacy OutcomeGo icon slugs (`classic`, `chip`, `owl`, `helmet`, etc.)
            // and hex colors (`#ff7a1a`) into BotSeat v2's `robot-v1-*` icons and palette colors
            // so bots without a custom uploaded avatar never render clipped raw slug text.
            let bot_id_str = m
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let bot_name = m
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Bot")
                .to_owned();
            let raw_icon = m
                .get("icon")
                .and_then(Value::as_str)
                .map(str::trim)
                .map(ToOwned::to_owned);
            let raw_color = m
                .get("color")
                .and_then(Value::as_str)
                .map(str::trim)
                .map(ToOwned::to_owned);
            if raw_icon
                .as_deref()
                .is_some_and(is_legacy_outcomego_icon_slug)
            {
                let (default_icon, default_color) = default_robot_look(&bot_name);
                m.insert("icon".to_owned(), Value::String(default_icon));
                let mapped_color = raw_color
                    .as_deref()
                    .and_then(map_legacy_bot_color)
                    .unwrap_or(default_color);
                m.insert("color".to_owned(), Value::String(mapped_color));
            } else if let Some(ref c) = raw_color
                && !is_valid_robot_color(c)
                && let Some(mapped) = map_legacy_bot_color(c)
            {
                m.insert("color".to_owned(), Value::String(mapped));
            }

            // Fold remaining business preferences & enterprise metadata into `bots.preferences` JSONB.
            let mut prefs = Map::new();
            prefs.insert(
                "notifications_enabled".to_owned(),
                json!(notifications_enabled),
            );
            let legacy_avatar_path = m
                .get("avatar_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            for k in [
                "image_generation_enabled",
                "hidden_from_sidebar",
                "avatar_path",
                "library_trashed_at",
                "onboarding_version",
                "onboarding_completed_at",
                "enterprise_id",
                "active_handover_id",
                "transferred_at",
                "required_isolation_tier",
                "directory_scope",
                "memory_revision",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    prefs.insert(k.to_owned(), v);
                }
            }
            // Import custom bot avatar image from `<agent_data_root>` into content-addressed
            // `assets` and populate BotSeat v2's `avatarAssetSha256` + `avatarMimeType`.
            if let Some(ad_root) = ctx.agent_data_root
                && let Some(avatar_file) = resolve_legacy_bot_avatar_file(
                    ad_root,
                    &bot_id_str,
                    legacy_avatar_path.as_deref(),
                )
                && let Ok(bytes) = std::fs::read(&avatar_file)
                && !bytes.is_empty()
                && bytes.len() <= 5 * 1024 * 1024
            {
                let sha = sha256_hex(&bytes);
                let mime = sniff_avatar_mime(&bytes, &avatar_file);
                let orig_name = avatar_file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| Value::String(n.to_owned()))
                    .unwrap_or_else(|| Value::String("avatar.png".to_owned()));
                ctx.register_asset_sha(
                    sha.clone(),
                    bytes.len() as i64,
                    mime.to_owned(),
                    orig_name,
                    None,
                );
                ctx.extra_asset_files
                    .entry(sha.clone())
                    .or_insert(avatar_file);
                prefs.insert("avatarAssetSha256".to_owned(), Value::String(sha));
                prefs.insert("avatarMimeType".to_owned(), Value::String(mime.to_owned()));
            }
            m.insert("preferences".to_owned(), Value::Object(prefs));
            // Drop intentionally transient runtime buffers (`pending_memory_exchanges`, `provisioning_error`).
            m.remove("pending_memory_exchanges");
            m.remove("provisioning_error");
        }
        "MemoryFact" => {
            let owner = m
                .get("owner_user_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_user_id".to_owned(), Value::String(owner));
            if let Some(bid) = m.remove("written_by_bot_id") {
                m.insert("bot_id".to_owned(), bid);
            }
            if let Some(sup) = m.remove("superseded_at") {
                m.insert("deleted_at".to_owned(), sup);
            }
        }
        "MemoryRevision" => {
            let fallback = m
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("updated_at".to_owned()).or_insert(fallback);
        }
        "BotMemoryCuration" => {
            if let Some(t) = m.remove("time") {
                m.insert("schedule_time".to_owned(), t);
            }
        }
        "GroupTask" => {
            let ev = match m.remove("evidence") {
                None | Some(Value::Null) => json!([]),
                Some(Value::String(s)) if s.is_empty() => json!([]),
                Some(Value::String(s)) => {
                    serde_json::from_str::<Value>(&s).unwrap_or_else(|_| json!([s]))
                }
                Some(other) => other,
            };
            m.insert("evidence".to_owned(), ev);
        }
        "GroupTaskRequest" => {
            let fallback = m
                .get("requested_at")
                .or_else(|| m.get("updated_at"))
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("created_at".to_owned()).or_insert(fallback);
        }
        "Channel" => {
            if let Some(seq) = m.remove("muted_through_notification_sequence") {
                m.insert("muted_through_notification_seq".to_owned(), seq);
            }
            let mut meta = Map::new();
            for k in ["coordinator_bot_id", "wake_policy", "coordination_memory"] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    meta.insert(k.to_owned(), v);
                }
            }
            m.insert("metadata".to_owned(), Value::Object(meta));
        }
        "ChannelMessage" => {
            let sender = m
                .remove("sender")
                .or_else(|| m.remove("sender_kind"))
                .unwrap_or_else(|| Value::String("user".to_owned()));
            m.insert("sender_kind".to_owned(), sender);
            if let Some(atts) = m.get("metadata").and_then(|md| md.get("attachments")) {
                ctx.register_assets_from_array(atts);
            }
            let created = m
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("updated_at".to_owned()).or_insert(created);
            m.entry("conversation_source".to_owned())
                .or_insert_with(|| Value::String("channel".to_owned()));
            m.entry("message_status".to_owned())
                .or_insert_with(|| Value::String("completed".to_owned()));
        }
        "ContextSession" => {
            m.entry("continuity".to_owned())
                .or_insert_with(|| Value::String("attached".to_owned()));
            m.entry("prompt_snapshot".to_owned())
                .or_insert_with(|| json!({}));
            m.entry("compactions".to_owned())
                .or_insert_with(|| json!([]));
            m.entry("file_states".to_owned())
                .or_insert_with(|| json!({}));
        }
        "Run" => {
            if m.get("ownership_epoch").is_none_or(Value::is_null) {
                m.insert("ownership_epoch".to_owned(), json!(1));
            }
            if let Some(conv_id) = m.get("conversation_id").and_then(Value::as_str)
                && ctx.known_context_sessions.contains(conv_id)
            {
                m.insert(
                    "context_session_id".to_owned(),
                    Value::String(conv_id.to_owned()),
                );
            }
            let mut summary = Map::new();
            for k in ["pause_summary", "inference_reasoning", "task_configuration"] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    summary.insert(k.to_owned(), v);
                }
            }
            if !summary.is_empty() {
                m.insert("result_summary".to_owned(), Value::Object(summary));
            }
        }
        "RunItem" => {
            let run_id = m
                .get("run_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let seq = ctx.run_item_seq.entry(run_id).or_insert(0);
            *seq += 1;
            m.insert("sequence".to_owned(), json!(*seq));
            let content = take_non_null(&mut m, "content").unwrap_or_else(|| json!({}));
            let mut payload = if content.is_object() {
                content
            } else {
                json!({ "content": content })
            };
            if let Some(p_obj) = payload.as_object_mut() {
                for k in ["upstream_item_id", "title", "started_at", "completed_at"] {
                    if let Some(v) = m.remove(k)
                        && !v.is_null()
                    {
                        p_obj.insert(k.to_owned(), v);
                    }
                }
            }
            m.insert("payload".to_owned(), payload);
        }
        "RunSideEffectRecord" => {
            let raw_st = m
                .remove("status")
                .and_then(|v| v.as_str().map(ToOwned::to_owned));
            let state = match raw_st.as_deref() {
                Some("confirmed") => "confirmed",
                Some("none") => "none",
                _ => "pending_verify",
            };
            m.insert("state".to_owned(), Value::String(state.to_owned()));
        }
        "BotRunLease" => {
            let owner = m
                .remove("owner_id")
                .unwrap_or_else(|| Value::String("legacy-worker".to_owned()));
            m.insert("owner_worker_id".to_owned(), owner);
            let seed = format!(
                "legacy-lease:{}:{}:{}",
                m.get("bot_id").and_then(Value::as_str).unwrap_or(""),
                m.get("scope").and_then(Value::as_str).unwrap_or(""),
                m.get("run_id").and_then(Value::as_str).unwrap_or("")
            );
            m.entry("lease_token".to_owned())
                .or_insert_with(|| Value::String(stable_uuid_str(&seed)));
        }
        "RetiredAgent" => {
            if let Some(id) = m.remove("id") {
                m.insert("bot_id".to_owned(), id);
            }
            let epoch = m
                .remove("transferred_epoch")
                .and_then(|v| v.as_i64())
                .unwrap_or(1);
            m.insert("target_epoch".to_owned(), json!(epoch));
            let pending = m
                .remove("cleanup_pending")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            m.insert(
                "cleanup_status".to_owned(),
                Value::String(if pending { "pending" } else { "completed" }.to_owned()),
            );
            let runs = take_non_null(&mut m, "cleanup_run_ids").unwrap_or_else(|| json!([]));
            m.insert("pending_cleanup".to_owned(), runs);
            if let Some(next_at) = m.remove("next_cleanup_at") {
                m.insert("next_retry_at".to_owned(), next_at);
            }
            let upd = m
                .get("retired_at")
                .or_else(|| m.get("created_at"))
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("updated_at".to_owned()).or_insert(upd);
        }
        "Subagent" => {
            if let Some(res_val) = m.get("result").cloned()
                && let Some(s) = res_val.as_str()
            {
                m.insert("result".to_owned(), json!({ "text": s }));
            }
            if let Some(err_val) = m.get("error").cloned()
                && !err_val.is_null()
                && !err_val.is_string()
            {
                m.insert("error".to_owned(), Value::String(err_val.to_string()));
            }
            m.entry("attempts_json".to_owned())
                .or_insert_with(|| json!([]));
        }
        "OutboxDelivery" => {
            let ch_key = m
                .remove("target")
                .or_else(|| m.remove("delivery_key"))
                .unwrap_or_else(|| Value::String("default".to_owned()));
            m.insert("channel_key".to_owned(), ch_key);
            if let Some(err) = m.remove("error") {
                m.insert("last_error".to_owned(), stringify_optional_json(Some(&err)));
            }
        }
        "PushDevice" => {
            if let Some(tok) = m.remove("push_token") {
                m.insert("token".to_owned(), tok);
            }
            let active = take_non_null(&mut m, "enabled").unwrap_or(json!(true));
            m.insert("active".to_owned(), active);
            m.entry("user_id".to_owned())
                .or_insert_with(|| Value::String(ctx.default_owner_id.clone()));
        }
        "Outcome" => {
            let owner = m
                .get("owner_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_id".to_owned(), Value::String(owner.clone()));
            if m.get("owner_user_id")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                m.insert("owner_user_id".to_owned(), Value::String(owner));
            }
            if let Some(bid) = m.remove("bot_id") {
                m.insert("lead_bot_id".to_owned(), bid);
            }
            let summary_val = m.remove("description");
            if let Some(ref desc) = summary_val {
                m.insert("summary".to_owned(), desc.clone());
            }
            if let Some(atts) = m.get("attachments") {
                ctx.register_assets_from_array(atts);
            }
            if m.get("current_contract_revision")
                .is_none_or(Value::is_null)
            {
                m.insert("current_contract_revision".to_owned(), json!(0));
            }
            let is_todo = m.get("kind").and_then(Value::as_str) == Some("todo");
            let mut meta = Map::new();
            if let Some(desc) = summary_val
                && !desc.is_null()
            {
                meta.insert("description".to_owned(), desc);
            }
            // Write camelCase metadata keys expected by BotSeat v2's outcome serializer,
            // unified schedule (`spec005_calendar.rs`), and frontend `GoalCalendar`.
            for (legacy_key, canonical_key) in [
                ("handover_audit_ref", "handoverAuditRef"),
                ("parent_outcome_id", "parentOutcomeId"),
                ("attachments", "attachments"),
                ("tags", "tags"),
                ("source_ref", "sourceRef"),
                ("scheduled_at", "scheduledAt"),
                ("prepare_at", "prepareAt"),
                ("prepare_instruction", "prepareInstruction"),
                ("follow_up_at", "followUpAt"),
                ("snooze_until", "snoozeUntil"),
                ("dedupe_key", "dedupeKey"),
                ("kind_meta", "kindMeta"),
                ("resume_status", "resumeStatus"),
                ("current_revision_id", "currentRevisionId"),
                ("created_by", "createdBy"),
                ("cancelled_at", "cancelledAt"),
                ("auto_closed_at", "autoClosedAt"),
                ("close_summary", "closeSummary"),
                ("inspection_enabled", "inspectionEnabled"),
            ] {
                if let Some(v) = m.remove(legacy_key)
                    && !v.is_null()
                {
                    // OutcomeGo waiting todos often carry `followUpAt` with `dueAt = NULL`.
                    // Promote `followUpAt` to `due_at` when absent so Calendar shows them.
                    if is_todo
                        && legacy_key == "follow_up_at"
                        && m.get("due_at").is_none_or(Value::is_null)
                    {
                        m.insert("due_at".to_owned(), v.clone());
                    }
                    meta.insert(canonical_key.to_owned(), v);
                }
            }
            m.insert("metadata".to_owned(), Value::Object(meta));
        }
        "OutcomeThread" => {
            m.entry("status".to_owned())
                .or_insert_with(|| Value::String("idle".to_owned()));
            let created = m
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("updated_at".to_owned()).or_insert(created);
        }
        "OutcomeThreadTurn" => {
            let tid = m
                .get("thread_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let seq = ctx.thread_turn_seq.entry(tid).or_insert(0);
            *seq += 1;
            m.insert("sequence".to_owned(), json!(*seq));
            let mut payload = Map::new();
            for k in [
                "plan_mode",
                "outcome_revision",
                "trigger",
                "trigger_by",
                "model",
                "result",
                "work_item_id",
                "reply",
                "error",
                "skip_reason",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    payload.insert(k.to_owned(), v);
                }
            }
            m.insert("payload".to_owned(), Value::Object(payload));
        }
        "OutcomeContractRevision" => {
            let goal = take_non_null(&mut m, "goal").unwrap_or_else(|| json!([]));
            let goal_statement = match &goal {
                Value::String(s) => s.clone(),
                Value::Array(arr) => arr
                    .first()
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| goal.to_string()),
                other => other.to_string(),
            };
            m.insert(
                "plan_mode".to_owned(),
                Value::String("contract_plan".to_owned()),
            );
            m.insert("goal_statement".to_owned(), Value::String(goal_statement));
            let mut deliv = Map::new();
            deliv.insert("goal".to_owned(), goal);
            for k in [
                "boundaries",
                "budget",
                "execution_bot_id",
                "conflicts",
                "content_hash",
                "change_summary",
                "base_revision_id",
                "source_decision_id",
                "created_by",
                "approval_proof",
                "plan",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    deliv.insert(k.to_owned(), v);
                }
            }
            m.insert("deliverables".to_owned(), Value::Object(deliv));
        }
        "OutcomeWorkItem" => {
            if m.get("plan_key")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                let fallback = m
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("work-item")
                    .to_owned();
                m.insert("plan_key".to_owned(), Value::String(fallback));
            }
            let prog_int = match m.remove("progress") {
                Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
                Some(Value::Object(obj)) => obj
                    .get("percent")
                    .or_else(|| obj.get("percentage"))
                    .or_else(|| obj.get("progress"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                _ => 0,
            };
            m.insert("progress".to_owned(), json!(prog_int));
        }
        "OutcomeHumanActionCard" => {
            let refs = take_non_null(&mut m, "references").unwrap_or_else(|| json!([]));
            m.insert("references_json".to_owned(), refs);
            let created = m
                .get("created_at")
                .cloned()
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("updated_at".to_owned()).or_insert(created);
        }
        "OutcomeHumanReceipt" => {
            if let Some(refs) = m.get("asset_refs") {
                ctx.register_assets_from_array(refs);
            }
            if let Some(obs) = m.get("observations")
                && !obs.is_null()
                && !obs.is_string()
            {
                m.insert("observations".to_owned(), Value::String(obs.to_string()));
            }
        }
        "OutcomeOutput" => {
            if let Some(asset_ref) = m.remove("asset_ref")
                && let Some(sha) = ctx.register_asset_from_ref(&asset_ref)
            {
                m.insert("asset_sha256".to_owned(), Value::String(sha));
            }
        }
        "OutcomeEvidence" => {
            if m.get("criterion_id").is_none_or(Value::is_null) {
                let fallback_cid = m
                    .get("contract_revision_id")
                    .and_then(Value::as_str)
                    .and_then(|rev| ctx.first_criterion_by_revision.get(rev))
                    .cloned();
                match fallback_cid {
                    Some(cid) => {
                        m.insert("criterion_id".to_owned(), Value::String(cid));
                    }
                    None => {
                        // Orphan evidence without any acceptance criterion cannot satisfy NOT NULL FK.
                        return Ok(None);
                    }
                }
            }
            let cap = m
                .remove("captured_at")
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("created_at".to_owned()).or_insert(cap);
        }
        "OutcomeDecision" => {
            let opt = m.remove("resolved_option").unwrap_or(Value::Null);
            let txt = m.remove("custom_text").unwrap_or(Value::Null);
            if !opt.is_null() || !txt.is_null() {
                m.insert(
                    "resolution".to_owned(),
                    json!({ "resolved_option": opt, "custom_text": txt }),
                );
            }
        }
        "LibraryEntry" => {
            let owner = m
                .get("owner_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_id".to_owned(), Value::String(owner));
            let tags = m
                .remove("tags")
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| json!([]));
            m.insert("custom_tags".to_owned(), tags);
            let pinned = m.remove("pinned_at").is_some_and(|v| !v.is_null());
            m.insert("pinned".to_owned(), json!(pinned));
            if let Some(cid) = m.get("channel_id").and_then(Value::as_str)
                && ctx.group_channel_ids.contains(cid)
            {
                m.insert("group_channel_id".to_owned(), Value::String(cid.to_owned()));
            }
            let mut sha_opt = None;
            if let Some(asset_ref) = m.remove("asset_ref") {
                sha_opt = ctx.register_asset_from_ref(&asset_ref);
            }
            if sha_opt.is_none()
                && let Some(aid) = m
                    .remove("asset_id")
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                && let Some(sha) = extract_sha256_from_str(&aid)
            {
                let byte_size = m.get("byte_size").and_then(Value::as_i64).unwrap_or(0);
                let mime_type = m
                    .get("mime_type")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream")
                    .to_owned();
                let orig = m.get("file_name").cloned().unwrap_or(Value::Null);
                sha_opt = Some(ctx.register_asset_sha(sha, byte_size, mime_type, orig, None));
            }
            if let Some(sha) = sha_opt {
                m.insert("asset_sha256".to_owned(), Value::String(sha));
            }
            m.entry("outcome_links".to_owned())
                .or_insert_with(|| json!([]));
        }
        "Routine" => {
            // TD-002-1: skip soft-deleted legacy routines and map `paused_at` -> `enabled = false`.
            if m.remove("deleted_at").is_some_and(|v| !v.is_null()) {
                return Ok(None);
            }
            if m.remove("paused_at").is_some_and(|v| !v.is_null()) {
                m.insert("enabled".to_owned(), json!(false));
            }
            let trig = take_non_null(&mut m, "trigger").unwrap_or_else(|| json!({}));
            m.insert("trigger_config".to_owned(), trig);
            if let Some(rev) = take_non_null(&mut m, "revision") {
                m.insert("current_revision".to_owned(), rev);
            }
            m.entry("current_revision".to_owned()).or_insert(json!(1));
        }
        "RoutineRevision" => {
            if let Some(rid) = m.get("routine_id").and_then(Value::as_str)
                && ctx.skipped_routine_ids.contains(rid)
            {
                return Ok(None);
            }
            let mut snap = Map::new();
            for k in [
                "name",
                "prompt",
                "schedule_text",
                "schedule_kind",
                "cron_expression",
                "interval_seconds",
                "timezone_mode",
                "timezone",
                "enabled",
                "source",
                "call_id",
                "run_id",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    snap.insert(k.to_owned(), v);
                }
            }
            m.insert("snapshot".to_owned(), Value::Object(snap));
        }
        "RoutineExecution" => {
            if let Some(rid) = m.get("routine_id").and_then(Value::as_str)
                && ctx.skipped_routine_ids.contains(rid)
            {
                return Ok(None);
            }
            if let Some(err) = m.get("error").cloned()
                && !err.is_null()
                && !err.is_string()
            {
                m.insert("error".to_owned(), Value::String(err.to_string()));
            }
        }
        "AutomationWebhook" => {
            let routine_id = m.get("routine_id").and_then(Value::as_str);
            if routine_id.is_none_or(|rid| rid.is_empty() || ctx.skipped_routine_ids.contains(rid))
            {
                // BotSeat requires `automation_webhooks.routine_id NOT NULL REFERENCES routines(id)`.
                return Ok(None);
            }
            let owner = m
                .remove("owner_id")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_user_id".to_owned(), Value::String(owner));
            let source = m
                .remove("source")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| "generic".to_owned());
            m.insert("source_kind".to_owned(), Value::String(source.clone()));
            let name = m
                .remove("external_app_key")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or(source);
            m.entry("name".to_owned()).or_insert(Value::String(name));
            let token_src = m
                .remove("api_token")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    m.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("webhook")
                        .to_owned()
                });
            m.entry("token_hash".to_owned())
                .or_insert_with(|| Value::String(sha256_hex(token_src.as_bytes())));
            if let Some(secret_str) = m
                .remove("signing_secret")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                && !secret_str.is_empty()
            {
                let enc = encrypt_secret(ctx.auth_secret, secret_str.as_bytes())?;
                m.insert(
                    "secret_enc".to_owned(),
                    Value::String(encode_pg_bytea_hex(&enc)),
                );
            }
            if let Some(rid) = m.remove("remote_id") {
                m.insert("remote_webhook_id".to_owned(), rid);
            }
            let status = m
                .remove("status")
                .and_then(|v| v.as_str().map(ToOwned::to_owned));
            let enabled = !matches!(status.as_deref(), Some("disabled" | "revoked" | "paused"));
            m.entry("enabled".to_owned()).or_insert(json!(enabled));
        }
        "CalendarFeedToken" => {
            let owner = m
                .remove("user_id")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_id".to_owned(), Value::String(owner));
            let kinds = m.remove("kinds").unwrap_or_else(|| json!([]));
            let include_links = m.remove("include_links").unwrap_or(json!(true));
            m.insert(
                "scope".to_owned(),
                json!({
                    "kinds": kinds,
                    "include_links": include_links,
                }),
            );
        }
        "CalendarSyncAccount" => {
            let owner = m
                .remove("user_id")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.default_owner_id.clone());
            m.insert("owner_id".to_owned(), Value::String(owner));
            if let Some(name) = m.remove("name") {
                m.insert("label".to_owned(), name);
            }
            m.insert("resources".to_owned(), json!([]));
            let kinds = m.remove("kinds").unwrap_or_else(|| json!([]));
            let include_tasks = m.remove("include_tasks").unwrap_or(json!(true));
            let writable = m.remove("writable").unwrap_or(json!(true));
            let include_links = m.remove("include_links").unwrap_or(json!(true));
            m.insert(
                "client_props".to_owned(),
                json!({
                    "kinds": kinds,
                    "include_tasks": include_tasks,
                    "writable": writable,
                    "include_links": include_links,
                }),
            );
            let created = m
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("updated_at".to_owned()).or_insert(created);
        }
        "SearchDocument" => {
            if let Some(raw_id) = m.get("id").and_then(Value::as_str).map(ToOwned::to_owned) {
                m.insert("id".to_owned(), Value::String(ensure_uuid_str(&raw_id)));
            }
            let etype = m
                .remove("kind")
                .unwrap_or_else(|| Value::String("document".to_owned()));
            m.insert("entity_type".to_owned(), etype);
            m.entry("owner_id".to_owned())
                .or_insert_with(|| Value::String(ctx.default_owner_id.clone()));
            let body = m
                .remove("content")
                .unwrap_or_else(|| Value::String(String::new()));
            m.insert("body".to_owned(), body);
            m.remove("search_vector");
            m.remove("tsv");
        }
        "PluginSource" => {
            m.entry("kind".to_owned())
                .or_insert_with(|| Value::String("manifest".to_owned()));
            let cat = take_non_null(&mut m, "manifest").unwrap_or_else(|| json!([]));
            m.insert("catalog_cache".to_owned(), cat);
            if let Some(refreshed) = m.remove("refreshed_at") {
                m.insert("last_synced_at".to_owned(), refreshed);
            }
            let st = m
                .remove("status")
                .and_then(|v| v.as_str().map(ToOwned::to_owned));
            m.entry("enabled".to_owned())
                .or_insert(json!(st.as_deref() != Some("disabled")));
        }
        "PluginInstallation" => {
            let pkey = m
                .get("plugin_key")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            m.entry("install_path".to_owned())
                .or_insert_with(|| Value::String(format!("/plugins/{pkey}")));
            let digest = m
                .remove("source_digest")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let manifest_bytes =
                        serde_json::to_vec(m.get("manifest").unwrap_or(&json!({})))
                            .unwrap_or_default();
                    sha256_hex(&manifest_bytes)
                });
            m.entry("sha256".to_owned())
                .or_insert(Value::String(digest));
            if let Some(inst_at) = m.remove("installed_at") {
                m.insert("created_at".to_owned(), inst_at);
            }
            let upd = m
                .get("updated_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("created_at".to_owned()).or_insert(upd);
        }
        "PluginDraft" => {
            let def = take_non_null(&mut m, "definition").unwrap_or_else(|| json!({}));
            let pkey = def
                .get("key")
                .or_else(|| def.get("pluginKey"))
                .and_then(Value::as_str)
                .or_else(|| m.get("name").and_then(Value::as_str))
                .or_else(|| m.get("id").and_then(Value::as_str))
                .unwrap_or("draft")
                .to_owned();
            m.insert("plugin_key".to_owned(), Value::String(pkey));
            let has_url = m
                .get("source_url")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            m.insert(
                "source_kind".to_owned(),
                Value::String(if has_url { "url" } else { "draft" }.to_owned()),
            );
            m.insert("manifest".to_owned(), def);
            if let Some(warns) = m.remove("warnings") {
                m.insert("validation_errors".to_owned(), warns);
            }
            m.entry("status".to_owned())
                .or_insert_with(|| Value::String("draft".to_owned()));
        }
        "PluginConnection" => {
            let conn_id = m
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let iid = m
                .get("installation_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pkey = ctx
                .installation_plugin_keys
                .get(iid)
                .cloned()
                .or_else(|| {
                    m.get("connector_key")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "unknown".to_owned());
            m.insert("plugin_key".to_owned(), Value::String(pkey.clone()));
            let label = m
                .remove("name")
                .or_else(|| m.remove("alias"))
                .unwrap_or_else(|| Value::String("default".to_owned()));
            m.insert("account_label".to_owned(), label);
            let mut cfg = take_non_null(&mut m, "configuration").unwrap_or_else(|| json!({}));
            if let Some(err) = m.remove("status_message") {
                m.insert("last_error".to_owned(), err);
            }
            let mut creds = m.remove("credentials").unwrap_or_else(|| json!({}));
            let mut status_str = m
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("disconnected")
                .to_owned();
            let mut last_error = m
                .get("last_error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);

            normalize_legacy_plugin_connection(
                &pkey,
                &conn_id,
                &mut status_str,
                &mut last_error,
                &mut cfg,
                &mut creds,
                ctx.agent_data_root,
            );

            m.insert("status".to_owned(), Value::String(status_str));
            if let Some(err) = last_error {
                m.insert("last_error".to_owned(), Value::String(err));
            }
            m.insert("config".to_owned(), cfg);
            if !creds.is_null() && creds != json!({}) {
                let bytes = serde_json::to_vec(&creds)?;
                let enc = encrypt_secret(ctx.auth_secret, &bytes)?;
                m.insert(
                    "secrets_enc".to_owned(),
                    Value::String(encode_pg_bytea_hex(&enc)),
                );
            }
        }
        "PluginInvocation" => {
            if let Some(started) = m.remove("started_at") {
                m.insert("created_at".to_owned(), started);
            }
            m.entry("created_at".to_owned())
                .or_insert_with(|| json!(Utc::now()));
            if let Some(err) = m.get("error").cloned()
                && !err.is_null()
                && !err.is_string()
            {
                m.insert("error".to_owned(), Value::String(err.to_string()));
            }
        }
        "PluginWorkItem" => {
            let mut summary = Map::new();
            for k in [
                "scope_id",
                "scope_name",
                "title",
                "actor_label",
                "history_context",
                "attention_ref",
                "origin",
                "outcome_id",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    summary.insert(k.to_owned(), v);
                }
            }
            m.insert("summary".to_owned(), Value::Object(summary));
        }
        "PluginActivity" => {
            let iid = m
                .get("installation_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pkey = ctx
                .installation_plugin_keys
                .get(iid)
                .cloned()
                .unwrap_or_else(|| "unknown".to_owned());
            m.insert("plugin_key".to_owned(), Value::String(pkey));
            let payload = take_non_null(&mut m, "metadata").unwrap_or_else(|| json!({}));
            m.insert("payload".to_owned(), payload);
        }
        "ExternalMessagingBinding" => {
            let cid = m
                .get("connection_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let plat = ctx
                .connection_platforms
                .get(cid)
                .cloned()
                .unwrap_or_else(|| "external".to_owned());
            m.entry("platform".to_owned())
                .or_insert(Value::String(plat));
            if let Some(lo) = m.remove("lease_owner") {
                m.insert("poll_lease_owner".to_owned(), lo);
            }
            if let Some(le) = m.remove("lease_expires_at") {
                m.insert("poll_lease_expires_at".to_owned(), le);
            }
            let mut cfg = Map::new();
            for k in [
                "inbound_policy",
                "status",
                "reminder_enabled",
                "reminder_time",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    cfg.insert(k.to_owned(), v);
                }
            }
            m.insert("config".to_owned(), Value::Object(cfg));
        }
        "ExternalChannelMapping" => {
            if let Some(peer) = m.remove("peer_id") {
                m.insert("external_chat_id".to_owned(), peer);
            }
        }
        "ExternalMessageReceipt" => {
            if let Some(ph) = m.remove("payload_hash") {
                m.insert("content_hash".to_owned(), ph);
            }
            let fallback_hash = sha256_hex(
                m.get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("receipt")
                    .as_bytes(),
            );
            m.entry("content_hash".to_owned())
                .or_insert_with(|| Value::String(fallback_hash));
            let created = take_non_null(&mut m, "created_at").unwrap_or_else(|| json!(Utc::now()));
            m.insert("received_at".to_owned(), created);
        }
        "ExternalOutboundDelivery" => {
            if let Some(cid) = take_non_null(&mut m, "call_id") {
                m.insert("delivery_key".to_owned(), cid);
            }
            if let Some(cmid) = m.remove("channel_message_id") {
                m.insert("source_message_id".to_owned(), cmid);
            }
            let payload = take_non_null(&mut m, "provider_result").unwrap_or_else(|| json!({}));
            m.insert("payload".to_owned(), payload);
            if let Some(lo) = m.remove("delivery_lease_owner") {
                m.insert("lease_owner".to_owned(), lo);
            }
            if let Some(le) = m.remove("delivery_lease_expires_at") {
                m.insert("lease_expires_at".to_owned(), le);
            }
            if let Some(em) = m.remove("error_message") {
                m.insert("last_error".to_owned(), em);
            }
            if m.get("attempts").is_none_or(Value::is_null) {
                let att = m
                    .remove("attempt_count")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                m.insert("attempts".to_owned(), json!(att));
            }
        }
        "ProcessSecret" => {
            let val_str = m
                .remove("value")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_default();
            let enc = encrypt_secret(ctx.auth_secret, val_str.as_bytes())?;
            m.insert(
                "secret_enc".to_owned(),
                Value::String(encode_pg_bytea_hex(&enc)),
            );
            let upd = m
                .get("updated_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("created_at".to_owned()).or_insert(upd);
        }
        "VoiceSession" => {
            m.entry("owner_user_id".to_owned())
                .or_insert_with(|| Value::String(ctx.default_owner_id.clone()));
            m.entry("mode".to_owned())
                .or_insert_with(|| Value::String("single".to_owned()));
            let prov = m
                .remove("provider")
                .unwrap_or_else(|| Value::String("openai".to_owned()));
            m.insert("provider_id".to_owned(), prov);
            let mut pmeta = Map::new();
            for k in [
                "voice",
                "client_platform",
                "client_instance_id",
                "route_summary",
                "close_reason",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    pmeta.insert(k.to_owned(), v);
                }
            }
            m.insert("provider_metadata".to_owned(), Value::Object(pmeta));
            let created = m
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("started_at".to_owned()).or_insert(created);
        }
        "VoiceTurn" => {
            let sid = m
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let seq = ctx.voice_turn_seq.entry(sid).or_insert(0);
            *seq += 1;
            m.insert("sequence".to_owned(), json!(*seq));
            if let Some(tr) = m.remove("transcript") {
                m.insert("transcript_user".to_owned(), tr);
            }
            let created = m
                .get("created_at")
                .cloned()
                .unwrap_or_else(|| json!(Utc::now()));
            m.entry("started_at".to_owned()).or_insert(created);
        }
        "Computer" => {
            m.entry("owner_user_id".to_owned())
                .or_insert_with(|| Value::String(ctx.default_owner_id.clone()));
            let base_url = m
                .remove("endpoint_url")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "http://computer:8790".to_owned());
            m.insert("base_url".to_owned(), Value::String(base_url));
            let legacy_status = m
                .get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if m.get("lifecycle_state")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                let mapped_state = match legacy_status.as_deref() {
                    Some("starting") => "provisioning",
                    Some("ready") => "ready",
                    Some("unavailable" | "degraded") => "degraded",
                    Some("draining") => "draining",
                    Some("frozen") => "frozen",
                    Some("revoked") => "revoked",
                    Some("reclaimed") => "reclaimed",
                    _ => "ready",
                };
                m.insert(
                    "lifecycle_state".to_owned(),
                    Value::String(mapped_state.to_owned()),
                );
            }
            if m.get("role")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                m.insert("role".to_owned(), Value::String("default".to_owned()));
            }
            if m.get("isolation_rank").is_none_or(Value::is_null) {
                m.insert("isolation_rank".to_owned(), json!(0));
            }
            if m.get("browser_profile_mode")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                m.insert(
                    "browser_profile_mode".to_owned(),
                    Value::String("shared".to_owned()),
                );
            }
            if let Some(ep) = m.remove("control_token_epoch")
                && !ep.is_null()
            {
                m.insert("control_epoch".to_owned(), ep);
            }
            if m.get("control_epoch").is_none_or(Value::is_null) {
                m.insert("control_epoch".to_owned(), json!(1));
            }
            if let Some(ls) = m.remove("last_seen_at") {
                m.insert("last_heartbeat_at".to_owned(), ls);
            }
            let mut caps = m
                .remove("capabilities")
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            for k in [
                "status",
                "hub_allocation_id",
                "viewer_host",
                "isolation_tier",
                "allocation_revision",
                "policy_revision",
                "expires_at",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    caps.insert(k.to_owned(), v);
                }
            }
            m.insert("capabilities".to_owned(), Value::Object(caps));
        }
        "HostMachine" => {
            let raw_mid = m
                .get("machine_id")
                .and_then(Value::as_str)
                .unwrap_or("host-machine")
                .to_owned();
            let mid = ensure_uuid_str(&raw_mid);
            m.insert("id".to_owned(), Value::String(mid.clone()));
            m.insert("machine_id".to_owned(), Value::String(mid));
            m.entry("owner_user_id".to_owned())
                .or_insert_with(|| Value::String(ctx.default_owner_id.clone()));
            let label = m
                .remove("label")
                .unwrap_or_else(|| Value::String("Host Machine".to_owned()));
            m.insert("display_name".to_owned(), label);
            let fp = m
                .remove("hardware_fingerprint")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or(raw_mid);
            m.insert(
                "hardware_fingerprint_hash".to_owned(),
                Value::String(sha256_hex(fp.as_bytes())),
            );
            if m.get("credential_hash").and_then(Value::as_str).is_none() {
                m.insert("credential_hash".to_owned(), Value::String(String::new()));
            }
            let messages_enabled = m.remove("messages_enabled").unwrap_or(json!(false));
            let messages_permissions = m.remove("messages_permissions").unwrap_or(Value::Null);
            let messages_send_without_asking = m
                .remove("messages_send_without_asking")
                .unwrap_or(json!(false));
            let screen_enabled = m.remove("screen_enabled").unwrap_or(json!(false));
            let screen_permissions = m.remove("screen_permissions").unwrap_or(Value::Null);
            m.insert(
                "capabilities".to_owned(),
                json!({
                    "messages_enabled": messages_enabled,
                    "messages_permissions": messages_permissions,
                    "messages_send_without_asking": messages_send_without_asking,
                    "screen_enabled": screen_enabled,
                    "screen_permissions": screen_permissions,
                }),
            );
        }
        "HostMachineGrant" => {
            if let Some(raw_mid) = m
                .get("machine_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            {
                m.insert(
                    "machine_id".to_owned(),
                    Value::String(ensure_uuid_str(&raw_mid)),
                );
            }
            if m.get("allow_host_shell").is_none_or(Value::is_null) {
                m.insert("allow_host_shell".to_owned(), json!(false));
            }
            if m.get("allow_file_transfer").is_none_or(Value::is_null) {
                m.insert("allow_file_transfer".to_owned(), json!(false));
            }
        }
        "ModelUsageRecord" => {
            let task_kind = m
                .remove("task_type")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "chat".to_owned());
            m.insert("task_kind".to_owned(), Value::String(task_kind));
            let acc_status = m
                .remove("usage_status")
                .unwrap_or_else(|| Value::String("known".to_owned()));
            m.insert("accounting_status".to_owned(), acc_status);
            if let Some(ci) = m.remove("cached_input_tokens") {
                m.insert("cache_read_tokens".to_owned(), ci);
            }
            if m.get("provider_id")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                m.insert(
                    "provider_id".to_owned(),
                    Value::String("unknown".to_owned()),
                );
            }
            if m.get("model_id")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                m.insert("model_id".to_owned(), Value::String("unknown".to_owned()));
            }
        }
        "BotHandoverRecord" => {
            m.entry("handover_format".to_owned())
                .or_insert_with(|| Value::String("portable-archive-v1".to_owned()));
            if m.get("idempotency_key")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                let fallback = m
                    .get("handover_id")
                    .and_then(Value::as_str)
                    .unwrap_or("handover")
                    .to_owned();
                m.insert("idempotency_key".to_owned(), Value::String(fallback));
            }
        }
        "EnterpriseChannelBinding" => {
            if m.get("after_sequence").is_none_or(Value::is_null) {
                m.insert("after_sequence".to_owned(), json!(0));
            }
        }
        "EnterpriseDelegation" => {
            if let Some(assignee) = m.remove("assignee_user_id") {
                m.insert("recipient_user_id".to_owned(), assignee);
            }
            let mut payload = Map::new();
            for k in [
                "executor_bot_id",
                "cost_center_or_project",
                "purpose",
                "scope",
                "expected_deliverable",
                "acceptance_criteria",
                "due_at",
                "rework_round",
                "latest_delivery_version",
                "needs_verification",
                "late_receipt_notices",
                "revocation_reason",
            ] {
                if let Some(v) = m.remove(k)
                    && !v.is_null()
                {
                    payload.insert(k.to_owned(), v);
                }
            }
            m.insert("payload".to_owned(), Value::Object(payload));
        }
        _ => {}
    }

    Ok(Some(Value::Object(m)))
}

fn rename_key(m: &mut Map<String, Value>, from: &str, to: &str) {
    if let Some(v) = m.remove(from) {
        m.insert(to.to_owned(), v);
    }
}

fn try_reencrypt_legacy_voice(ctx: &LegacyExportCtx<'_>, raw: Option<&Value>) -> Option<String> {
    let enc = raw
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())?;
    let plain = decrypt_legacy_voice_secret(ctx.source_secret, enc).ok()?;
    if plain.is_empty() {
        return None;
    }
    encrypt_jsonb_secret(ctx.auth_secret, &plain).ok()
}

/// Transform a normalized (`snake_case`) legacy settings row into BotSeat's exact runtime
/// `camelCase` JSONB schema while re-encrypting legacy OutcomeGo AES-GCM secrets.
fn transform_legacy_singleton_setting(
    model: &str,
    mut norm: Map<String, Value>,
    ctx: &LegacyExportCtx<'_>,
) -> Result<Map<String, Value>, DbError> {
    norm.remove("id");
    match model {
        "FeatureSettings" => {
            for (from, to) in [
                ("outcomes_enabled", "outcomesEnabled"),
                ("stream_bot_replies", "streamBotReplies"),
                ("planner_bot_id", "plannerBotId"),
                ("reviewer_bot_id", "reviewerBotId"),
                ("planner_model", "plannerModel"),
                ("reviewer_model", "reviewerModel"),
                ("utility_model", "utilityModel"),
                ("routine_model", "routineModel"),
                ("environment_note", "environmentNote"),
                ("task_policy", "taskPolicy"),
                ("activity_panel_since", "activityPanelSince"),
            ] {
                rename_key(&mut norm, from, to);
            }
            Ok(norm)
        }
        "NotificationPreferences" => {
            rename_key(&mut norm, "smart_enabled", "smartEnabled");
            rename_key(&mut norm, "bot_message_level", "botMessageLevel");
            Ok(norm)
        }
        "UserTimeZoneSettings" => {
            rename_key(&mut norm, "detected", "detectedTimeZone");
            rename_key(&mut norm, "override", "overrideTimeZone");
            Ok(norm)
        }
        "ImageGenerationSettings" => {
            for (from, to) in [
                ("provider_id", "providerId"),
                ("model_id", "modelId"),
                ("edit_provider_id", "editProviderId"),
                ("edit_model_id", "editModelId"),
                ("max_calls_per_turn", "maxCallsPerTurn"),
            ] {
                rename_key(&mut norm, from, to);
            }
            Ok(norm)
        }
        "AutomationWebhookSettings" => {
            rename_key(&mut norm, "public_url", "publicUrl");
            rename_key(&mut norm, "plugin_webhook_base_url", "pluginWebhookBaseUrl");
            Ok(norm)
        }
        "BrowserNetworkSettings" => {
            for (from, to) in [
                ("computer_id", "computerId"),
                ("deployment_id", "deploymentId"),
                ("machine_id", "machineId"),
                ("source_order", "sourceOrder"),
            ] {
                rename_key(&mut norm, from, to);
            }
            Ok(norm)
        }
        "ComputerDisplaySettings" | "ComputerNetworkPolicy" => {
            rename_key(&mut norm, "computer_id", "computerId");
            Ok(norm)
        }
        "LibraryPreferences" => {
            rename_key(&mut norm, "owner_id", "ownerId");
            rename_key(&mut norm, "hidden_bot_ids", "hiddenBotIds");
            Ok(norm)
        }
        "ApnsSettings" => {
            let key_id = norm
                .remove("key_id")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_default();
            let team_id = norm
                .remove("team_id")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_default();
            let topic = norm
                .remove("topic")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_default();
            let raw_enc = norm
                .remove("encrypted_private_key")
                .and_then(|v| v.as_str().map(ToOwned::to_owned));
            let reencrypted = match (ctx.control_token, raw_enc.as_deref()) {
                (Some(tok), Some(enc)) if !enc.is_empty() => {
                    match decrypt_legacy_apns_private_key(tok, enc, &key_id, &team_id, &topic) {
                        Ok(pem) => Some(encrypt_jsonb_secret(ctx.auth_secret, &pem)?),
                        Err(_) => None,
                    }
                }
                _ => None,
            };
            let mut out = Map::new();
            out.insert("keyId".to_owned(), Value::String(key_id));
            out.insert("teamId".to_owned(), Value::String(team_id));
            out.insert("topic".to_owned(), Value::String(topic));
            if let Some(enc) = reencrypted {
                out.insert("privateKeyEnc".to_owned(), Value::String(enc));
            }
            Ok(out)
        }
        "VoiceSettings" => {
            let volc_key =
                try_reencrypt_legacy_voice(ctx, norm.get("encrypted_volcengine_api_key"));
            let deepgram_key =
                try_reencrypt_legacy_voice(ctx, norm.get("encrypted_deepgram_api_key"));
            let stt_key = try_reencrypt_legacy_voice(ctx, norm.get("encrypted_stt_key"));
            let tts_key = try_reencrypt_legacy_voice(ctx, norm.get("encrypted_tts_key"));

            let mut routing = norm.get("routing").cloned().unwrap_or(Value::Null);
            let gemini_raw = routing
                .as_object()
                .and_then(|r| {
                    r.get("encrypted_gemini_api_key")
                        .or_else(|| r.get("encryptedGeminiApiKey"))
                })
                .cloned();
            let gemini_key = try_reencrypt_legacy_voice(ctx, gemini_raw.as_ref());
            if let Some(r_obj) = routing.as_object_mut() {
                r_obj.remove("encrypted_gemini_api_key");
                r_obj.remove("encryptedGeminiApiKey");
            }

            let out = json!({
                "enabled": norm.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                "realtimeMode": "auto",
                "defaultProvider": norm.get("provider").and_then(Value::as_str).unwrap_or("volcengine"),
                "volcengine": {
                    "baseUrl": norm.get("volcengine_base_url").and_then(Value::as_str).unwrap_or("https://openspeech.bytedance.com"),
                    "sttUrl": norm.get("volcengine_stt_url").and_then(Value::as_str).unwrap_or(""),
                    "ttsUrl": norm.get("volcengine_tts_url").and_then(Value::as_str).unwrap_or(""),
                    "resourceId": norm.get("volcengine_stt_resource_id").and_then(Value::as_str).unwrap_or("volc.seedasr.sauc.duration"),
                    "ttsResourceId": norm.get("volcengine_tts_resource_id").and_then(Value::as_str).unwrap_or("seed-tts-2.0"),
                    "encryptedApiKey": volc_key,
                },
                "deepgram": {
                    "baseUrl": norm.get("deepgram_base_url").and_then(Value::as_str).unwrap_or("https://api.deepgram.com"),
                    "sttUrl": "",
                    "ttsUrl": "",
                    "resourceId": "",
                    "ttsResourceId": "",
                    "encryptedApiKey": deepgram_key,
                },
                "gemini": {
                    "baseUrl": "https://generativelanguage.googleapis.com",
                    "sttUrl": "",
                    "ttsUrl": "",
                    "resourceId": "",
                    "ttsResourceId": "",
                    "encryptedApiKey": gemini_key,
                },
                "sttModel": norm.get("stt_model").and_then(Value::as_str).unwrap_or(""),
                "ttsModel": norm.get("tts_model").and_then(Value::as_str).unwrap_or(""),
                "voice": norm.get("voice").and_then(Value::as_str).unwrap_or(""),
                "language": norm.get("language").and_then(Value::as_str).unwrap_or(""),
                "narrationModel": norm.get("narration_model").and_then(Value::as_str).unwrap_or(""),
                "interaction": norm.get("interaction").cloned().unwrap_or_else(|| json!({})),
                "routing": routing,
                "compatSttKeyEnc": stt_key,
                "compatTtsKeyEnc": tts_key,
            });
            Ok(out.as_object().cloned().unwrap_or_default())
        }
        _ => Ok(norm),
    }
}

/// OutcomeGo v1 allowed `channel_message.sequence` (and `channel_notification.sequence`) to be
/// unique per-channel rather than globally unique, whereas BotSeat v2 enforces global uniqueness
/// (`channel_messages_sequence_key`, `channel_notifications_pkey`). When collisions exist, assign
/// deterministic globally unique `1..=N` sequences while preserving per-channel ordering and
/// remapping dependent cursors (`channel_notifications.message_sequence`, `channel_read_states`,
/// `channels.muted_through_notification_seq`).
fn normalize_legacy_global_sequences(bucketed: &mut BTreeMap<String, Vec<Value>>) {
    fn remap_cursor(pairs: &[(i64, i64)], old_cursor: i64) -> i64 {
        if old_cursor <= 0 {
            return 0;
        }
        let mut best = 0i64;
        for &(old_s, new_s) in pairs {
            if old_s <= old_cursor && new_s > best {
                best = new_s;
            }
        }
        best
    }

    // 1. `channel_messages.sequence`
    let msg_has_collision = bucketed.get("channel_messages").is_some_and(|rows| {
        let mut seen = HashSet::with_capacity(rows.len());
        rows.iter().any(|r| {
            let seq = r.get("sequence").and_then(Value::as_i64).unwrap_or(0);
            seq <= 0 || !seen.insert(seq)
        })
    });
    if msg_has_collision {
        let mut per_channel_map: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        if let Some(rows) = bucketed.get_mut("channel_messages") {
            rows.sort_by(|a, b| {
                compare_json_field(a.get("sequence"), b.get("sequence"))
                    .then_with(|| compare_json_field(a.get("created_at"), b.get("created_at")))
                    .then_with(|| compare_json_field(a.get("id"), b.get("id")))
            });
            for (idx, row) in rows.iter_mut().enumerate() {
                let new_seq = (idx as i64) + 1;
                if let Some(obj) = row.as_object_mut() {
                    let old_seq = obj.get("sequence").and_then(Value::as_i64).unwrap_or(0);
                    if let Some(cid) = obj.get("channel_id").and_then(Value::as_str) {
                        per_channel_map
                            .entry(cid.to_owned())
                            .or_default()
                            .push((old_seq, new_seq));
                    }
                    obj.insert("sequence".to_owned(), json!(new_seq));
                }
            }
        }
        if let Some(notifs) = bucketed.get_mut("channel_notifications") {
            for row in notifs.iter_mut() {
                if let Some(obj) = row.as_object_mut()
                    && let Some(old_mseq) = obj.get("message_sequence").and_then(Value::as_i64)
                    && let Some(cid) = obj.get("channel_id").and_then(Value::as_str)
                    && let Some(pairs) = per_channel_map.get(cid)
                {
                    let mapped = pairs
                        .iter()
                        .find(|&&(o, _)| o == old_mseq)
                        .map(|&(_, n)| n)
                        .unwrap_or_else(|| remap_cursor(pairs, old_mseq));
                    if mapped > 0 {
                        obj.insert("message_sequence".to_owned(), json!(mapped));
                    }
                }
            }
        }
        if let Some(states) = bucketed.get_mut("channel_read_states") {
            for row in states.iter_mut() {
                if let Some(obj) = row.as_object_mut()
                    && let Some(old_read) = obj.get("last_read_sequence").and_then(Value::as_i64)
                    && old_read > 0
                    && let Some(cid) = obj.get("channel_id").and_then(Value::as_str)
                    && let Some(pairs) = per_channel_map.get(cid)
                {
                    obj.insert(
                        "last_read_sequence".to_owned(),
                        json!(remap_cursor(pairs, old_read)),
                    );
                }
            }
        }
    }

    // 2. `channel_notifications.sequence`
    let notif_has_collision = bucketed.get("channel_notifications").is_some_and(|rows| {
        let mut seen = HashSet::with_capacity(rows.len());
        rows.iter().any(|r| {
            let seq = r.get("sequence").and_then(Value::as_i64).unwrap_or(0);
            seq <= 0 || !seen.insert(seq)
        })
    });
    if notif_has_collision {
        let mut per_channel_map: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        if let Some(rows) = bucketed.get_mut("channel_notifications") {
            rows.sort_by(|a, b| {
                compare_json_field(a.get("sequence"), b.get("sequence"))
                    .then_with(|| compare_json_field(a.get("created_at"), b.get("created_at")))
                    .then_with(|| compare_json_field(a.get("id"), b.get("id")))
            });
            for (idx, row) in rows.iter_mut().enumerate() {
                let new_seq = (idx as i64) + 1;
                if let Some(obj) = row.as_object_mut() {
                    let old_seq = obj.get("sequence").and_then(Value::as_i64).unwrap_or(0);
                    if let Some(cid) = obj.get("channel_id").and_then(Value::as_str) {
                        per_channel_map
                            .entry(cid.to_owned())
                            .or_default()
                            .push((old_seq, new_seq));
                    }
                    obj.insert("sequence".to_owned(), json!(new_seq));
                }
            }
        }
        if let Some(states) = bucketed.get_mut("channel_read_states") {
            for row in states.iter_mut() {
                if let Some(obj) = row.as_object_mut()
                    && let Some(old_read) = obj
                        .get("last_read_notification_sequence")
                        .and_then(Value::as_i64)
                    && old_read > 0
                    && let Some(cid) = obj.get("channel_id").and_then(Value::as_str)
                    && let Some(pairs) = per_channel_map.get(cid)
                {
                    obj.insert(
                        "last_read_notification_sequence".to_owned(),
                        json!(remap_cursor(pairs, old_read)),
                    );
                }
            }
        }
        if let Some(channels) = bucketed.get_mut("channels") {
            for row in channels.iter_mut() {
                if let Some(obj) = row.as_object_mut()
                    && let Some(old_muted) = obj
                        .get("muted_through_notification_seq")
                        .and_then(Value::as_i64)
                    && old_muted > 0
                    && let Some(cid) = obj.get("id").and_then(Value::as_str)
                    && let Some(pairs) = per_channel_map.get(cid)
                {
                    obj.insert(
                        "muted_through_notification_seq".to_owned(),
                        json!(remap_cursor(pairs, old_muted)),
                    );
                }
            }
        }
    }
}

/// Maps canonical `botseat_*` legacy table names to actual physical PostgreSQL table names,
/// supporting both `botseat_*` and OutcomeGo's `outcomego_*` table prefixes transparently.
struct LegacyTableMap {
    physical: HashMap<String, String>,
}

impl LegacyTableMap {
    fn from_pg_tables(tables: impl IntoIterator<Item = String>) -> Self {
        let raw: Vec<String> = tables.into_iter().collect();
        let mut physical = HashMap::with_capacity(raw.len() * 2);
        // Map `outcomego_<name>` under canonical `botseat_<name>` first, then insert exact names
        // so an explicit `botseat_<name>` takes precedence if both somehow exist.
        for t in &raw {
            if let Some(rest) = t.strip_prefix("outcomego_") {
                physical.insert(format!("botseat_{rest}"), t.clone());
            }
        }
        for t in raw {
            physical.insert(t.clone(), t);
        }
        Self { physical }
    }

    fn contains(&self, canonical: &str) -> bool {
        self.physical.contains_key(canonical)
    }

    fn resolve<'a>(&'a self, canonical: &'a str) -> Option<&'a str> {
        self.physical.get(canonical).map(String::as_str)
    }
}

/// Fetches all rows from a legacy PG table, normalizes top-level `camelCase` column keys to
/// `snake_case` (preserving nested JSONB payloads verbatim), and applies deterministic Rust-side
/// sorting so queries never depend on physical column casing (`"createdAt"` vs `created_at`).
async fn fetch_pg_rows(
    tx: &mut Transaction<'_, Postgres>,
    tables: &LegacyTableMap,
    canonical_table: &str,
    order_by: Option<&str>,
) -> Result<Vec<Value>, DbError> {
    let Some(pg_table) = tables.resolve(canonical_table) else {
        return Ok(Vec::new());
    };
    let sql = format!("SELECT to_jsonb(t) AS row_json FROM public.\"{pg_table}\" AS t");
    let rows = sqlx::query(&sql).fetch_all(&mut **tx).await?;
    let mut out: Vec<Value> = rows
        .iter()
        .map(|r| {
            let val = r.try_get::<Value, _>("row_json")?;
            Ok(normalize_top_level_keys_snake(val))
        })
        .collect::<Result<Vec<_>, DbError>>()?;

    if let Some(spec) = order_by {
        let keys: Vec<(&str, bool)> = spec
            .split(',')
            .filter_map(|part| {
                let mut toks = part.split_whitespace();
                let col = toks.next()?;
                let desc = toks
                    .next()
                    .is_some_and(|dir| dir.eq_ignore_ascii_case("DESC"));
                Some((col, desc))
            })
            .collect();
        if !keys.is_empty() {
            out.sort_by(|a, b| {
                for &(col, desc) in &keys {
                    let ord = compare_json_field(a.get(col), b.get(col));
                    if ord != std::cmp::Ordering::Equal {
                        return if desc { ord.reverse() } else { ord };
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
    }

    Ok(out)
}

fn normalize_top_level_keys_snake(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(camel_to_snake(&k), v);
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn compare_json_field(a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
    match (a, b) {
        (None | Some(Value::Null), None | Some(Value::Null)) => std::cmp::Ordering::Equal,
        (None | Some(Value::Null), _) => std::cmp::Ordering::Greater,
        (_, None | Some(Value::Null)) => std::cmp::Ordering::Less,
        (Some(Value::Number(na)), Some(Value::Number(nb))) => {
            if let (Some(ia), Some(ib)) = (na.as_i64(), nb.as_i64()) {
                ia.cmp(&ib)
            } else {
                na.to_string().cmp(&nb.to_string())
            }
        }
        (Some(Value::String(sa)), Some(Value::String(sb))) => sa.cmp(sb),
        (Some(va), Some(vb)) => va.to_string().cmp(&vb.to_string()),
    }
}

fn get_or_init_setting<'a>(
    settings_by_ns: &'a mut BTreeMap<String, Map<String, Value>>,
    namespace: &str,
) -> &'a mut Map<String, Value> {
    settings_by_ns
        .entry(namespace.to_owned())
        .or_insert_with(|| {
            let mut m = Map::new();
            m.insert("namespace".to_owned(), Value::String(namespace.to_owned()));
            m.insert("value".to_owned(), json!({}));
            m.insert("version".to_owned(), json!(1));
            m.insert("updated_at".to_owned(), json!(Utc::now()));
            m
        })
}

fn insert_brief_cache_entry(outcome: &mut Value, key: &str, val: Value) {
    if let Some(o_obj) = outcome.as_object_mut() {
        let cache = o_obj
            .entry("brief_cache".to_owned())
            .or_insert_with(|| json!({}));
        if !cache.is_object() {
            *cache = json!({});
        }
        if let Some(c_obj) = cache.as_object_mut() {
            c_obj.insert(key.to_owned(), val);
        }
    }
}

fn take_non_null(m: &mut Map<String, Value>, key: &str) -> Option<Value> {
    m.remove(key).filter(|v| !v.is_null())
}

fn req_str<'a>(val: &'a Value, field: &str, table: &str) -> Result<&'a str, DbError> {
    val.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DbError::archive(
                "missing_required_legacy_field",
                format!("Required field '{field}' is missing or empty in '{table}'"),
            )
        })
}

fn stringify_optional_json(val: Option<&Value>) -> Value {
    match val {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(other) => Value::String(other.to_string()),
    }
}

fn map_legacy_inbox_queue(ev_type: &str) -> &'static str {
    let lower = ev_type.to_ascii_lowercase();
    if lower.contains("provision") {
        "bot-provision"
    } else if lower.contains("transcript") {
        "transcript-project"
    } else if lower.contains("routine") || lower.contains("automation") || lower.contains("webhook")
    {
        "automation"
    } else if lower.contains("outcome") {
        "outcome"
    } else if lower.contains("push") || lower.contains("notif") {
        "push"
    } else if lower.contains("enterprise") || lower.contains("collab") || lower.contains("deleg") {
        "enterprise-collab"
    } else if lower.contains("maint") || lower.contains("curat") {
        "maintenance"
    } else {
        "bot-wake"
    }
}

fn ensure_uuid_str(raw: &str) -> String {
    if Uuid::parse_str(raw).is_ok() {
        raw.to_owned()
    } else {
        stable_uuid_str(raw)
    }
}

fn stable_uuid_str(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"botseat-legacy-uuid-v1:");
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set RFC 4122 version 5 & variant bits so it is always a canonical valid UUID.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "skill".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn normalize_object_keys_snake_recursive(val: Value) -> Map<String, Value> {
    match normalize_value_keys_recursive(val) {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn normalize_value_keys_recursive(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(camel_to_snake(&k), normalize_value_keys_recursive(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(normalize_value_keys_recursive)
                .collect(),
        ),
        other => other,
    }
}

fn camel_to_snake(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    for (idx, ch) in input.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if idx > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Read OutcomeGo's `agent-data/settings.json` and translate `pinnedAgentIds` /
/// `sidebarSections` / `sidebarMeta` into BotSeat v2's `system_settings[sidebar_layout]`.
fn export_sidebar_layout_setting(agent_data_root: &Path, owner_user_id: &str) -> Option<Value> {
    let raw = std::fs::read(agent_data_root.join("settings.json")).ok()?;
    let doc: Value = serde_json::from_slice(&raw).ok()?;
    let obj = doc.as_object()?;

    let mut pinned_ids: Vec<String> = Vec::new();
    if let Some(arr) = obj.get("pinnedAgentIds").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !pinned_ids.iter().any(|x| x == s)
            {
                pinned_ids.push(s.to_owned());
            }
        }
    }

    let mut sections: Vec<Value> = Vec::new();
    let mut section_by_channel = Map::new();
    let mut seen_section_ids: HashSet<String> = HashSet::new();
    if let Some(arr) = obj.get("sidebarSections").and_then(Value::as_array) {
        for item in arr {
            let Some(sec) = item.as_object() else {
                continue;
            };
            let Some(sec_id) = sec
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            // OutcomeGo uses synthetic `__agents__` ("Unassigned") for ungrouped bots;
            // BotSeat v2 renders ungrouped items automatically outside user sections.
            if sec_id == "__agents__" || !seen_section_ids.insert(sec_id.to_owned()) {
                continue;
            }
            let name: String = sec
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .chars()
                .take(48)
                .collect();
            let collapsed = sec
                .get("isCollapsed")
                .or_else(|| sec.get("collapsed"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            sections.push(json!({
                "id": sec_id,
                "name": name,
                "collapsed": collapsed,
            }));
            for list_key in ["agentIds", "channelIds"] {
                if let Some(ids) = sec.get(list_key).and_then(Value::as_array) {
                    for id_val in ids {
                        if let Some(id_str) =
                            id_val.as_str().map(str::trim).filter(|s| !s.is_empty())
                        {
                            section_by_channel
                                .insert(id_str.to_owned(), Value::String(sec_id.to_owned()));
                        }
                    }
                }
            }
        }
    }

    if pinned_ids.is_empty() && sections.is_empty() {
        return None;
    }

    let meta = obj.get("sidebarMeta").and_then(Value::as_object);
    let revision = meta
        .and_then(|m| m.get("revision"))
        .and_then(Value::as_i64)
        .filter(|&r| r > 0)
        .unwrap_or(1);
    let updated_at = meta
        .and_then(|m| m.get("updatedAt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));

    let mut root = Map::new();
    root.insert(
        owner_user_id.to_owned(),
        json!({
            "version": 2,
            "pinnedIds": pinned_ids,
            "sections": sections,
            "sectionByChannel": Value::Object(section_by_channel),
            "revision": revision,
            "updatedAt": updated_at,
        }),
    );
    Some(Value::Object(root))
}

/// Propagate `hidden_from_sidebar` from subagent child bots onto `bots.preferences` and onto
/// any `bot_dm` channels whose members are exclusively hidden bots.
fn propagate_hidden_sidebar_flags(bucketed: &mut BTreeMap<String, Vec<Value>>) {
    let mut hidden_bot_ids: HashSet<String> = HashSet::new();
    if let Some(bots) = bucketed.get("bots") {
        for bot in bots {
            if bot
                .get("preferences")
                .and_then(|p| p.get("hidden_from_sidebar"))
                .and_then(Value::as_bool)
                == Some(true)
                && let Some(id) = bot.get("id").and_then(Value::as_str)
            {
                hidden_bot_ids.insert(id.to_owned());
            }
        }
    }
    if let Some(subagents) = bucketed.get("subagents") {
        for sub in subagents {
            if let Some(cid) = sub.get("child_bot_id").and_then(Value::as_str) {
                hidden_bot_ids.insert(cid.to_owned());
            }
        }
    }
    if hidden_bot_ids.is_empty() {
        return;
    }

    if let Some(bots) = bucketed.get_mut("bots") {
        for bot in bots.iter_mut() {
            let Some(id) = bot.get("id").and_then(Value::as_str) else {
                continue;
            };
            if hidden_bot_ids.contains(id)
                && let Some(prefs) = bot.get_mut("preferences").and_then(Value::as_object_mut)
            {
                prefs.insert("hidden_from_sidebar".to_owned(), json!(true));
            }
        }
    }

    let mut members_by_channel: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(members) = bucketed.get("channel_members") {
        for mem in members {
            if let (Some(cid), Some(bid)) = (
                mem.get("channel_id").and_then(Value::as_str),
                mem.get("bot_id").and_then(Value::as_str),
            ) {
                members_by_channel
                    .entry(cid.to_owned())
                    .or_default()
                    .push(bid.to_owned());
            }
        }
    }

    if let Some(channels) = bucketed.get_mut("channels") {
        for ch in channels.iter_mut() {
            if ch.get("kind").and_then(Value::as_str) != Some("bot_dm") {
                continue;
            }
            let Some(cid) = ch.get("id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(member_bots) = members_by_channel.get(cid)
                && !member_bots.is_empty()
                && member_bots.iter().all(|bid| hidden_bot_ids.contains(bid))
                && let Some(obj) = ch.as_object_mut()
            {
                obj.insert("hidden_from_sidebar".to_owned(), json!(true));
            }
        }
    }
}

fn is_internal_legacy_run_origin(origin: &str) -> bool {
    matches!(
        origin,
        "routine"
            | "background_revival"
            | "agent"
            | "event"
            | "outcome"
            | "curation"
            | "voice_digest_silent"
            | "voice_background"
            | "subagent"
            | "automation"
    )
}

fn is_internal_legacy_prompt_content(content: &str) -> bool {
    content.contains("[SANDHIDDENPROMPT]") || content.contains("[A background task just completed]")
}

fn unwrap_legacy_user_query(content: &str) -> String {
    if let Some(start) = content.find("<user_query>")
        && let Some(end) = content[start + "<user_query>".len()..].rfind("</user_query>")
    {
        let inner =
            content[start + "<user_query>".len()..start + "<user_query>".len() + end].trim();
        if !inner.is_empty() {
            return inner.to_owned();
        }
    }
    content.to_owned()
}

/// Detect OutcomeGo's legacy ASCII preset icon slugs (`classic`, `chip`, `owl`, `periscope`,
/// `tv-head`, `hex-visor`, `goggles`, `helmet`, `terminal`, `pod`, `bulb`, etc.) while preserving
/// BotSeat v2 `robot-v1-*` icons, image URLs, emojis, and single-character badges.
fn is_legacy_outcomego_icon_slug(icon: &str) -> bool {
    if icon.len() < 2 || is_valid_robot_icon(icon) {
        return false;
    }
    let bytes = icon.as_bytes();
    bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Map OutcomeGo's hex color strings (`#ff7a1a`, `#27baae`, etc.) to the closest canonical
/// BotSeat v2 robot palette color name.
fn map_legacy_bot_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if is_valid_robot_color(trimmed) {
        return Some(trimmed.to_owned());
    }
    let hex = trimmed.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = i32::from_str_radix(&hex[0..2], 16).ok()?;
    let g = i32::from_str_radix(&hex[2..4], 16).ok()?;
    let b = i32::from_str_radix(&hex[4..6], 16).ok()?;

    const PALETTE_RGB: &[(&str, (i32, i32, i32))] = &[
        ("indigo", (99, 102, 241)),
        ("amber", (255, 122, 26)),
        ("orchid", (168, 85, 247)),
        ("teal", (39, 186, 174)),
        ("slate", (135, 135, 135)),
        ("graphite", (75, 85, 99)),
        ("pearl", (226, 232, 240)),
        ("coral", (242, 61, 82)),
        ("mint", (16, 185, 114)),
        ("sky", (75, 142, 251)),
        ("lilac", (192, 132, 252)),
        ("citrus", (132, 204, 22)),
        ("rose", (239, 71, 155)),
        ("copper", (164, 121, 82)),
        ("lagoon", (6, 182, 212)),
        ("gold", (255, 158, 18)),
    ];

    PALETTE_RGB
        .iter()
        .min_by_key(|(_, (pr, pg, pb))| {
            let dr = r - pr;
            let dg = g - pg;
            let db = b - pb;
            dr * dr + dg * dg + db * db
        })
        .map(|(name, _)| (*name).to_owned())
}

fn resolve_legacy_bot_avatar_file(
    agent_data_root: &Path,
    bot_id: &str,
    avatar_path: Option<&str>,
) -> Option<PathBuf> {
    if let Some(raw_path) = avatar_path.map(str::trim).filter(|s| !s.is_empty()) {
        let stripped = raw_path
            .strip_prefix("/home/box/agent-data/")
            .or_else(|| raw_path.strip_prefix("/app/agent-data/"))
            .or_else(|| raw_path.strip_prefix("/data/agent-data/"))
            .or_else(|| raw_path.strip_prefix("/agent-data/"))
            .unwrap_or_else(|| raw_path.trim_start_matches('/'));
        let rel = Path::new(stripped);
        let safe = !stripped.is_empty()
            && !rel.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::RootDir
                )
            });
        if safe {
            let candidate = agent_data_root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if !bot_id.is_empty()
        && !bot_id.contains('/')
        && !bot_id.contains('\\')
        && bot_id != "."
        && bot_id != ".."
    {
        for name in [
            "avatar.png",
            "avatar.jpg",
            "avatar.jpeg",
            "avatar.webp",
            "avatar.gif",
        ] {
            let candidate = agent_data_root.join("agents").join(bot_id).join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn sniff_avatar_mime(bytes: &[u8], path: &Path) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    }
}

/// Built-in plugins that execute via BotSeat's native Rust runtime/connector rather than
/// OutcomeGo's legacy `bun ${PLUGIN_ROOT}/connector/server.mjs` wrapper.
pub(crate) fn is_builtin_plugin_with_native_runtime(plugin_key: &str) -> bool {
    matches!(
        plugin_key,
        "email"
            | "amap"
            | "openstreetmap"
            | "wechat"
            | "whatsapp"
            | "signal"
            | "slack-stealth"
            | "feishu-bot"
            | "dingtalk-bot"
            | "dingtalk-workspace"
            | "bitwarden"
            | "1password"
            | "notion"
            | "github"
            | "dsh-web"
            | "codex-host"
            | "home-assistant"
            | "siyuan"
            | "t3-code"
            | "webdav-nas"
            | "google-drive"
            | "google-calendar"
            | "onedrive"
            | "baidu-netdisk"
            | "aliyun-drive"
            | "dropbox"
            | "box-drive"
            | "alist-drive"
            | "nextcloud-nas"
            | "s3-storage"
            | "synology-nas"
            | "fnos-nas"
            | "smb-nas"
            | "nfs-nas"
            | "bark-notify"
            | "gotify-notify"
            | "ntfy-notify"
            | "pushplus-notify"
            | "serverchan-notify"
            | "smtp-notify"
            | "telegram-notify"
            | "discord-notify"
            | "wecom-notify"
            | "feishu-notify"
            | "dingtalk-notify"
    )
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn has_non_empty_field(cfg: &Map<String, Value>, secrets: &Map<String, Value>, key: &str) -> bool {
    non_empty_str(secrets.get(key)).is_some()
        || non_empty_str(cfg.get("values").and_then(|v| v.get(key))).is_some()
}

/// Normalize an OutcomeGo `PluginConnection` row's `config`, `credentials` (`secrets_enc`),
/// and `status` into BotSeat's canonical runtime layout. Returns `true` when any field changed.
pub(crate) fn normalize_legacy_plugin_connection(
    plugin_key: &str,
    conn_id: &str,
    status: &mut String,
    last_error: &mut Option<String>,
    config: &mut Value,
    secrets: &mut Value,
    agent_data_root: Option<&Path>,
) -> bool {
    let orig_cfg = config.clone();
    let orig_sec = secrets.clone();
    let orig_status = status.clone();

    if !config.is_object() {
        *config = json!({});
    }
    if !secrets.is_object() {
        *secrets = json!({});
    }
    let cfg = config.as_object_mut().expect("config object");
    let sec = secrets.as_object_mut().expect("secrets object");

    // 1. Strip legacy OutcomeGo `bun`/`node` `${PLUGIN_ROOT}/connector/server.mjs` launch fields
    //    on built-in plugins so BotSeat routes them through its native Rust connectors.
    if is_builtin_plugin_with_native_runtime(plugin_key) {
        let cmd_raw = cfg
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let cmd_stem = cmd_raw
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .trim_end_matches(".exe")
            .to_ascii_lowercase();
        let has_legacy_mjs_arg = cfg
            .get("args")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter().filter_map(Value::as_str).any(|a| {
                    let norm = a.replace('\\', "/");
                    norm.contains("/connector/server.mjs")
                        || norm.contains("${PLUGIN_ROOT}/connector/")
                })
            });
        if has_legacy_mjs_arg
            || (matches!(cmd_stem.as_str(), "bun" | "node") && cfg.get("args").is_none())
        {
            cfg.remove("command");
            cfg.remove("args");
            cfg.remove("cwd");
            cfg.remove("env");
            if plugin_key == "wechat" {
                cfg.remove("persistentState");
            }
        }
    }

    // 2. Unwrap OutcomeGo `credentials.values` into BotSeat's flat top-level `secrets_enc`.
    if sec.get("values").is_some_and(Value::is_object)
        && let Some(Value::Object(vals)) = sec.remove("values")
    {
        for (k, v) in vals {
            if v.is_null() {
                continue;
            }
            if v.as_str().is_some_and(|s| s.trim().is_empty()) {
                continue;
            }
            let should_replace = match sec.get(&k) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) if s.trim().is_empty() => true,
                _ => false,
            };
            if should_replace {
                sec.insert(k, v);
            }
        }
    }

    // 3. Map legacy bearer token aliases (`bearerToken`, `apiToken`) -> `token`.
    if non_empty_str(sec.get("token")).is_none() {
        let alias =
            non_empty_str(sec.get("bearerToken")).or_else(|| non_empty_str(sec.get("apiToken")));
        if let Some(tok) = alias {
            sec.insert("token".to_owned(), Value::String(tok));
        }
    }

    // 4. Flatten nested OutcomeGo `oauth.tokens` + `tokensExpireAt` and populate `config.oauthMeta`.
    if sec.get("oauth").is_some_and(Value::is_object)
        && let Some(Value::Object(mut oauth)) = sec.remove("oauth")
    {
        let tokens_obj = oauth.get("tokens").and_then(Value::as_object).cloned();
        let access_tok = tokens_obj
            .as_ref()
            .and_then(|t| {
                non_empty_str(t.get("access_token")).or_else(|| non_empty_str(t.get("accessToken")))
            })
            .or_else(|| non_empty_str(oauth.get("access_token")))
            .or_else(|| non_empty_str(oauth.get("accessToken")))
            .or_else(|| non_empty_str(sec.get("access_token")));
        let refresh_tok = tokens_obj
            .as_ref()
            .and_then(|t| {
                non_empty_str(t.get("refresh_token"))
                    .or_else(|| non_empty_str(t.get("refreshToken")))
            })
            .or_else(|| non_empty_str(oauth.get("refresh_token")))
            .or_else(|| non_empty_str(oauth.get("refreshToken")))
            .or_else(|| non_empty_str(sec.get("refresh_token")));

        if let Some(ref toks) = tokens_obj {
            for copy_key in ["token_type", "scope", "expires_in"] {
                if !oauth.contains_key(copy_key)
                    && let Some(v) = toks.get(copy_key)
                {
                    oauth.insert(copy_key.to_owned(), v.clone());
                }
            }
        }
        if !oauth.contains_key("expiresAt")
            && !oauth.contains_key("expires_at")
            && let Some(raw_val) = oauth.get("tokensExpireAt")
        {
            let exp_rfc3339 =
                if let Some(s) = raw_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    chrono::DateTime::parse_from_rfc3339(s)
                        .ok()
                        .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
                } else {
                    raw_val
                        .as_i64()
                        .or_else(|| raw_val.as_f64().map(|f| f as i64))
                        .and_then(|raw_exp| {
                            if raw_exp >= 1_000_000_000_000 {
                                chrono::DateTime::<Utc>::from_timestamp_millis(raw_exp)
                            } else {
                                chrono::DateTime::<Utc>::from_timestamp(raw_exp, 0)
                            }
                        })
                        .map(|dt| dt.to_rfc3339())
                };
            if let Some(rfc3339) = exp_rfc3339 {
                oauth.insert("expiresAt".to_owned(), Value::String(rfc3339));
            }
        }

        if let Some(ref at) = access_tok {
            oauth.insert("access_token".to_owned(), Value::String(at.clone()));
            oauth.insert("accessToken".to_owned(), Value::String(at.clone()));
            sec.insert("access_token".to_owned(), Value::String(at.clone()));
        }
        if let Some(ref rt) = refresh_tok {
            oauth.insert("refresh_token".to_owned(), Value::String(rt.clone()));
            oauth.insert("refreshToken".to_owned(), Value::String(rt.clone()));
            sec.insert("refresh_token".to_owned(), Value::String(rt.clone()));
        }
        if non_empty_str(sec.get("OAUTH_CLIENT_SECRET")).is_none()
            && let Some(csec) = oauth.get("clientInformation").and_then(|ci| {
                non_empty_str(ci.get("client_secret"))
                    .or_else(|| non_empty_str(ci.get("clientSecret")))
            })
        {
            sec.insert("OAUTH_CLIENT_SECRET".to_owned(), Value::String(csec));
        }

        let client_id = oauth
            .get("clientInformation")
            .and_then(|ci| {
                non_empty_str(ci.get("client_id")).or_else(|| non_empty_str(ci.get("clientId")))
            })
            .or_else(|| non_empty_str(oauth.get("clientId")))
            .or_else(|| non_empty_str(oauth.get("client_id")));
        let token_endpoint = non_empty_str(oauth.get("tokenEndpoint"))
            .or_else(|| non_empty_str(oauth.get("token_endpoint")))
            .or_else(|| {
                oauth
                    .get("authorizationServerMetadata")
                    .and_then(|m| non_empty_str(m.get("token_endpoint")))
            });
        let issuer = non_empty_str(oauth.get("issuer"));
        let redirect_url = non_empty_str(oauth.get("redirectUrl"))
            .or_else(|| non_empty_str(oauth.get("redirect_url")));

        if client_id.is_some()
            || token_endpoint.is_some()
            || issuer.is_some()
            || redirect_url.is_some()
        {
            let meta_val = cfg
                .entry("oauthMeta".to_owned())
                .or_insert_with(|| json!({}));
            if !meta_val.is_object() {
                *meta_val = json!({});
            }
            if let Some(meta) = meta_val.as_object_mut() {
                if let Some(cid) = client_id {
                    meta.entry("clientId".to_owned())
                        .or_insert_with(|| Value::String(cid));
                }
                if let Some(te) = token_endpoint {
                    meta.entry("tokenEndpoint".to_owned())
                        .or_insert_with(|| Value::String(te));
                }
                if let Some(iss) = issuer {
                    meta.entry("issuer".to_owned())
                        .or_insert_with(|| Value::String(iss));
                }
                if let Some(ru) = redirect_url {
                    meta.entry("redirectUrl".to_owned())
                        .or_insert_with(|| Value::String(ru));
                }
            }
        }

        sec.insert("oauth".to_owned(), Value::Object(oauth));
    }

    // 5. Migrate WeChat iLink disk account state (`plugin-runtimes/accounts/<sha256(id)[..32]>/account.json`)
    //    into BotSeat's `WECHAT_BOT_TOKEN` + `WECHAT_ILINK_BASE_URL`; downgrade to `needs_auth` if absent.
    if plugin_key == "wechat" {
        if non_empty_str(sec.get("WECHAT_BOT_TOKEN")).is_none()
            && let Some(root) = agent_data_root
            && !conn_id.is_empty()
        {
            let hash = sha256_hex(conn_id.as_bytes());
            let acct_path = root
                .join("plugin-runtimes")
                .join("accounts")
                .join(&hash[..32])
                .join("account.json");
            if let Ok(raw) = std::fs::read_to_string(&acct_path)
                && let Ok(Value::Object(acct)) = serde_json::from_str::<Value>(&raw)
                && let Some(bot_token) = non_empty_str(acct.get("botToken"))
            {
                sec.insert("WECHAT_BOT_TOKEN".to_owned(), Value::String(bot_token));
                let vals = cfg.entry("values".to_owned()).or_insert_with(|| json!({}));
                if !vals.is_object() {
                    *vals = json!({});
                }
                if let Some(vals_obj) = vals.as_object_mut() {
                    let base_url = non_empty_str(acct.get("baseUrl"))
                        .or_else(|| non_empty_str(vals_obj.get("WECHAT_ILINK_BASE_URL")))
                        .unwrap_or_else(|| "https://ilinkai.weixin.qq.com".to_owned());
                    vals_obj.insert("WECHAT_ILINK_BASE_URL".to_owned(), Value::String(base_url));
                    if let Some(bot_id) = non_empty_str(acct.get("ilinkBotId")) {
                        vals_obj.insert("WECHAT_ILINK_BOT_ID".to_owned(), Value::String(bot_id));
                    }
                    if let Some(user_id) = non_empty_str(acct.get("ilinkUserId")) {
                        vals_obj.insert("WECHAT_ILINK_USER_ID".to_owned(), Value::String(user_id));
                    }
                }
            }
        }
        if status == "ready" && non_empty_str(sec.get("WECHAT_BOT_TOKEN")).is_none() {
            *status = "needs_auth".to_owned();
            *last_error = Some(
                "WeChat session state was not migrated; scan the QR code to reconnect.".to_owned(),
            );
        }
    }

    // 6. Guard against falsely claiming `ready` when required credentials are missing after normalization.
    if status == "ready" {
        let has_oauth_tokens = non_empty_str(sec.get("access_token")).is_some()
            || non_empty_str(sec.get("refresh_token")).is_some()
            || sec
                .get("oauth")
                .and_then(Value::as_object)
                .is_some_and(|o| {
                    non_empty_str(o.get("access_token")).is_some()
                        || non_empty_str(o.get("accessToken")).is_some()
                        || non_empty_str(o.get("refresh_token")).is_some()
                        || non_empty_str(o.get("refreshToken")).is_some()
                });
        let has_bearer_or_headers = non_empty_str(sec.get("token")).is_some()
            || non_empty_str(sec.get("API_TOKEN")).is_some()
            || non_empty_str(sec.get("GITHUB_TOKEN")).is_some()
            || non_empty_str(sec.get("access_token")).is_some()
            || sec
                .get("headers")
                .and_then(Value::as_object)
                .is_some_and(|h| !h.is_empty());
        match plugin_key {
            "email" if !has_non_empty_field(cfg, sec, "EMAIL_PASSWORD") => {
                *status = "needs_auth".to_owned();
                *last_error = Some(
                    "Mailbox password is missing; re-enter credentials to reconnect.".to_owned(),
                );
            }
            "bitwarden"
                if !has_non_empty_field(cfg, sec, "BW_CLIENT_ID")
                    || !has_non_empty_field(cfg, sec, "BW_CLIENT_SECRET")
                    || !has_non_empty_field(cfg, sec, "BW_MASTER_PASSWORD") =>
            {
                *status = "needs_auth".to_owned();
                *last_error = Some(
                    "Bitwarden vault credentials are incomplete; re-enter credentials to reconnect."
                        .to_owned(),
                );
            }
            "amap" if !has_non_empty_field(cfg, sec, "AMAP_API_KEY") => {
                *status = "needs_auth".to_owned();
                *last_error =
                    Some("Amap API key is missing; re-enter credentials to reconnect.".to_owned());
            }
            "github" | "dsh-web" if !has_bearer_or_headers => {
                *status = "needs_auth".to_owned();
                *last_error = Some(
                    "Authentication token is missing; reconnect this plugin to continue."
                        .to_owned(),
                );
            }
            "notion" | "google-drive" | "google-calendar" | "onedrive" | "dropbox"
            | "box-drive" | "baidu-netdisk" | "aliyun-drive"
                if !has_oauth_tokens && !has_bearer_or_headers =>
            {
                *status = "needs_auth".to_owned();
                *last_error = Some(
                    "OAuth authorization is missing; reconnect this plugin to continue.".to_owned(),
                );
            }
            _ => {}
        }
    }

    *config != orig_cfg || *secrets != orig_sec || *status != orig_status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_v1_covers_all_119_models_and_real_pg_table_names() {
        assert_eq!(ALL_119_LEGACY_MODELS.len(), 119);
        assert_eq!(ALL_119_LEGACY_MODEL_TABLES.len(), 119);

        let all_119: BTreeSet<&str> = ALL_119_LEGACY_MODELS.iter().copied().collect();
        assert_eq!(all_119.len(), 119);

        // Every real legacy table name must be a lowercase `botseat_*` PG identifier.
        let pg_tables: BTreeSet<&str> = ALL_119_LEGACY_MODEL_TABLES
            .iter()
            .map(|(_, tbl)| *tbl)
            .collect();
        assert_eq!(pg_tables.len(), 119);
        assert!(pg_tables.iter().all(|t| t.starts_with("botseat_")));

        let handled = all_handled_legacy_models();
        let missing: Vec<&str> = all_119.difference(&handled).copied().collect();
        assert!(
            missing.is_empty(),
            "Unmapped legacy Prisma models detected: {missing:?}"
        );

        let skipped: BTreeSet<&str> = LEGACY_EXPLICITLY_SKIPPED_MODELS.iter().copied().collect();
        assert_eq!(skipped, BTreeSet::from(["Session", "Verification"]));
    }

    #[test]
    fn legacy_table_map_resolves_both_outcomego_and_botseat_prefixes() {
        let outcomego_only = LegacyTableMap::from_pg_tables(
            ALL_119_LEGACY_MODEL_TABLES
                .iter()
                .map(|(_, tbl)| format!("outcomego_{}", tbl.strip_prefix("botseat_").unwrap())),
        );
        for &(_, canonical) in ALL_119_LEGACY_MODEL_TABLES {
            assert!(outcomego_only.contains(canonical), "missing {canonical}");
            let expected = format!("outcomego_{}", canonical.strip_prefix("botseat_").unwrap());
            assert_eq!(outcomego_only.resolve(canonical), Some(expected.as_str()));
        }

        let mixed = LegacyTableMap::from_pg_tables([
            "outcomego_user".to_owned(),
            "botseat_user".to_owned(),
            "outcomego_bot".to_owned(),
        ]);
        assert_eq!(mixed.resolve("botseat_user"), Some("botseat_user"));
        assert_eq!(mixed.resolve("botseat_bot"), Some("outcomego_bot"));
        assert_eq!(mixed.resolve("botseat_missing"), None);
    }

    #[test]
    fn normalizes_colliding_per_channel_sequences_and_remaps_read_cursors() {
        let mut bucketed = BTreeMap::new();
        bucketed.insert(
            "channel_messages".to_owned(),
            vec![
                json!({"id": "m1", "channel_id": "ch-a", "sequence": 1, "created_at": "2026-01-01T00:00:01Z"}),
                json!({"id": "m2", "channel_id": "ch-b", "sequence": 1, "created_at": "2026-01-01T00:00:02Z"}),
                json!({"id": "m3", "channel_id": "ch-a", "sequence": 2, "created_at": "2026-01-01T00:00:03Z"}),
            ],
        );
        bucketed.insert(
            "channel_notifications".to_owned(),
            vec![json!({"id": "n1", "channel_id": "ch-b", "sequence": 5, "message_sequence": 1})],
        );
        bucketed.insert(
            "channel_read_states".to_owned(),
            vec![
                json!({"channel_id": "ch-a", "last_read_sequence": 2}),
                json!({"channel_id": "ch-b", "last_read_sequence": 1}),
            ],
        );

        normalize_legacy_global_sequences(&mut bucketed);

        let seqs: Vec<i64> = bucketed["channel_messages"]
            .iter()
            .map(|r| r["sequence"].as_i64().unwrap())
            .collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        assert_eq!(
            bucketed["channel_notifications"][0]["message_sequence"],
            json!(2)
        );
        assert_eq!(
            bucketed["channel_read_states"][0]["last_read_sequence"],
            json!(3)
        );
        assert_eq!(
            bucketed["channel_read_states"][1]["last_read_sequence"],
            json!(2)
        );
    }

    #[test]
    fn exports_sidebar_layout_from_outcomego_settings_json() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("settings.json"),
            r#"{
              "pinnedAgentIds": ["bot-1", "bot-2", "bot-1"],
              "sidebarSections": [
                {"id": "sec-1", "name": "系统集成", "agentIds": ["bot-3", "bot-4"], "isCollapsed": false},
                {"id": "sec-2", "name": "人生如戏", "agentIds": ["bot-5"], "isCollapsed": true},
                {"id": "__agents__", "name": "Unassigned", "agentIds": [], "isCollapsed": false}
              ],
              "sidebarMeta": {"revision": 29, "updatedAt": "2026-12-21T03:17:00.448Z"}
            }"#,
        )
        .unwrap();

        let val = export_sidebar_layout_setting(tmp.path(), "owner-1").unwrap();
        let entry = &val["owner-1"];
        assert_eq!(entry["version"], 2);
        assert_eq!(entry["pinnedIds"], json!(["bot-1", "bot-2"]));
        assert_eq!(entry["sections"].as_array().unwrap().len(), 2);
        assert_eq!(entry["sections"][0]["name"], "系统集成");
        assert_eq!(entry["sections"][0]["collapsed"], false);
        assert_eq!(entry["sections"][1]["collapsed"], true);
        assert_eq!(entry["sectionByChannel"]["bot-3"], "sec-1");
        assert_eq!(entry["sectionByChannel"]["bot-5"], "sec-2");
        assert_eq!(entry["revision"], 29);
        assert_eq!(entry["updatedAt"], "2026-12-21T03:17:00.448Z");
    }

    #[test]
    fn normalizes_legacy_icons_colors_and_internal_prompts() {
        assert!(is_legacy_outcomego_icon_slug("classic"));
        assert!(is_legacy_outcomego_icon_slug("tv-head"));
        assert!(is_legacy_outcomego_icon_slug("hex-visor"));
        assert!(!is_legacy_outcomego_icon_slug("robot-v1-orbit-0123"));
        assert!(!is_legacy_outcomego_icon_slug("🤖"));
        assert!(!is_legacy_outcomego_icon_slug("https://example.com/a.png"));

        assert_eq!(map_legacy_bot_color("#ff7a1a").as_deref(), Some("amber"));
        assert_eq!(map_legacy_bot_color("#27baae").as_deref(), Some("teal"));
        assert_eq!(map_legacy_bot_color("#f23d52").as_deref(), Some("coral"));
        assert_eq!(map_legacy_bot_color("mint").as_deref(), Some("mint"));

        assert!(is_internal_legacy_prompt_content(
            "<timestamp>Tue</timestamp>\n<user_query>\n[SANDHIDDENPROMPT][A background task just completed]"
        ));
        assert!(!is_internal_legacy_prompt_content("帮我查一下今天的邮件"));
        assert_eq!(
            unwrap_legacy_user_query(
                "<timestamp>Tuesday, Dec 29</timestamp>\n<user_query>\n帮我查一下邮件\n</user_query>"
            ),
            "帮我查一下邮件"
        );
    }

    #[test]
    fn propagates_hidden_sidebar_flags_to_subagents_and_dm_channels() {
        let mut bucketed = BTreeMap::new();
        bucketed.insert(
            "bots".to_owned(),
            vec![
                json!({"id": "visible-bot", "preferences": {"hidden_from_sidebar": false}}),
                json!({"id": "sub-bot", "preferences": {}}),
            ],
        );
        bucketed.insert(
            "subagents".to_owned(),
            vec![json!({"id": "sub-1", "child_bot_id": "sub-bot"})],
        );
        bucketed.insert(
            "channels".to_owned(),
            vec![
                json!({"id": "dm-vis", "kind": "bot_dm", "hidden_from_sidebar": false}),
                json!({"id": "dm-sub", "kind": "bot_dm", "hidden_from_sidebar": false}),
            ],
        );
        bucketed.insert(
            "channel_members".to_owned(),
            vec![
                json!({"channel_id": "dm-vis", "bot_id": "visible-bot"}),
                json!({"channel_id": "dm-sub", "bot_id": "sub-bot"}),
            ],
        );

        propagate_hidden_sidebar_flags(&mut bucketed);

        assert_eq!(
            bucketed["bots"][1]["preferences"]["hidden_from_sidebar"],
            json!(true)
        );
        assert_eq!(bucketed["channels"][0]["hidden_from_sidebar"], json!(false));
        assert_eq!(bucketed["channels"][1]["hidden_from_sidebar"], json!(true));
    }

    #[test]
    fn normalizes_legacy_plugin_connections_credentials_config_and_wechat_state() {
        // 1. Email: unwrap credentials.values + strip legacy bun command
        let mut email_cfg = json!({
            "command": "bun",
            "args": ["${PLUGIN_ROOT}/connector/server.mjs"],
            "cwd": "",
            "env": {"EMAIL_PASSWORD": "${EMAIL_PASSWORD}"},
            "values": {"EMAIL_ADDRESS": "a@example.com", "IMAP_SERVER": "auto"}
        });
        let mut email_creds = json!({"values": {"EMAIL_PASSWORD": "app-pw-123"}});
        let mut email_status = "ready".to_owned();
        let mut email_err = None;
        normalize_legacy_plugin_connection(
            "email",
            "0039d4ad-3e53-45c7-aa86-245ab67bd02f",
            &mut email_status,
            &mut email_err,
            &mut email_cfg,
            &mut email_creds,
            None,
        );
        assert_eq!(email_status, "ready");
        assert!(email_cfg.get("command").is_none());
        assert!(email_cfg.get("args").is_none());
        assert_eq!(email_cfg["values"]["EMAIL_ADDRESS"], "a@example.com");
        assert_eq!(email_creds["EMAIL_PASSWORD"], "app-pw-123");
        assert!(email_creds.get("values").is_none());

        // 2. Bitwarden: unwrap credentials.values -> top-level keys
        let mut bw_cfg = json!({"values": {"BW_EMAIL": "u@example.com", "BW_SERVER_URL": "https://vw.example.com"}});
        let mut bw_creds = json!({"values": {"BW_CLIENT_ID": "cid", "BW_CLIENT_SECRET": "csec", "BW_MASTER_PASSWORD": "mpw"}});
        let mut bw_status = "ready".to_owned();
        let mut bw_err = None;
        normalize_legacy_plugin_connection(
            "bitwarden",
            "60631928-6914-4ad2-84c3-40c615b6d5ed",
            &mut bw_status,
            &mut bw_err,
            &mut bw_cfg,
            &mut bw_creds,
            None,
        );
        assert_eq!(bw_status, "ready");
        assert_eq!(bw_creds["BW_CLIENT_ID"], "cid");
        assert_eq!(bw_creds["BW_CLIENT_SECRET"], "csec");
        assert_eq!(bw_creds["BW_MASTER_PASSWORD"], "mpw");

        // 3. GitHub: map bearerToken & values.token -> top-level token
        let mut gh_cfg = json!({"values": {}});
        let mut gh_creds = json!({"bearerToken": "ghp_secret", "values": {"token": "ghp_secret"}});
        let mut gh_status = "ready".to_owned();
        let mut gh_err = None;
        normalize_legacy_plugin_connection(
            "github",
            "ebfd3cd8-5fac-47ef-83ce-30c606b58b26",
            &mut gh_status,
            &mut gh_err,
            &mut gh_cfg,
            &mut gh_creds,
            None,
        );
        assert_eq!(gh_status, "ready");
        assert_eq!(gh_creds["token"], "ghp_secret");

        // 4. Notion: flatten oauth.tokens + tokensExpireAt + populate oauthMeta
        let mut notion_cfg = json!({"values": {}, "tokenEndpointAuthMethod": "none"});
        let mut notion_creds = json!({
            "oauth": {
                "clientInformation": {"client_id": "cid-notion"},
                "issuer": "https://mcp.notion.com",
                "redirectUrl": "http://localhost/cb",
                "tokens": {
                    "access_token": "ntn_access",
                    "refresh_token": "ntn_refresh",
                    "expires_in": 3600,
                    "token_type": "bearer"
                },
                "tokensExpireAt": 1798600000000_i64
            },
            "values": {}
        });
        let mut notion_status = "ready".to_owned();
        let mut notion_err = None;
        normalize_legacy_plugin_connection(
            "notion",
            "8347c9ac-ba1a-4a44-a0cd-e34835ee6b67",
            &mut notion_status,
            &mut notion_err,
            &mut notion_cfg,
            &mut notion_creds,
            None,
        );
        assert_eq!(notion_status, "ready");
        assert_eq!(notion_creds["access_token"], "ntn_access");
        assert_eq!(notion_creds["refresh_token"], "ntn_refresh");
        assert_eq!(notion_creds["oauth"]["access_token"], "ntn_access");
        assert_eq!(notion_creds["oauth"]["accessToken"], "ntn_access");
        assert_eq!(notion_creds["oauth"]["refresh_token"], "ntn_refresh");
        assert!(
            notion_creds["oauth"]["expiresAt"]
                .as_str()
                .unwrap()
                .contains('T')
        );
        assert_eq!(notion_cfg["oauthMeta"]["clientId"], "cid-notion");
        assert_eq!(notion_cfg["oauthMeta"]["issuer"], "https://mcp.notion.com");

        // 5. WeChat with account.json on disk migrates seamlessly
        let tmp = tempfile::tempdir().unwrap();
        let wx_id = "4f8c67b9-acb3-42d2-8384-8ec10c5900b7";
        let acct_hash = &sha256_hex(wx_id.as_bytes())[..32];
        let acct_dir = tmp.path().join("plugin-runtimes/accounts").join(acct_hash);
        std::fs::create_dir_all(&acct_dir).unwrap();
        std::fs::write(
            acct_dir.join("account.json"),
            r#"{"version":1,"botToken":"wx-tok-99","baseUrl":"https://ilinkai.weixin.qq.com","ilinkBotId":"bot-1","ilinkUserId":"user-1"}"#,
        )
        .unwrap();
        let mut wx_cfg = json!({"command": "bun", "args": ["${PLUGIN_ROOT}/connector/server.mjs"], "values": {}});
        let mut wx_creds = json!({"values": {}});
        let mut wx_status = "ready".to_owned();
        let mut wx_err = None;
        normalize_legacy_plugin_connection(
            "wechat",
            wx_id,
            &mut wx_status,
            &mut wx_err,
            &mut wx_cfg,
            &mut wx_creds,
            Some(tmp.path()),
        );
        assert_eq!(wx_status, "ready");
        assert!(wx_cfg.get("command").is_none());
        assert_eq!(
            wx_cfg["values"]["WECHAT_ILINK_BASE_URL"],
            "https://ilinkai.weixin.qq.com"
        );
        assert_eq!(wx_creds["WECHAT_BOT_TOKEN"], "wx-tok-99");

        // 6. WeChat without account.json downgrades ready -> needs_auth
        let mut wx2_cfg = json!({"command": "bun", "args": ["${PLUGIN_ROOT}/connector/server.mjs"], "values": {}});
        let mut wx2_creds = json!({"values": {}});
        let mut wx2_status = "ready".to_owned();
        let mut wx2_err = None;
        normalize_legacy_plugin_connection(
            "wechat",
            "00000000-0000-0000-0000-000000000000",
            &mut wx2_status,
            &mut wx2_err,
            &mut wx2_cfg,
            &mut wx2_creds,
            Some(tmp.path()),
        );
        assert_eq!(wx2_status, "needs_auth");
        assert!(wx2_err.is_some());
    }
}
