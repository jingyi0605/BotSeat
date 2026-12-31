//! Canonical registry of all 118+ public and internal event topics (Spec 004 §9).
//!
//! Public SSE/Long-Poll streams strictly filter out internal `outcome.*` fact topics
//! (`topic NOT LIKE 'outcome.%'`). External Outcome projections use `goal.*`, while
//! coordinated group goals use the dedicated `group_goal.*` namespace.

/// Synthetic gap-recovery topic emitted when a client's cursor is expired or ahead.
pub const SNAPSHOT_REQUIRED_TOPIC: &str = "snapshot.required";

// 1. Bot lifecycle & state (17)
pub const BOT_CREATED: &str = "bot.created";
pub const BOT_UPDATED: &str = "bot.updated";
pub const BOT_ARCHIVED: &str = "bot.archived";
pub const BOT_READY: &str = "bot.ready";
pub const BOT_PROVISIONING_RETRY: &str = "bot.provisioning_retry";
pub const BOT_PROVISIONING_RETRIED: &str = "bot.provisioning_retried";
pub const BOT_PROVISIONING_FAILED: &str = "bot.provisioning_failed";
pub const BOT_STATE_UPDATED: &str = "bot.state.updated";
pub const BOT_STATE_FILESYSTEM_CHANGED: &str = "bot.state.filesystem_changed";
pub const BOT_BOOTSTRAP_QUEUED: &str = "bot.bootstrap.queued";
pub const BOT_BOOTSTRAP_STARTED: &str = "bot.bootstrap.started";
pub const BOT_BOOTSTRAP_COMPLETED: &str = "bot.bootstrap.completed";
pub const BOT_BOOTSTRAP_FAILED: &str = "bot.bootstrap.failed";
pub const BOT_BOOTSTRAP_RETRY_QUEUED: &str = "bot.bootstrap.retry_queued";
pub const BOT_BOOTSTRAP_CANCEL_REQUESTED: &str = "bot.bootstrap.cancel_requested";
pub const BOT_BOOTSTRAP_SKIPPED: &str = "bot.bootstrap.skipped";
pub const AGENT_PROFILE_UPDATED_BY_AGENT: &str = "agent.profile_updated_by_agent";

// 2. Channels, messages & group collaboration (26)
pub const CHANNEL_CREATED: &str = "channel.created";
pub const CHANNEL_CREATED_BY_AGENT: &str = "channel.created_by_agent";
pub const CHANNEL_DELETED: &str = "channel.deleted";
pub const CHANNEL_CLEARED: &str = "channel.cleared";
pub const CHANNEL_RENAMED: &str = "channel.renamed";
pub const CHANNEL_PROFILE_UPDATED: &str = "channel.profile.updated";
pub const CHANNEL_AVATAR_UPDATED: &str = "channel.avatar.updated";
pub const CHANNEL_MEMBERS_UPDATED: &str = "channel.members.updated";
pub const CHANNEL_MEMBERS_UPDATED_BY_AGENT: &str = "channel.members_updated_by_agent";
pub const CHANNEL_MESSAGE_ACCEPTED: &str = "channel.message.accepted";
pub const CHANNEL_MESSAGE_CREATED: &str = "channel.message.created";
pub const CHANNEL_MESSAGE_UPDATED: &str = "channel.message.updated";
pub const CHANNEL_MESSAGE_REACTION: &str = "channel.message.reaction";
pub const CHANNEL_MESSAGE_USER_REACTION: &str = "channel.message.user_reaction";
pub const CHANNEL_READ: &str = "channel.read";
pub const CHANNEL_NOTIFICATION_MUTE_UPDATED: &str = "channel.notification_mute.updated";
pub const CHANNEL_SIDEBAR_VISIBILITY_UPDATED: &str = "channel.sidebar_visibility.updated";
pub const CHANNEL_ROUND_CREATED: &str = "channel.round.created";
pub const CHANNEL_ROUND_COMPLETED: &str = "channel.round.completed";
pub const CHANNEL_ROUND_STOPPED: &str = "channel.round.stopped";
pub const CHANNEL_ROUND_SUPERSEDED: &str = "channel.round.superseded";
pub const CHANNEL_DELIVERY_COMPLETED: &str = "channel.delivery.completed";
pub const CHANNEL_DELIVERY_REDELIVERY_QUEUED: &str = "channel.delivery.redelivery_queued";
pub const CHANNEL_COORDINATION_UPDATED: &str = "channel.coordination.updated";
pub const CHANNEL_GROUP_TASKS_CHANGED: &str = "channel.group_tasks.changed";
pub const MESSAGE_ACCEPTED: &str = "message.accepted";

