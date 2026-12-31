//! Canonical bidirectional HTTP route paths between BotSeat employee instances and BotSeat Hub.

/// Employee Instance → Hub (`/api/v1/*`)
pub mod hub {
    pub const SIGNING_PUBLIC_KEY: &str = "/api/v1/internal/signing-public-key";

    // Models & token usage
    pub const MODELS_WORKSPACE_POLICY: &str = "/api/v1/models/workspace-policy";
    pub const MODELS_AUTHORIZE_INVOCATION: &str = "/api/v1/models/authorize-invocation";
    pub const MODELS_GATEWAY_BASE: &str = "/api/v1/models/gateway";
    pub const MODELS_USAGE_REPORTS: &str = "/api/v1/models/usage-reports";
    pub const ME_TOKEN_USAGE: &str = "/api/v1/me/token-usage";

    // Computers
    pub const ME_COMPUTERS: &str = "/api/v1/me/computers";

    // Cross-employee collaboration
    pub const COLLAB_DIRECTORY: &str = "/api/v1/collab/directory";
    pub const COLLAB_CHANNELS: &str = "/api/v1/collab/channels";
    pub const COLLAB_DELEGATIONS: &str = "/api/v1/collab/delegations";
    pub const COLLAB_AUTO_ACCEPT_POLICY: &str = "/api/v1/collab/auto-accept-policy";
    pub const COLLAB_AUTO_ACCEPT_RULES: &str = "/api/v1/collab/auto-accept-rules";
    pub const COLLAB_HANDOVER_MANIFESTS: &str = "/api/v1/collab/handover-manifests";
    pub const COLLAB_REVOCATIONS_ABORT_ACK: &str = "/api/v1/collab/revocations/abort-ack";

    // Templates, knowledge files & skills
    pub const TEMPLATES_KNOWLEDGE_FILES: &str = "/api/v1/templates/knowledge-files";

    // Enterprise app plugin governance
    pub const APP_PLUGINS_CATALOG_SYNC: &str = "/api/v1/internal/app-plugins/catalog-sync";
    pub const APP_PLUGINS_POLICY: &str = "/api/v1/app-plugins/policy";

    // Unified effective policy distribution (`Hub Spec 017`)
    pub const ME_EFFECTIVE_POLICY: &str = "/api/v1/me/effective-policy";
    pub const INTERNAL_INSTANCE_EFFECTIVE_POLICY: &str =
        "/api/v1/internal/instances/effective-policy";

    // Bot handover authority
    pub const HANDOVERS_BOTS_REGISTER: &str = "/api/v1/internal/handovers/bots/register";
    pub const HANDOVERS_RECONCILE_OWNERSHIP: &str =
        "/api/v1/internal/handovers/reconcile-ownership";

    // Project spaces & primary-bot group chat (`Hub Spec 014` §3.3.2)
    pub const ME_WORKSPACES: &str = "/api/v1/me/workspaces";
    pub const PROJECTS_BASE: &str = "/api/v1/projects";
    pub const PROJECT_SEATS: &str = "/api/v1/projects/{id}/seats";
    pub const PROJECT_SEAT_AUTHORIZATION: &str =
        "/api/v1/projects/{id}/seats/{seatId}/authorization";
    pub const PROJECT_MESSAGES: &str = "/api/v1/projects/{id}/messages";
    pub const PROJECT_TASKS: &str = "/api/v1/projects/{id}/tasks";
    pub const PROJECT_TASK_DELIVERIES: &str =
        "/api/v1/projects/{id}/tasks/{delegationId}/deliveries";
    pub const PROJECT_DELIVERY_REVIEW: &str =
        "/api/v1/projects/{id}/deliveries/{deliveryId}/review";
    pub const INTERNAL_INSTANCE_PRIMARY_BOT: &str =
        "/api/v1/internal/instances/{instanceId}/primary-bot";

