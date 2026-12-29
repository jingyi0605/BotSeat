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

    // Bot handover authority
    pub const HANDOVERS_BOTS_REGISTER: &str = "/api/v1/internal/handovers/bots/register";
    pub const HANDOVERS_RECONCILE_OWNERSHIP: &str =
        "/api/v1/internal/handovers/reconcile-ownership";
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