// 3. Coordinated group goals (2, isolated from Outcome `goal.*`)
pub const GROUP_GOAL_UPDATED: &str = "group_goal.updated";
pub const GROUP_GOAL_PROGRESS_UPDATED: &str = "group_goal.progress.updated";

// 4. Outcome public goal projections (5)
pub const GOAL_UPDATED: &str = "goal.updated";
pub const GOAL_STATUS_CHANGED: &str = "goal.status.changed";
pub const GOAL_PROGRESS_UPDATED: &str = "goal.progress.updated";
pub const GOAL_THREAD_UPDATED: &str = "goal.thread.updated";
pub const GOAL_SCHEDULE_CHANGED: &str = "goal.schedule.changed";

// 5. Runs, queue, request progress & system (16)
pub const RUN_CANCELLED: &str = "run.cancelled";
pub const RUN_CANCEL_REQUESTED: &str = "run.cancel_requested";
pub const RUN_INTERRUPTED: &str = "run.interrupted";
pub const RUN_PRIORITY_INTERRUPTED: &str = "run.priority_interrupted";
pub const RUN_RETRY_QUEUED: &str = "run.retry_queued";
pub const RUN_INFERENCE_FALLBACK: &str = "run.inference_fallback";
pub const RUN_VERIFICATION_DECIDED: &str = "run.verification_decided";
pub const RUN_ITEM_COMPLETED: &str = "run_item.completed";
pub const INBOX_CLAIMED: &str = "inbox.claimed";
pub const INBOX_COMPLETED: &str = "inbox.completed";
pub const REQUEST_PROGRESS: &str = "request.progress";
pub const REQUEST_STOPPED: &str = "request.stopped";
pub const RUNTIME_RECOVERED: &str = "runtime.recovered";
pub const ADMIN_BROADCAST_QUEUED: &str = "admin.broadcast.queued";
pub const SETTINGS_PREFERENCES_UPDATED: &str = "settings.preferences.updated";
pub const SETTINGS_TIME_ZONE_UPDATED: &str = "settings.time_zone.updated";
pub const SETTINGS_TASKS_UPDATED: &str = "settings.tasks.updated";

// 6. Memory, todos & notifications (6)
pub const MEMORY_CHANGED: &str = "memory.changed";
pub const MEMORY_CURATION_CHANGED: &str = "memory.curation.changed";
pub const TODO_UPDATED: &str = "todo.updated";
pub const NOTIFICATION_CREATED: &str = "notification.created";
pub const NOTIFICATION_PRESENCE_CHANGED: &str = "notification.presence.changed";
/// Spec 014.1: targeted notification for one `local_stream` device; visible only to `entity_id` user.
pub const NOTIFICATION_DELIVER: &str = "notification.deliver";
pub const DRAFT_NOTIFICATION_PUBLISHED: &str = "draft.notification.published";