    // Project knowledge base & schedule registry (`Hub Spec 015` §3.3)
    pub const PROJECT_KNOWLEDGE: &str = "/api/v1/projects/{id}/knowledge";
    pub const PROJECT_KNOWLEDGE_ITEM: &str = "/api/v1/projects/{id}/knowledge/{itemId}";
    pub const PROJECT_KNOWLEDGE_CONTENT: &str = "/api/v1/projects/{id}/knowledge/{itemId}/content";
    pub const PROJECT_DELIVERY_KNOWLEDGE: &str =
        "/api/v1/projects/{id}/deliveries/{deliveryId}/knowledge";
    pub const PROJECT_SCHEDULES: &str = "/api/v1/projects/{id}/schedules";
    pub const PROJECT_SCHEDULE_ITEM: &str = "/api/v1/projects/{id}/schedules/{routineRef}";
    pub const PROJECT_SCHEDULE_RUNS: &str = "/api/v1/projects/{id}/schedules/{routineRef}/runs";

    pub fn project_seats(project_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/seats")
    }

    pub fn project_seat_authorization(project_id: &str, seat_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/seats/{seat_id}/authorization")
    }

    pub fn project_messages(project_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/messages")
    }

    pub fn project_tasks(project_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/tasks")
    }

    pub fn project_task_deliveries(project_id: &str, delegation_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/tasks/{delegation_id}/deliveries")
    }

    pub fn project_delivery_review(project_id: &str, delivery_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/deliveries/{delivery_id}/review")
    }

    pub fn internal_instance_primary_bot(instance_id: &str) -> String {
        format!("/api/v1/internal/instances/{instance_id}/primary-bot")
    }

    pub fn project_knowledge(project_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/knowledge")
    }

    pub fn project_knowledge_item(project_id: &str, item_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/knowledge/{item_id}")
    }

    pub fn project_knowledge_content(project_id: &str, item_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/knowledge/{item_id}/content")
    }

    pub fn project_delivery_knowledge(project_id: &str, delivery_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/deliveries/{delivery_id}/knowledge")
    }

    pub fn project_schedules(project_id: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/schedules")
    }

    pub fn project_schedule_item(project_id: &str, routine_ref: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/schedules/{routine_ref}")
    }

    pub fn project_schedule_runs(project_id: &str, routine_ref: &str) -> String {
        format!("{PROJECTS_BASE}/{project_id}/schedules/{routine_ref}/runs")
    }
}

/// Hub → Employee Instance (`/api/internal/*`)
pub mod instance {
    pub const EXECUTION_ENVIRONMENTS: &str = "/api/internal/execution-environments";
    pub const COLLAB_EVENTS: &str = "/api/internal/enterprise/collab/events";
    pub const COLLAB_REVOCATIONS: &str = "/api/internal/enterprise/collab/revocations";
    pub const TEMPLATES_DIRECTIVES: &str = "/api/internal/templates/directives";

    pub const HANDOVER_FREEZE: &str = "/api/internal/handover/freeze";
    pub const HANDOVER_UNFREEZE: &str = "/api/internal/handover/unfreeze";
    pub const HANDOVER_EXPORT: &str = "/api/internal/handover/export";
    pub const HANDOVER_ROLLBACK_EXPORT: &str = "/api/internal/handover/rollback-export";
    pub const HANDOVER_STAGE_IMPORT: &str = "/api/internal/handover/stage-import";
    pub const HANDOVER_CLEANUP_STAGED: &str = "/api/internal/handover/cleanup-staged";
    pub const HANDOVER_ACTIVATE: &str = "/api/internal/handover/activate";
    pub const HANDOVER_RECONCILE_TIMEOUT: &str = "/api/internal/handover/reconcile-timeout";
    pub const HANDOVER_FINALIZE_SOURCE_CLEANUP: &str =
        "/api/internal/handover/finalize-source-cleanup";
    pub const HANDOVER_RECONCILE_OWNERSHIP: &str = "/api/internal/handover/reconcile-ownership";
}

#[cfg(test)]
mod tests {
    use super::hub;