// 7. Subagents, Parallel Tasks & Side Chats (14)
pub const SUBAGENT_CREATED: &str = "subagent.created";
pub const SUBAGENT_MESSAGE_ACCEPTED: &str = "subagent.message_accepted";
pub const SUBAGENT_PROGRESS: &str = "subagent.progress";
pub const SUBAGENT_WAITING: &str = "subagent.waiting";
pub const SUBAGENT_CONTINUED: &str = "subagent.continued";
pub const SUBAGENT_RESUMED: &str = "subagent.resumed";
pub const SUBAGENT_RECOVERY_SCHEDULED: &str = "subagent.recovery_scheduled";
pub const SUBAGENT_COMPLETED: &str = "subagent.completed";
pub const SUBAGENT_FAILED: &str = "subagent.failed";
pub const SUBAGENT_STOPPED: &str = "subagent.stopped";
pub const BOT_TASK_UPDATED: &str = "bot_task.updated";
pub const SIDE_CHAT_CREATED: &str = "side_chat.created";
pub const SIDE_CHAT_UPDATED: &str = "side_chat.updated";
pub const SIDE_CHAT_DELETED: &str = "side_chat.deleted";

// 8. Routines (9)
pub const ROUTINE_CREATED: &str = "routine.created";
pub const ROUTINE_UPDATED: &str = "routine.updated";
pub const ROUTINE_DELETED: &str = "routine.deleted";
pub const ROUTINE_PAUSED: &str = "routine.paused";
pub const ROUTINE_RESUMED: &str = "routine.resumed";
pub const ROUTINE_EXECUTION_QUEUED: &str = "routine.execution.queued";
pub const ROUTINE_EXECUTION_COMPLETED: &str = "routine.execution.completed";
pub const ROUTINE_EXECUTION_FAILED: &str = "routine.execution.failed";
pub const ROUTINE_EXECUTION_CANCELLED: &str = "routine.execution.cancelled";

// 9. Plugins, connector work items & external messaging (8)
pub const PLUGIN_INSTALLED: &str = "plugin.installed";
pub const PLUGIN_UNINSTALLED: &str = "plugin.uninstalled";
pub const PLUGIN_CUSTOM_MCP_ADDED: &str = "plugin.custom_mcp.added";
pub const PLUGIN_CONNECTION_CREATED: &str = "plugin.connection.created";
pub const PLUGIN_CONNECTION_READY: &str = "plugin.connection.ready";
pub const PLUGIN_CONNECTION_DISCONNECTED: &str = "plugin.connection.disconnected";
pub const PLUGIN_WORK_CHANGED: &str = "plugin_work.changed";
pub const EXTERNAL_DELIVERY_UPDATED: &str = "external.delivery.updated";

// 10. Enterprise channels, projects, delegations, skills, templates & handover (33)
pub const ENTERPRISE_CHANNEL_SYNCED: &str = "enterprise.channel.synced";
pub const ENTERPRISE_CHANNEL_REVOKED: &str = "enterprise.channel.revoked";
pub const ENTERPRISE_PROJECT_MESSAGE_POSTED: &str = "enterprise.project.message_posted";
pub const ENTERPRISE_PROJECT_CARD_UPDATED: &str = "enterprise.project.card_updated";
pub const ENTERPRISE_PROJECT_SEAT_CHANGED: &str = "enterprise.project.seat_changed";
pub const ENTERPRISE_PROJECT_STATE_CHANGED: &str = "enterprise.project.state_changed";
pub const ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED: &str = "enterprise.project.knowledge_changed";
pub const ENTERPRISE_PROJECT_SCHEDULE_CHANGED: &str = "enterprise.project.schedule_changed";
pub const ENTERPRISE_DELEGATION_CREATED: &str = "enterprise.delegation.created";
pub const ENTERPRISE_DELEGATION_RECEIVED: &str = "enterprise.delegation.received";
pub const ENTERPRISE_DELEGATION_ACCEPTED: &str = "enterprise.delegation.accepted";
pub const ENTERPRISE_DELEGATION_DELIVERED: &str = "enterprise.delegation.delivered";
pub const ENTERPRISE_DELEGATION_DECIDED: &str = "enterprise.delegation.decided";
pub const ENTERPRISE_DELEGATION_FORWARDED: &str = "enterprise.delegation.forwarded";
pub const ENTERPRISE_DELEGATION_REWORK_REQUESTED: &str = "enterprise.delegation.rework_requested";
pub const ENTERPRISE_DELEGATION_REWORK_RECEIVED: &str = "enterprise.delegation.rework_received";
pub const ENTERPRISE_DELEGATION_LATE_RECEIPT: &str = "enterprise.delegation.late_receipt";
pub const ENTERPRISE_DELEGATION_REVOKED_ABORTED: &str = "enterprise.delegation.revoked_aborted";
pub const ENTERPRISE_HANDOVER_MANIFEST_UPDATED: &str = "enterprise.handover_manifest.updated";
pub const ENTERPRISE_HANDOVER_MANIFEST_RESUMED: &str = "enterprise.handover_manifest.resumed";
pub const ENTERPRISE_SKILL_INSTALLED: &str = "enterprise.skill.installed";
pub const ENTERPRISE_SKILL_UNINSTALLED: &str = "enterprise.skill.uninstalled";
pub const ENTERPRISE_SKILL_SUSPENDED_BY_POLICY: &str = "enterprise.skill.suspended_by_policy";
pub const ENTERPRISE_KNOWLEDGE_SUSPENDED_BY_POLICY: &str =
    "enterprise.knowledge.suspended_by_policy";
pub const ENTERPRISE_TEMPLATE_SUBMITTED: &str = "enterprise.template.submitted";
pub const ENTERPRISE_TEMPLATE_APPLIED_TO_BOT: &str = "enterprise.template.applied_to_bot";
pub const ENTERPRISE_TEMPLATE_BOT_IMPORTED: &str = "enterprise.template.bot_imported";
pub const ENTERPRISE_TEMPLATE_OUTCOME_INSTANTIATED: &str =
    "enterprise.template.outcome_instantiated";
pub const ENTERPRISE_TEMPLATE_POLICY_PAUSED: &str = "enterprise.template.policy_paused";
pub const ENTERPRISE_TEMPLATE_PREFLIGHT_BLOCKED: &str = "enterprise.template.preflight_blocked";
pub const ENTERPRISE_TEMPLATE_REAUTHORIZED: &str = "enterprise.template.reauthorized";
pub const ENTERPRISE_TEMPLATE_REVOKED: &str = "enterprise.template.revoked";
pub const ENTERPRISE_TEMPLATE_VERSION_NOTIFIED: &str = "enterprise.template.version_notified";

// Internal Outcome fact topics (24, filtered out of public SSE/Long-Poll streams)
pub const OUTCOME_CREATED: &str = "outcome.created";
pub const OUTCOME_STATUS_CHANGED: &str = "outcome.status_changed";
pub const OUTCOME_CONTRACT_REVISION_CREATED: &str = "outcome.contract.revision_created";
pub const OUTCOME_CONTRACT_REVISION_APPROVED: &str = "outcome.contract.revision_approved";
pub const OUTCOME_PLAN_SAVED: &str = "outcome.plan.saved";
pub const OUTCOME_REPLAN_REQUESTED: &str = "outcome.replan.requested";
pub const OUTCOME_WORK_ITEM_CREATED: &str = "outcome.work_item.created";
pub const OUTCOME_WORK_ITEM_UPDATED: &str = "outcome.work_item.updated";
pub const OUTCOME_PROGRESS_UPDATED: &str = "outcome.progress.updated";
pub const OUTCOME_OUTPUT_RECORDED: &str = "outcome.output.recorded";
pub const OUTCOME_TASK_REVIEW_DECIDED: &str = "outcome.task_review.decided";
pub const OUTCOME_REVIEW_REQUIRED: &str = "outcome.review.required";
pub const OUTCOME_PREREVIEW_SUBMITTED: &str = "outcome.prereview.submitted";
pub const OUTCOME_REVIEW_RECORDED: &str = "outcome.review.recorded";
pub const OUTCOME_DECISION_REQUIRED: &str = "outcome.decision.required";
pub const OUTCOME_DECISION_RESOLVED: &str = "outcome.decision.resolved";
pub const OUTCOME_DECISION_CLOSED: &str = "outcome.decision.closed";
pub const OUTCOME_HUMAN_ACTION_REQUIRED: &str = "outcome.human_action.required";
pub const OUTCOME_HUMAN_RECEIPT_SUBMITTED: &str = "outcome.human_receipt.submitted";
pub const OUTCOME_ACCEPTED: &str = "outcome.accepted";
pub const OUTCOME_RECOVERED: &str = "outcome.recovered";
pub const OUTCOME_SCHEDULE_CHANGED: &str = "outcome.schedule.changed";
pub const OUTCOME_CALENDAR_SYNC_WRITE: &str = "outcome.calendar_sync.write";
pub const OUTCOME_OWNER_REASSIGNED: &str = "outcome.owner.reassigned";