    #[test]
    fn project_space_path_helpers_match_canonical_templates() {
        assert_eq!(hub::ME_WORKSPACES, "/api/v1/me/workspaces");
        assert_eq!(hub::PROJECT_SEATS, "/api/v1/projects/{id}/seats");
        assert_eq!(
            hub::PROJECT_SEAT_AUTHORIZATION,
            "/api/v1/projects/{id}/seats/{seatId}/authorization"
        );
        assert_eq!(hub::PROJECT_MESSAGES, "/api/v1/projects/{id}/messages");
        assert_eq!(hub::PROJECT_TASKS, "/api/v1/projects/{id}/tasks");
        assert_eq!(
            hub::PROJECT_TASK_DELIVERIES,
            "/api/v1/projects/{id}/tasks/{delegationId}/deliveries"
        );
        assert_eq!(
            hub::PROJECT_DELIVERY_REVIEW,
            "/api/v1/projects/{id}/deliveries/{deliveryId}/review"
        );
        assert_eq!(
            hub::INTERNAL_INSTANCE_PRIMARY_BOT,
            "/api/v1/internal/instances/{instanceId}/primary-bot"
        );

        assert_eq!(hub::project_seats("p1"), "/api/v1/projects/p1/seats");
        assert_eq!(
            hub::project_seat_authorization("p1", "s1"),
            "/api/v1/projects/p1/seats/s1/authorization"
        );
        assert_eq!(hub::project_messages("p1"), "/api/v1/projects/p1/messages");
        assert_eq!(hub::project_tasks("p1"), "/api/v1/projects/p1/tasks");
        assert_eq!(
            hub::project_task_deliveries("p1", "d1"),
            "/api/v1/projects/p1/tasks/d1/deliveries"
        );
        assert_eq!(
            hub::project_delivery_review("p1", "v1"),
            "/api/v1/projects/p1/deliveries/v1/review"
        );
        assert_eq!(
            hub::internal_instance_primary_bot("i1"),
            "/api/v1/internal/instances/i1/primary-bot"
        );

        assert_eq!(hub::PROJECT_KNOWLEDGE, "/api/v1/projects/{id}/knowledge");
        assert_eq!(
            hub::PROJECT_KNOWLEDGE_ITEM,
            "/api/v1/projects/{id}/knowledge/{itemId}"
        );
        assert_eq!(
            hub::PROJECT_KNOWLEDGE_CONTENT,
            "/api/v1/projects/{id}/knowledge/{itemId}/content"
        );
        assert_eq!(
            hub::PROJECT_DELIVERY_KNOWLEDGE,
            "/api/v1/projects/{id}/deliveries/{deliveryId}/knowledge"
        );
        assert_eq!(hub::PROJECT_SCHEDULES, "/api/v1/projects/{id}/schedules");
        assert_eq!(
            hub::PROJECT_SCHEDULE_ITEM,
            "/api/v1/projects/{id}/schedules/{routineRef}"
        );
        assert_eq!(
            hub::PROJECT_SCHEDULE_RUNS,
            "/api/v1/projects/{id}/schedules/{routineRef}/runs"
        );

        assert_eq!(
            hub::project_knowledge("p1"),
            "/api/v1/projects/p1/knowledge"
        );
        assert_eq!(
            hub::project_knowledge_item("p1", "k1"),
            "/api/v1/projects/p1/knowledge/k1"
        );
        assert_eq!(
            hub::project_knowledge_content("p1", "k1"),
            "/api/v1/projects/p1/knowledge/k1/content"
        );
        assert_eq!(
            hub::project_delivery_knowledge("p1", "v1"),
            "/api/v1/projects/p1/deliveries/v1/knowledge"
        );
        assert_eq!(
            hub::project_schedules("p1"),
            "/api/v1/projects/p1/schedules"
        );
        assert_eq!(
            hub::project_schedule_item("p1", "r1"),
            "/api/v1/projects/p1/schedules/r1"
        );
        assert_eq!(
            hub::project_schedule_runs("p1", "r1"),
            "/api/v1/projects/p1/schedules/r1/runs"
        );
    }
}