/// All 129 public stream topics (including `group_goal.*` and `snapshot.required`).
pub const ALL_PUBLIC_EVENT_TOPICS: &[&str] = &[
    // 1. Bot (17)
    BOT_CREATED,
    BOT_UPDATED,
    BOT_ARCHIVED,
    BOT_READY,
    BOT_PROVISIONING_RETRY,
    BOT_PROVISIONING_RETRIED,
    BOT_PROVISIONING_FAILED,
    BOT_STATE_UPDATED,
    BOT_STATE_FILESYSTEM_CHANGED,
    BOT_BOOTSTRAP_QUEUED,
    BOT_BOOTSTRAP_STARTED,
    BOT_BOOTSTRAP_COMPLETED,
    BOT_BOOTSTRAP_FAILED,
    BOT_BOOTSTRAP_RETRY_QUEUED,
    BOT_BOOTSTRAP_CANCEL_REQUESTED,
    BOT_BOOTSTRAP_SKIPPED,
    AGENT_PROFILE_UPDATED_BY_AGENT,
    // 2. Channels & Messages (26)
    CHANNEL_CREATED,
    CHANNEL_CREATED_BY_AGENT,
    CHANNEL_DELETED,
    CHANNEL_CLEARED,
    CHANNEL_RENAMED,
    CHANNEL_PROFILE_UPDATED,
    CHANNEL_AVATAR_UPDATED,
    CHANNEL_MEMBERS_UPDATED,
    CHANNEL_MEMBERS_UPDATED_BY_AGENT,
    CHANNEL_MESSAGE_ACCEPTED,
    CHANNEL_MESSAGE_CREATED,
    CHANNEL_MESSAGE_UPDATED,
    CHANNEL_MESSAGE_REACTION,
    CHANNEL_MESSAGE_USER_REACTION,
    CHANNEL_READ,
    CHANNEL_NOTIFICATION_MUTE_UPDATED,
    CHANNEL_SIDEBAR_VISIBILITY_UPDATED,
    CHANNEL_ROUND_CREATED,
    CHANNEL_ROUND_COMPLETED,
    CHANNEL_ROUND_STOPPED,
    CHANNEL_ROUND_SUPERSEDED,
    CHANNEL_DELIVERY_COMPLETED,
    CHANNEL_DELIVERY_REDELIVERY_QUEUED,
    CHANNEL_COORDINATION_UPDATED,
    CHANNEL_GROUP_TASKS_CHANGED,
    MESSAGE_ACCEPTED,
    // 3. Coordinated Group Goals (2)
    GROUP_GOAL_UPDATED,
    GROUP_GOAL_PROGRESS_UPDATED,
    // 4. Outcome Public Goal Projections (5)
    GOAL_UPDATED,
    GOAL_STATUS_CHANGED,
    GOAL_PROGRESS_UPDATED,
    GOAL_THREAD_UPDATED,
    GOAL_SCHEDULE_CHANGED,
    // 5. Runs & System (15)
    RUN_CANCELLED,
    RUN_CANCEL_REQUESTED,
    RUN_INTERRUPTED,
    RUN_PRIORITY_INTERRUPTED,
    RUN_RETRY_QUEUED,
    RUN_INFERENCE_FALLBACK,
    RUN_VERIFICATION_DECIDED,
    RUN_ITEM_COMPLETED,
    INBOX_CLAIMED,
    INBOX_COMPLETED,
    REQUEST_PROGRESS,
    REQUEST_STOPPED,
    RUNTIME_RECOVERED,
    ADMIN_BROADCAST_QUEUED,
    SETTINGS_TIME_ZONE_UPDATED,
    SETTINGS_PREFERENCES_UPDATED,
    SETTINGS_TASKS_UPDATED,
    SNAPSHOT_REQUIRED_TOPIC,
    // 6. Memory, Todos & Notifications (7)
    MEMORY_CHANGED,
    MEMORY_CURATION_CHANGED,
    TODO_UPDATED,
    NOTIFICATION_CREATED,
    NOTIFICATION_PRESENCE_CHANGED,
    NOTIFICATION_DELIVER,
    DRAFT_NOTIFICATION_PUBLISHED,
    // 7. Subagents, Parallel Tasks & Side Chats (14)
    SUBAGENT_CREATED,
    SUBAGENT_MESSAGE_ACCEPTED,
    SUBAGENT_PROGRESS,
    SUBAGENT_WAITING,
    SUBAGENT_CONTINUED,
    SUBAGENT_RESUMED,
    SUBAGENT_RECOVERY_SCHEDULED,
    SUBAGENT_COMPLETED,
    SUBAGENT_FAILED,
    SUBAGENT_STOPPED,
    BOT_TASK_UPDATED,
    SIDE_CHAT_CREATED,
    SIDE_CHAT_UPDATED,
    SIDE_CHAT_DELETED,
    // 8. Routines (9)
    ROUTINE_CREATED,
    ROUTINE_UPDATED,
    ROUTINE_DELETED,
    ROUTINE_PAUSED,
    ROUTINE_RESUMED,
    ROUTINE_EXECUTION_QUEUED,
    ROUTINE_EXECUTION_COMPLETED,
    ROUTINE_EXECUTION_FAILED,
    ROUTINE_EXECUTION_CANCELLED,
    // 9. Plugins & External Messaging (8)
    PLUGIN_INSTALLED,
    PLUGIN_UNINSTALLED,
    PLUGIN_CUSTOM_MCP_ADDED,
    PLUGIN_CONNECTION_CREATED,
    PLUGIN_CONNECTION_READY,
    PLUGIN_CONNECTION_DISCONNECTED,
    PLUGIN_WORK_CHANGED,
    EXTERNAL_DELIVERY_UPDATED,
    // 10. Enterprise (33)
    ENTERPRISE_CHANNEL_SYNCED,
    ENTERPRISE_CHANNEL_REVOKED,
    ENTERPRISE_PROJECT_MESSAGE_POSTED,
    ENTERPRISE_PROJECT_CARD_UPDATED,
    ENTERPRISE_PROJECT_SEAT_CHANGED,
    ENTERPRISE_PROJECT_STATE_CHANGED,
    ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED,
    ENTERPRISE_PROJECT_SCHEDULE_CHANGED,
    ENTERPRISE_DELEGATION_CREATED,
    ENTERPRISE_DELEGATION_RECEIVED,
    ENTERPRISE_DELEGATION_ACCEPTED,
    ENTERPRISE_DELEGATION_DELIVERED,
    ENTERPRISE_DELEGATION_DECIDED,
    ENTERPRISE_DELEGATION_FORWARDED,
    ENTERPRISE_DELEGATION_REWORK_REQUESTED,
    ENTERPRISE_DELEGATION_REWORK_RECEIVED,
    ENTERPRISE_DELEGATION_LATE_RECEIPT,
    ENTERPRISE_DELEGATION_REVOKED_ABORTED,
    ENTERPRISE_HANDOVER_MANIFEST_UPDATED,
    ENTERPRISE_HANDOVER_MANIFEST_RESUMED,
    ENTERPRISE_SKILL_INSTALLED,
    ENTERPRISE_SKILL_UNINSTALLED,
    ENTERPRISE_SKILL_SUSPENDED_BY_POLICY,
    ENTERPRISE_KNOWLEDGE_SUSPENDED_BY_POLICY,
    ENTERPRISE_TEMPLATE_SUBMITTED,
    ENTERPRISE_TEMPLATE_APPLIED_TO_BOT,
    ENTERPRISE_TEMPLATE_BOT_IMPORTED,
    ENTERPRISE_TEMPLATE_OUTCOME_INSTANTIATED,
    ENTERPRISE_TEMPLATE_POLICY_PAUSED,
    ENTERPRISE_TEMPLATE_PREFLIGHT_BLOCKED,
    ENTERPRISE_TEMPLATE_REAUTHORIZED,
    ENTERPRISE_TEMPLATE_REVOKED,
    ENTERPRISE_TEMPLATE_VERSION_NOTIFIED,
];

/// All 24 internal Outcome fact topics filtered out of public SSE/Long-Poll streams.
pub const ALL_INTERNAL_OUTCOME_TOPICS: &[&str] = &[
    OUTCOME_CREATED,
    OUTCOME_STATUS_CHANGED,
    OUTCOME_CONTRACT_REVISION_CREATED,
    OUTCOME_CONTRACT_REVISION_APPROVED,
    OUTCOME_PLAN_SAVED,
    OUTCOME_REPLAN_REQUESTED,
    OUTCOME_WORK_ITEM_CREATED,
    OUTCOME_WORK_ITEM_UPDATED,
    OUTCOME_PROGRESS_UPDATED,
    OUTCOME_OUTPUT_RECORDED,
    OUTCOME_TASK_REVIEW_DECIDED,
    OUTCOME_REVIEW_REQUIRED,
    OUTCOME_PREREVIEW_SUBMITTED,
    OUTCOME_REVIEW_RECORDED,
    OUTCOME_DECISION_REQUIRED,
    OUTCOME_DECISION_RESOLVED,
    OUTCOME_DECISION_CLOSED,
    OUTCOME_HUMAN_ACTION_REQUIRED,
    OUTCOME_HUMAN_RECEIPT_SUBMITTED,
    OUTCOME_ACCEPTED,
    OUTCOME_RECOVERED,
    OUTCOME_SCHEDULE_CHANGED,
    OUTCOME_CALENDAR_SYNC_WRITE,
    OUTCOME_OWNER_REASSIGNED,
];

/// Returns true if `topic` is an internal `outcome.*` fact topic that must never be
/// emitted to public SSE / Long-Poll clients.
pub fn is_internal_outcome_topic(topic: &str) -> bool {
    topic.starts_with("outcome.")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn topic_registry_has_no_duplicates_and_clean_namespace_isolation() {
        let public_set: BTreeSet<&str> = ALL_PUBLIC_EVENT_TOPICS.iter().copied().collect();
        let internal_set: BTreeSet<&str> = ALL_INTERNAL_OUTCOME_TOPICS.iter().copied().collect();

        assert_eq!(public_set.len(), ALL_PUBLIC_EVENT_TOPICS.len());
        assert_eq!(internal_set.len(), ALL_INTERNAL_OUTCOME_TOPICS.len());
        assert_eq!(ALL_PUBLIC_EVENT_TOPICS.len(), 139);
        assert_eq!(ALL_INTERNAL_OUTCOME_TOPICS.len(), 24);

        for topic in ALL_PUBLIC_EVENT_TOPICS {
            assert!(
                !is_internal_outcome_topic(topic),
                "public topic must not start with outcome.: {topic}"
            );
        }
        for topic in ALL_INTERNAL_OUTCOME_TOPICS {
            assert!(
                is_internal_outcome_topic(topic),
                "internal topic must start with outcome.: {topic}"
            );
        }
        assert!(public_set.is_disjoint(&internal_set));
    }
}
