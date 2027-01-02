//! Worker-side internal tool catalog (backed directly by `botseat_core::tool_contracts::ToolContractRegistry`
//! as single source of truth) and HTTP dispatcher bridging `NativeAgentLoop` to `botseat-server`'s
//! unified `POST /api/internal/tools/call` endpoint (`Spec 004.2`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::enums::{ChannelKind, GroupMode};
use botseat_core::subagent::{
    TaskConfiguration, is_task_tool_enabled, is_task_tool_enabled_in_namespace,
    normalize_subagent_type, parent_only_tools_for,
};
use botseat_core::tool_contracts::{
    FrozenToolPlan, TIER2_PRELOADED_TOOLS, ToolContractRegistry, canonical_json_string,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::agent_loop::ToolDescriptor;

/// Authoritative turn context used both to filter visible internal tools and to forward
/// context fields to `POST /api/internal/tools/call`.
#[derive(Debug, Clone)]
pub struct InternalToolTurnContext {
    pub bot_id: Uuid,
    pub is_primary_bot: bool,
    pub is_enterprise: bool,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub channel_kind: Option<ChannelKind>,
    pub group_mode: Option<GroupMode>,
    pub is_group_coordinator: bool,
    pub run_origin: String,
    pub is_subagent: bool,
    pub subagent_type: Option<String>,
    pub is_silent_digest: bool,
    pub user_message_id: Option<Uuid>,
    pub project_id: Option<String>,
}

impl InternalToolTurnContext {
    pub fn is_background_automation(&self) -> bool {
        matches!(
            self.run_origin.as_str(),
            "routine" | "curation" | "automation" | "voice_digest_silent"
        )
    }

    pub fn to_frozen_tool_plan(&self, has_sandbox: bool, has_web_search: bool) -> FrozenToolPlan {
        self.to_frozen_tool_plan_with_caps(has_sandbox, has_sandbox, has_sandbox, has_web_search)
    }

    pub fn to_frozen_tool_plan_with_caps(
        &self,
        has_sandbox: bool,
        supports_browser: bool,
        supports_screen: bool,
        has_web_search: bool,
    ) -> FrozenToolPlan {
        self.to_frozen_tool_plan_with_task_config(
            has_sandbox,
            supports_browser,
            supports_screen,
            has_web_search,
            &TaskConfiguration::default(),
        )
    }

    pub fn to_frozen_tool_plan_with_task_config(
        &self,
        has_sandbox: bool,
        supports_browser: bool,
        supports_screen: bool,
        has_web_search: bool,
        task_cfg: &TaskConfiguration,
    ) -> FrozenToolPlan {
        self.to_frozen_tool_plan_with_task_config_and_transfers(
            has_sandbox,
            supports_browser,
            supports_screen,
            has_web_search,
            task_cfg,
            false,
            false,
        )
    }

    /// Personal-space plan with explicit Messages/Contacts capability (enterprise always off).
    pub fn to_frozen_tool_plan_with_all_caps(
        &self,
        has_sandbox: bool,
        supports_browser: bool,
        supports_screen: bool,
        has_web_search: bool,
        has_messages: bool,
    ) -> FrozenToolPlan {
        self.to_frozen_tool_plan_full(
            has_sandbox,
            supports_browser,
            supports_screen,
            has_web_search,
            &TaskConfiguration::default(),
            false,
            false,
            has_messages,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn to_frozen_tool_plan_with_task_config_and_transfers(
        &self,
        has_sandbox: bool,
        supports_browser: bool,
        supports_screen: bool,
        has_web_search: bool,
        task_cfg: &TaskConfiguration,
        has_file_upload: bool,
        has_file_download: bool,
    ) -> FrozenToolPlan {
        self.to_frozen_tool_plan_full(
            has_sandbox,
            supports_browser,
            supports_screen,
            has_web_search,
            task_cfg,
            has_file_upload,
            has_file_download,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn to_frozen_tool_plan_full(
        &self,
        has_sandbox: bool,
        supports_browser: bool,
        supports_screen: bool,
        has_web_search: bool,
        task_cfg: &TaskConfiguration,
        has_file_upload: bool,
        has_file_download: bool,
        has_messages: bool,
    ) -> FrozenToolPlan {
        let is_group = self.channel_kind == Some(ChannelKind::Group);
        let graphical_available = task_cfg.is_graphical_available();
        FrozenToolPlan {
            has_sandbox,
            supports_browser: has_sandbox && supports_browser && graphical_available,
            supports_screen: has_sandbox && supports_screen && graphical_available,
            has_web_search,
            has_channel: self.channel_id.is_some(),
            is_primary_bot: self.is_primary_bot,
            is_group,
            is_coordinated_group: is_group && self.group_mode == Some(GroupMode::Coordinated),
            is_group_coordinator: self.is_group_coordinator,
            is_enterprise: self.is_enterprise,
            graphical_available,
            disabled_tool_identifiers: task_cfg.disabled_tool_set(),
            has_file_upload,
            has_file_download,
            has_messages: !self.is_enterprise && has_messages,
        }
    }
}

/// Build a `ToolDescriptor` verbatim from `botseat-core`'s embedded single-source-of-truth contracts.
pub fn contract_tool(
    name: &str,
    namespace: &str,
    requires_sandbox: bool,
    untrusted_output: bool,
) -> ToolDescriptor {
    let reg = ToolContractRegistry::global();
    let contract = reg.contract(name).unwrap_or_else(|| {
        panic!("Tool contract '{name}' missing from embedded assets/tool_contracts.json")
    });
    ToolDescriptor {
        name: contract.name.clone(),
        namespace: namespace.to_owned(),
        description: contract.description.clone(),
        parameters: contract.input_schema.clone(),
        requires_sandbox,
        untrusted_output,
    }
}

/// A named group of dynamic tools served via `FindTools` + `CallTool` without mutating top-level `tools`.
#[derive(Debug, Clone)]
pub struct InternalToolCategory {
    pub id: &'static str,
    pub description: String,
    pub tools: Vec<ToolDescriptor>,
}

/// Static three-tier split of internal tools for a turn:
/// - `direct_tools`: Tier 1 tools exposed directly in immutable top-level `tools`
/// - `tier2_preloaded`: Tier 2 tools whose full schemas are preloaded in `<preloaded_tool_schemas>` (0-hop `CallTool`)
/// - `lazy_categories`: Tier 3 dynamic namespaces indexed in `<dynamic_tool_catalog>` and served by `FindTools` + `CallTool`
#[derive(Debug, Clone, Default)]
pub struct InternalToolPlan {
    pub direct_tools: Vec<ToolDescriptor>,
    pub tier2_preloaded: Vec<ToolDescriptor>,
    pub lazy_categories: Vec<InternalToolCategory>,
}

impl InternalToolPlan {
    /// Flattened list of all authorized internal tools for this turn (Tier 1 + Tier 2 + Tier 3).
    pub fn all_tools(&self) -> Vec<ToolDescriptor> {
        let mut out = self.direct_tools.clone();
        for cat in &self.lazy_categories {
            for t in &cat.tools {
                if !out.iter().any(|existing| existing.name == t.name) {
                    out.push(t.clone());
                }
            }
        }
        for t in &self.tier2_preloaded {
            if !out.iter().any(|existing| existing.name == t.name) {
                out.push(t.clone());
            }
        }
        out
    }
}

/// Build the static three-tier internal tool plan for this turn.
pub fn build_internal_tool_plan(ctx: &InternalToolTurnContext) -> InternalToolPlan {
    build_internal_tool_plan_with_frozen(ctx, None)
}

/// Build the static three-tier internal tool plan, honoring a frozen `FrozenToolPlan` when
/// operating inside an already-pinned Compaction Epoch so top-level `tools` never drifts mid-epoch.
pub fn build_internal_tool_plan_with_frozen(
    ctx: &InternalToolTurnContext,
    frozen: Option<&FrozenToolPlan>,
) -> InternalToolPlan {
    build_internal_tool_plan_with_frozen_and_routine_grants(ctx, frozen, false)
}

/// Variant of [`build_internal_tool_plan_with_frozen`] for unattended `routine` runs that
/// conditionally exposes ONLY `ListCredentials` and `ReadCredential` in Tier 3 `builtin` when
/// the bot owns active pre-authorized `routine_credential_grants` (`Spec 010.4.1`).
/// Top-level Tier 1 `tools` remains strictly immutable.
pub fn build_internal_tool_plan_with_frozen_and_routine_grants(
    ctx: &InternalToolTurnContext,
    frozen: Option<&FrozenToolPlan>,
    has_routine_credential_grants: bool,
) -> InternalToolPlan {
    let empty_disabled = BTreeSet::new();
    let disabled = frozen
        .map(|f| &f.disabled_tool_identifiers)
        .unwrap_or(&empty_disabled);

    let filter_plan = |mut plan: InternalToolPlan| -> InternalToolPlan {
        if disabled.is_empty() {
            return plan;
        }
        plan.direct_tools
            .retain(|t| is_task_tool_enabled(disabled, &t.name));
        plan.tier2_preloaded
            .retain(|t| is_task_tool_enabled_in_namespace(disabled, "builtin", &t.name));
        for cat in &mut plan.lazy_categories {
            cat.tools
                .retain(|t| is_task_tool_enabled_in_namespace(disabled, cat.id, &t.name));
        }
        plan.lazy_categories.retain(|cat| !cat.tools.is_empty());
        plan
    };

    if ctx.is_silent_digest {
        return filter_plan(InternalToolPlan {
            direct_tools: vec![
                contract_tool("RecallMemory", "core", false, false),
                contract_tool("UpdateMemory", "core", false, false),
            ],
            tier2_preloaded: Vec::new(),
            lazy_categories: Vec::new(),
        });
    }

    if ctx.is_subagent {
        let stype = normalize_subagent_type(ctx.subagent_type.as_deref());
        if stype.is_zero_tool() {
            return InternalToolPlan::default();
        }
        let forbidden = parent_only_tools_for(stype);
        let mut sub_tools = vec![
            contract_tool("RecallMemory", "core", false, false),
            contract_tool("TodoWrite", "core", false, false),
            contract_tool("ListAgents", "core", false, false),
            contract_tool("ListSections", "core", false, false),
            contract_tool("ReadSkill", "core", false, false),
        ];
        if ctx.channel_id.is_some() {
            sub_tools.push(contract_tool("ReadChannelAttachment", "core", false, false));
        }
        let direct_tools = sub_tools
            .into_iter()
            .filter(|t| !forbidden.contains(&t.name.as_str()))
            .collect();
        // `computerUse` subagents may invoke saved credential providers via Tier 3 `builtin`
        // (static contracts from `ToolContractRegistry`, keeping top-level `tools` immutable).
        // `executor` and `knowledgeWork` subagents may invoke `UploadFile` / `DownloadFile` via
        // Tier 3 `builtin` when the bot has authorized ready storage connections (`Spec 004.3`).
        let has_file_upload = frozen.is_some_and(|f| f.has_file_upload);
        let has_file_download = frozen.is_some_and(|f| f.has_file_download);
        let mut lazy_categories = Vec::new();
        if stype == botseat_core::subagent::SubagentType::ComputerUse
            && !ctx.is_background_automation()
        {
            let mut cred_tools = vec![
                contract_tool("GetCredentialProviderStatus", "builtin", false, false),
                contract_tool("ListCredentials", "builtin", false, false),
                contract_tool("RequestCredentialReadApproval", "builtin", false, false),
                contract_tool("ReadCredential", "builtin", false, false),
            ];
            cred_tools.sort_by(|a, b| a.name.cmp(&b.name));
            lazy_categories.push(InternalToolCategory {
                id: "builtin",
                description: "First-party BotSeat saved credential provider tools (zero-plaintext secure fill)."
                    .to_owned(),
                tools: cred_tools,
            });
        } else if matches!(
            stype,
            botseat_core::subagent::SubagentType::Executor
                | botseat_core::subagent::SubagentType::KnowledgeWork
        ) && (has_file_upload || has_file_download)
        {
            let mut transfer_tools = Vec::new();
            if has_file_upload && !forbidden.contains(&"UploadFile") {
                transfer_tools.push(contract_tool("UploadFile", "builtin", false, false));
            }
            if has_file_download && !forbidden.contains(&"DownloadFile") {
                transfer_tools.push(contract_tool("DownloadFile", "builtin", false, false));
            }
            transfer_tools.sort_by(|a, b| a.name.cmp(&b.name));
            if !transfer_tools.is_empty() {
                lazy_categories.push(InternalToolCategory {
                    id: "builtin",
                    description:
                        "First-party BotSeat connector file transfer tools (`UploadFile` / `DownloadFile`)."
                            .to_owned(),
                    tools: transfer_tools,
                });
            }
        }
        return filter_plan(InternalToolPlan {
            direct_tools,
            tier2_preloaded: Vec::new(),
            lazy_categories,
        });
    }

    let is_bg = ctx.is_background_automation();
    if is_bg {
        let mut tools = vec![
            contract_tool("RecallMemory", "core", false, false),
            contract_tool("UpdateMemory", "core", false, false),
            contract_tool("RetireMemory", "core", false, false),
            contract_tool("ListMemory", "core", false, false),
            contract_tool("TodoWrite", "core", false, false),
            contract_tool("ListAgents", "core", false, false),
            contract_tool("ListSections", "core", false, false),
            contract_tool("ReadSkill", "core", false, false),
            contract_tool("WakeParent", "core", false, false),
            contract_tool("SendToAgent", "core", false, false),
            contract_tool("SuggestTodo", "core", false, false),
        ];
        if ctx.is_primary_bot && matches!(ctx.run_origin.as_str(), "routine" | "automation") {
            tools.push(contract_tool("GetTokenUsage", "core", false, false));
        }
        let mut lazy_categories = Vec::new();
        if ctx.run_origin == "routine" && has_routine_credential_grants {
            let mut cred_tools = vec![
                contract_tool("ListCredentials", "builtin", false, false),
                contract_tool("ReadCredential", "builtin", false, false),
            ];
            cred_tools.sort_by(|a, b| a.name.cmp(&b.name));
            lazy_categories.push(InternalToolCategory {
                id: "builtin",
                description: "Pre-authorized BotSeat saved credential tools for scheduled tasks (zero-plaintext secure fill)."
                    .to_owned(),
                tools: cred_tools,
            });
        }
        if ctx.run_origin == "routine" && ctx.is_enterprise && ctx.project_id.is_some() {
            let mut ent_tools = vec![
                contract_tool("ProjectSpaceListSeats", "enterprise", false, false),
                contract_tool("ProjectSpaceListKnowledge", "enterprise", false, false),
                contract_tool("ProjectSpaceReadKnowledge", "enterprise", false, true),
            ];
            ent_tools.sort_by(|a, b| a.name.cmp(&b.name));
            lazy_categories.push(InternalToolCategory {
                id: "enterprise",
                description:
                    "Enterprise primary-bot project space inspection and knowledge base read tools."
                        .to_owned(),
                tools: ent_tools,
            });
        }
        return filter_plan(InternalToolPlan {
            direct_tools: tools,
            tier2_preloaded: Vec::new(),
            lazy_categories,
        });
    }

    let has_channel = frozen.map_or(ctx.channel_id.is_some(), |f| f.has_channel);
    let is_primary = frozen.map_or(ctx.is_primary_bot, |f| f.is_primary_bot);
    let is_group = frozen.map_or(ctx.channel_kind == Some(ChannelKind::Group), |f| f.is_group);
    let is_dm = !is_group
        && matches!(
            ctx.channel_kind,
            Some(ChannelKind::BotDm | ChannelKind::BotSideChat)
        );
    let is_coordinated = frozen.map_or(
        is_group && ctx.group_mode == Some(GroupMode::Coordinated),
        |f| f.is_coordinated_group,
    );
    let is_coordinator = frozen.map_or(ctx.is_group_coordinator, |f| f.is_group_coordinator);
    let is_enterprise = frozen.map_or(ctx.is_enterprise, |f| f.is_enterprise);
    let has_file_upload = frozen.is_some_and(|f| f.has_file_upload);
    let has_file_download = frozen.is_some_and(|f| f.has_file_download);
    let has_messages = !is_enterprise && frozen.is_some_and(|f| f.has_messages);

    // Tier 1: Immutable high-frequency direct internal tools (zero discovery hops).
    let mut direct_tools = vec![
        contract_tool("RecallMemory", "core", false, false),
        contract_tool("UpdateMemory", "core", false, false),
        contract_tool("UpdateRoutine", "core", false, false),
        contract_tool("UpdateSkill", "core", false, false),
    ];
    if has_channel {
        direct_tools.push(contract_tool("ReadChannelAttachment", "core", false, false));
        direct_tools.push(contract_tool("ReactToMessage", "core", false, false));
    }
    direct_tools.sort_by(|a, b| a.name.cmp(&b.name));

    // Tier 2: Preloaded inside frozen Layer 1 `<preloaded_tool_schemas>` (0-hop `CallTool("builtin", ...)`).
    let mut tier2_preloaded = Vec::new();
    for &name in TIER2_PRELOADED_TOOLS {
        if name == "RequestUserForm" && !has_channel {
            continue;
        }
        tier2_preloaded.push(contract_tool(name, "builtin", false, false));
    }
    tier2_preloaded.sort_by(|a, b| a.name.cmp(&b.name));

    // Tier 3 `builtin` namespace: includes Tier 2 (so `CallTool("builtin", ...)` resolves them cleanly)
    // plus all lower-frequency built-in tools (profile, avatar, workspace admin, outcomes, history, plugins).
    let mut builtin_tools = tier2_preloaded.clone();
    let mut push_builtin = |name: &str| {
        if !builtin_tools.iter().any(|t| t.name == name) {
            builtin_tools.push(contract_tool(name, "builtin", false, false));
        }
    };

    // Memory management
    push_builtin("RetireMemory");
    push_builtin("ListMemory");

    // Profile & Avatar
    push_builtin("UpdateProfile");
    push_builtin("UpdateAvatar");
    push_builtin("GetUserLocation");

    // Workspace admin & Bot management
    push_builtin("ListAgents");
    push_builtin("ListSections");
    if is_primary {
        push_builtin("CreateAgent");
        push_builtin("GetTokenUsage");
    }
    push_builtin("UpdateAgent");
    push_builtin("CreateChannel");
    push_builtin("UpdateChannel");
    push_builtin("DisconnectChannel");
    if is_dm {
        push_builtin("CreateBotShareJson");
    }

    // Subagent lifecycle
    push_builtin("CheckSubagent");
    push_builtin("MessageSubagent");

    // Outcomes & Todos
    push_builtin("UpdateOutcome");
    push_builtin("QueryOutcomes");
    push_builtin("TrackOutcome");
    push_builtin("CloseOutcome");
    push_builtin("SuggestTodo");
    if has_channel {
        push_builtin("CreateTodo");
    }

    // Transcript & sibling activity
    push_builtin("ReadTranscript");
    push_builtin("ReadAgentActivity");

    // Computer & host machine bridge control (`Spec 013` / `Spec 013.1` / `Spec 013.2`, all Tier 3 `builtin`)
    push_builtin("ListMachines");
    push_builtin("CopyToBox");
    push_builtin("CopyFromBox");
    push_builtin("RequestCookieOriginApproval");
    if !is_enterprise {
        push_builtin("HostScreen");
    }
    if has_channel {
        push_builtin("request_box_help");
        push_builtin("UpdateComputerNetworkPolicy");
        push_builtin("RemapUserFormTargets");
    }

    // Storage / drive connector file transfers (`Spec 004.3`, Tier 3 `builtin`):
    // exposed ONLY when the bot has an authorized ready connection supporting upload/download
    // (decided once per Compaction Epoch via `FrozenToolPlan`).
    if has_file_upload {
        push_builtin("UploadFile");
    }
    if has_file_download {
        push_builtin("DownloadFile");
    }
    // macOS Messages (`FP-093`) & Contacts (`FP-094`) Tier 3 `builtin` tools:
    // exposed strictly in personal spaces when a Messages-enabled Mac is connected at epoch freeze.
    if has_messages {
        push_builtin("CheckIMessagePermissions");
        push_builtin("FindContacts");
        push_builtin("SendIMessage");
    }

    // Saved credential providers (`Spec 010.4` — Tier 3 builtin, zero-plaintext).
    // Interactive turns receive all 4 credential tools; background automation returns early above.
    if !matches!(ctx.run_origin.as_str(), "routine" | "automation")
        && !ctx.is_background_automation()
    {
        push_builtin("GetCredentialProviderStatus");
        push_builtin("ListCredentials");
        push_builtin("RequestCredentialReadApproval");
        push_builtin("ReadCredential");
        push_builtin("RequestRoutineWebhookSecret");
    }

    // Plugin & MCP management (unified under `builtin` namespace)
    push_builtin("DraftExternalMessage");
    push_builtin("GetPluginStats");
    push_builtin("GetMcpServerStatus");
    push_builtin("InstallPlugin");
    push_builtin("UninstallPlugin");
    push_builtin("AuthenticateMcpServer");
    push_builtin("AddMcpServer");
    push_builtin("UninstallMcpServer");
    push_builtin("RenameMcpAccount");
    push_builtin("RemoveMcpAccount");
    push_builtin("SetMcpInstructions");
    push_builtin("RestartMcpServers");

    // SearchPlugins and GetPlugin return third-party online directory metadata (GitHub/ModelScope/MCP Registry)
    // and MUST be fenced with `untrusted_output: true`.
    for untrusted_plugin_tool in ["SearchPlugins", "GetPlugin"] {
        if !builtin_tools
            .iter()
            .any(|t| t.name == untrusted_plugin_tool)
        {
            builtin_tools.push(contract_tool(untrusted_plugin_tool, "builtin", false, true));
        }
    }

    if has_messages {
        for untrusted_name in [
            "FindIMessageChats",
            "ChatItems",
            "SearchIMessages",
            "IMessageActivity",
            "FetchIMessageAttachment",
        ] {
            if !builtin_tools.iter().any(|t| t.name == untrusted_name) {
                builtin_tools.push(contract_tool(untrusted_name, "builtin", false, true));
            }
        }
    }

    builtin_tools.sort_by(|a, b| a.name.cmp(&b.name));

    let mut lazy_categories = vec![InternalToolCategory {
        id: "builtin",
        description: "First-party BotSeat tools for outcomes, skills reading, subagents, bot/channel management, profile/avatar, transcript history, computer handoff/LAN policy, and plugin/MCP management.".to_owned(),
        tools: builtin_tools,
    }];

    if is_group {
        let mut group_tools = vec![
            contract_tool("ListGroupTasks", "group_ops", false, false),
            contract_tool("CreateGroupTask", "group_ops", false, false),
            contract_tool("ClaimGroupTask", "group_ops", false, false),
            contract_tool("UpdateGroupTask", "group_ops", false, false),
        ];
        if is_coordinated {
            group_tools.push(contract_tool("ReportGroupWork", "group_ops", false, false));
            if is_coordinator {
                group_tools.push(contract_tool(
                    "DelegateGroupWork",
                    "group_ops",
                    false,
                    false,
                ));
                group_tools.push(contract_tool("SetGroupGoal", "group_ops", false, false));
                group_tools.push(contract_tool("ReviewGroupStage", "group_ops", false, false));
                group_tools.push(contract_tool(
                    "UpdateGroupMemory",
                    "group_ops",
                    false,
                    false,
                ));
            }
        }
        group_tools.sort_by(|a, b| a.name.cmp(&b.name));
        lazy_categories.push(InternalToolCategory {
            id: "group_ops",
            description: "Shared group task board and coordinated group work management."
                .to_owned(),
            tools: group_tools,
        });
    }

    if is_enterprise {
        let mut ent_tools = vec![
            contract_tool("SearchEnterpriseTemplates", "enterprise", false, false),
            contract_tool("GetEnterpriseTemplate", "enterprise", false, false),
            contract_tool("InstallEnterpriseTemplate", "enterprise", false, false),
            contract_tool("InstallEnterpriseSkill", "enterprise", false, false),
            contract_tool("InvokeEnterpriseTemplate", "enterprise", false, false),
        ];
        if is_primary && ctx.is_primary_bot && ctx.is_enterprise && !ctx.is_subagent {
            ent_tools.extend([
                contract_tool("ListProjectSeats", "enterprise", false, true),
                contract_tool("ReadProjectMessage", "enterprise", false, true),
                contract_tool("SendProjectMessage", "enterprise", false, true),
                contract_tool("AssignProjectTask", "enterprise", false, true),
                contract_tool("ReportProjectProgress", "enterprise", false, true),
                contract_tool("SubmitProjectDeliverable", "enterprise", false, true),
                contract_tool("ReviewProjectDeliverable", "enterprise", false, true),
            ]);
        }
        let delegation_chat = is_primary
            && ctx.is_primary_bot
            && ctx.is_enterprise
            && !is_group
            && ctx.channel_kind == Some(ChannelKind::BotDm)
            && ctx.run_origin == "user"
            && has_channel;
        if delegation_chat {
            ent_tools.extend([
                contract_tool("FindEnterpriseColleagues", "enterprise", false, true),
                contract_tool("ListEnterpriseDelegations", "enterprise", false, true),
                contract_tool("PrepareEnterpriseDelegation", "enterprise", false, true),
            ]);
        }
        ent_tools.sort_by(|a, b| a.name.cmp(&b.name));
        lazy_categories.push(InternalToolCategory {
            id: "enterprise",
            description: if delegation_chat {
                "Enterprise templates, skills and owner-authorized primary bot project collaboration. For human colleague delegation, find a colleague or list existing work, then prepare a private confirmation card. Only the employee can confirm.".to_owned()
            } else {
                "Enterprise templates, skills and owner-authorized primary bot project collaboration.".to_owned()
            },
            tools: ent_tools,
        });
        let is_project_space_turn = !ctx.is_subagent
            && (ctx.channel_kind == Some(ChannelKind::EnterpriseChannel)
                || ctx.run_origin == "enterprise_project"
                || ctx.project_id.is_some());
        if (is_primary || is_project_space_turn)
            && let Some(cat) = lazy_categories.last_mut()
        {
            cat.tools.extend([
                contract_tool("ProjectSpaceListSeats", "enterprise", false, false),
                contract_tool("ProjectSpaceListKnowledge", "enterprise", false, false),
                contract_tool("ProjectSpaceReadKnowledge", "enterprise", false, true),
                contract_tool("ProjectSpaceAssignTask", "enterprise", false, false),
                contract_tool("ProjectSpaceSubmitDeliverable", "enterprise", false, false),
                contract_tool("ProjectSpaceReviewDeliverable", "enterprise", false, false),
            ]);
            if is_project_space_turn
                && !cat
                    .tools
                    .iter()
                    .any(|t| t.name == "ListEnterpriseDelegations")
            {
                cat.tools.push(contract_tool(
                    "ListEnterpriseDelegations",
                    "enterprise",
                    false,
                    true,
                ));
            }
            cat.tools.sort_by(|a, b| a.name.cmp(&b.name));
        }
    }

    filter_plan(InternalToolPlan {
        direct_tools,
        tier2_preloaded,
        lazy_categories,
    })
}

/// Build the full context-filtered set of server-side internal tools with authoritative JSON Schemas.
pub fn build_internal_tool_descriptors(ctx: &InternalToolTurnContext) -> Vec<ToolDescriptor> {
    build_internal_tool_plan(ctx).all_tools()
}

/// Descriptor for a dynamic namespace rendered into frozen Layer 1 `<dynamic_tool_catalog>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogNamespaceSummary {
    pub name: String,
    pub source: String,
    pub status: String,
    pub status_message: Option<String>,
    pub instructions: Option<String>,
    pub tools: Vec<String>,
}

/// Render the deterministic `<dynamic_tool_catalog>` block (Tier 3 compact namespace index +
/// Tier 2 `<preloaded_tool_schemas>`) pinned inside frozen Layer 1 `user_info`.
pub fn render_dynamic_tool_catalog(
    plan: &InternalToolPlan,
    has_sandbox_tools: bool,
    extra_namespaces: &[CatalogNamespaceSummary],
) -> String {
    render_dynamic_tool_catalog_with_caps(
        plan,
        has_sandbox_tools,
        has_sandbox_tools,
        has_sandbox_tools,
        extra_namespaces,
    )
}

pub fn render_dynamic_tool_catalog_with_caps(
    plan: &InternalToolPlan,
    has_sandbox_tools: bool,
    supports_browser: bool,
    supports_screen: bool,
    extra_namespaces: &[CatalogNamespaceSummary],
) -> String {
    render_dynamic_tool_catalog_with_caps_and_disabled(
        plan,
        has_sandbox_tools,
        supports_browser,
        supports_screen,
        extra_namespaces,
        &BTreeSet::new(),
    )
}

pub fn render_dynamic_tool_catalog_with_caps_and_disabled(
    plan: &InternalToolPlan,
    has_sandbox_tools: bool,
    supports_browser: bool,
    supports_screen: bool,
    extra_namespaces: &[CatalogNamespaceSummary],
    disabled_tools: &BTreeSet<String>,
) -> String {
    let mut ns_map: BTreeMap<String, CatalogNamespaceSummary> = BTreeMap::new();
    for cat in &plan.lazy_categories {
        let mut names: Vec<String> = cat
            .tools
            .iter()
            .map(|t| t.name.clone())
            .filter(|name| is_task_tool_enabled_in_namespace(disabled_tools, cat.id, name))
            .collect();
        names.sort();
        names.dedup();
        if !names.is_empty() {
            ns_map.insert(
                cat.id.to_owned(),
                CatalogNamespaceSummary {
                    name: cat.id.to_owned(),
                    source: "builtin".to_owned(),
                    status: "ready".to_owned(),
                    status_message: None,
                    instructions: None,
                    tools: names,
                },
            );
        }
    }
    if has_sandbox_tools {
        let sandbox_tools: Vec<String> = ["AwaitShell"]
            .into_iter()
            .filter(|name| is_task_tool_enabled_in_namespace(disabled_tools, "sandbox", name))
            .map(str::to_owned)
            .collect();
        if !sandbox_tools.is_empty() {
            ns_map.insert(
                "sandbox".to_owned(),
                CatalogNamespaceSummary {
                    name: "sandbox".to_owned(),
                    source: "builtin".to_owned(),
                    status: "ready".to_owned(),
                    status_message: None,
                    instructions: None,
                    tools: sandbox_tools,
                },
            );
        }
        if supports_browser {
            let browser_tools: Vec<String> = [
                "browser_click",
                "browser_console_messages",
                "browser_drag",
                "browser_file_upload",
                "browser_fill_form",
                "browser_find",
                "browser_handle_dialog",
                "browser_hover",
                "browser_navigate",
                "browser_navigate_back",
                "browser_press_key",
                "browser_run_code",
                "browser_select_option",
                "browser_snapshot",
                "browser_tabs",
                "browser_take_screenshot",
                "browser_type",
                "browser_wait_for",
            ]
            .into_iter()
            .filter(|name| is_task_tool_enabled_in_namespace(disabled_tools, "browser", name))
            .map(str::to_owned)
            .collect();
            if !browser_tools.is_empty() {
                ns_map.insert(
                    "browser".to_owned(),
                    CatalogNamespaceSummary {
                        name: "browser".to_owned(),
                        source: "builtin".to_owned(),
                        status: "ready".to_owned(),
                        status_message: None,
                        instructions: None,
                        tools: browser_tools,
                    },
                );
            }
        }
        if supports_screen {
            let desktop_tools: Vec<String> = ["Computer", "Screenshot"]
                .into_iter()
                .filter(|name| is_task_tool_enabled_in_namespace(disabled_tools, "desktop", name))
                .map(str::to_owned)
                .collect();
            if !desktop_tools.is_empty() {
                ns_map.insert(
                    "desktop".to_owned(),
                    CatalogNamespaceSummary {
                        name: "desktop".to_owned(),
                        source: "builtin".to_owned(),
                        status: "ready".to_owned(),
                        status_message: None,
                        instructions: None,
                        tools: desktop_tools,
                    },
                );
            }
        }
    }
    for extra in extra_namespaces {
        let mut entry = extra.clone();
        let ns_name = entry.name.clone();
        entry
            .tools
            .retain(|name| is_task_tool_enabled_in_namespace(disabled_tools, &ns_name, name));
        entry.tools.sort();
        entry.tools.dedup();
        let has_instructions = entry
            .instructions
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if entry.status != "ready" || !entry.tools.is_empty() || has_instructions {
            ns_map.insert(entry.name.clone(), entry);
        }
    }

    if ns_map.is_empty() && plan.tier2_preloaded.is_empty() {
        return String::new();
    }

    let mut lines = vec![
        "<dynamic_tool_catalog>".to_owned(),
        "Use `FindTools` to load full parameter schemas for any namespace or tool below before calling `CallTool`, except for tools in `<preloaded_tool_schemas>` which can be invoked immediately via `CallTool` without calling `FindTools`.".to_owned(),
        "<dynamic_tool_namespaces>".to_owned(),
    ];

    for ns in ns_map.values() {
        let inst_attr = ns
            .instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|m| format!(" namespaceUseInstructions=\"{}\"", escape_xml_attr(m)))
            .unwrap_or_default();
        if ns.status != "ready" {
            let note = ns
                .status_message
                .as_deref()
                .map(|m| format!(" message=\"{}\"", escape_xml_attr(m)))
                .unwrap_or_default();
            lines.push(format!(
                "<namespace name=\"{}\" status=\"{}\" source=\"{}\"{}{} />",
                escape_xml_attr(&ns.name),
                escape_xml_attr(&ns.status),
                escape_xml_attr(&ns.source),
                inst_attr,
                note
            ));
        } else if !ns.tools.is_empty() || !inst_attr.is_empty() {
            lines.push(format!(
                "<namespace name=\"{}\" tools=\"{}\"{} source=\"{}\" />",
                escape_xml_attr(&ns.name),
                escape_xml_attr(&ns.tools.join(", ")),
                inst_attr,
                escape_xml_attr(&ns.source)
            ));
        }
    }
    lines.push("</dynamic_tool_namespaces>".to_owned());

    if !plan.tier2_preloaded.is_empty() {
        lines.push("<preloaded_tool_schemas>".to_owned());
        for t in &plan.tier2_preloaded {
            let entry = json!({
                "namespace": "builtin",
                "tool": t.name,
                "description": t.description,
                "inputSchema": t.parameters,
            });
            lines.push(canonical_json_string(&entry));
        }
        lines.push("</preloaded_tool_schemas>".to_owned());
    }

    lines.push("</dynamic_tool_catalog>".to_owned());
    lines.join("\n")
}

fn escape_xml_attr(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Layer 0 global static platform prompt + concise tool rules (byte-stable across turns and bots).
pub fn render_platform_tool_guidance(
    ctx: &InternalToolTurnContext,
    has_sandbox_tools: bool,
    has_web_search: bool,
) -> String {
    render_platform_tool_guidance_with_caps(
        ctx,
        has_sandbox_tools,
        has_sandbox_tools,
        has_sandbox_tools,
        has_web_search,
    )
}

pub fn render_platform_tool_guidance_with_caps(
    ctx: &InternalToolTurnContext,
    has_sandbox_tools: bool,
    supports_browser: bool,
    supports_screen: bool,
    has_web_search: bool,
) -> String {
    if ctx.is_silent_digest || ctx.is_subagent {
        return String::new();
    }
    let reg = ToolContractRegistry::global();
    let is_auto = ctx.is_background_automation();
    let mut parts = vec![reg.render_platform_system_prompt(ctx.is_enterprise, is_auto)];

    if !is_auto {
        let mut cap_lines = vec!["<platform_capabilities>".to_owned()];
        if ctx.is_primary_bot {
            if ctx.is_enterprise {
                cap_lines.push("For a cross-owner project requested by your owner, use the enterprise namespace. Ask for the project ID shown in Project collaboration, then use ListProjectSeats to check mutual approval. AssignProjectTask accepts low-risk summary work only. Never use same-owner SendToAgent for cross-instance work. Stop if approval is absent, expired or revoked.".to_owned());
            }
            cap_lines.push("- Primary Bot rules: you can create companion bots (`CreateAgent`) and query real workspace token usage (`GetTokenUsage`) via `CallTool(\"builtin\", ...)`. Deleting a bot is strictly a manual action by the owner in the UI and cannot be performed via any tool. Always use `<active_bots_data>` or `ListAgents` as the sole source of truth for active bots.".to_owned());
        } else {
            cap_lines.push("- Bot rules: only the owner's primary bot can create new bots or query workspace token usage; deleting a bot is strictly a manual action by the owner in the UI. Always use `<active_bots_data>` or `ListAgents` as the sole source of truth for active bots.".to_owned());
        }
        if ctx.channel_id.is_some() {
            if has_sandbox_tools {
                cap_lines.push("- File delivery: when asked for a downloadable file, either (a) use `SendToUser(type='file')` with `fileName` plus inline `content` (md/txt/json/csv/html/docx), `sheets` (xlsx), or `slides` (pptx) for simple files, or (b) generate styled documents, PDFs, charts, conversions, or archives in your sandbox or cloud computer workspace (`/workspace/...`) and send that finished file directly to chat with `SendToUser(type='file', sourcePath='/workspace/...', fileName='...')` (up to 100 MiB). Never use `desktop_job` when you can generate the file in your sandbox or cloud computer; reserve `desktop_job` only when the user explicitly needs execution on their local desktop. To edit or convert a user-uploaded chat attachment inside your sandbox or cloud computer, call `ReadChannelAttachment(assetSha256=..., saveToPath='/workspace/...')` to copy the raw file into `/workspace`. After sending files, give a brief final reply highlighting what changed or a useful next step.".to_owned());
            } else {
                cap_lines.push("- File delivery: when asked for a downloadable file, use `SendToUser(type='file')` with `fileName` plus `content` (md/txt/json/csv/html/docx), `sheets` (xlsx), or `slides` (pptx) instead of pasting a code block. For complex local generation/conversion in private chat without a sandbox, use `SendToUser(type='desktop_job')` with `engine` `python` or `libreoffice`. After sending files, give a brief final reply highlighting what changed or a useful next step.".to_owned());
            }
        }
        if !has_web_search {
            cap_lines.push("- Web search status: no search provider is currently configured; tell the user plainly if they ask for web search and never fabricate search results.".to_owned());
        }
        if has_sandbox_tools {
            if supports_browser && supports_screen {
                cap_lines.push("- Cloud computer: `Shell`/`ReadFile`/`WriteFile`/`ListDir` are directly available; use `FindTools(\"sandbox\")` + `CallTool(\"sandbox\", \"AwaitShell\", ...)` to poll or wait on backgrounded Shell jobs, and `FindTools(\"browser\")` / `FindTools(\"desktop\")` + `CallTool` for CDP browser and GUI desktop control.".to_owned());
            } else if supports_browser {
                cap_lines.push("- Sandbox environment: `Shell`/`ReadFile`/`WriteFile`/`ListDir` are directly available; use `FindTools(\"sandbox\")` + `CallTool(\"sandbox\", \"AwaitShell\", ...)` to poll or wait on backgrounded Shell jobs, and `FindTools(\"browser\")` + `CallTool` for browser control.".to_owned());
            } else if supports_screen {
                cap_lines.push("- Sandbox environment: `Shell`/`ReadFile`/`WriteFile`/`ListDir` are directly available; use `FindTools(\"sandbox\")` + `CallTool(\"sandbox\", \"AwaitShell\", ...)` to poll or wait on backgrounded Shell jobs, and `FindTools(\"desktop\")` + `CallTool` for GUI desktop control.".to_owned());
            } else {
                cap_lines.push("- Local OS sandbox: `Shell`/`ReadFile`/`WriteFile`/`ListDir` are directly available inside the isolated workspace, and use `FindTools(\"sandbox\")` + `CallTool(\"sandbox\", \"AwaitShell\", ...)` to poll or wait on backgrounded Shell jobs. Managed cloud browser and GUI desktop tools are not enabled in this sandbox.".to_owned());
            }
        }
        cap_lines.push("- Always call the matching direct tool or `FindTools` + `CallTool` instead of claiming you lack backend access.".to_owned());
        cap_lines.push("</platform_capabilities>".to_owned());
        parts.push(cap_lines.join("\n"));
    }

    parts.join("\n\n")
}

/// Concise rich-output formatting guidance injected into foreground `BotDm` and `Group` turns.
pub fn render_rich_output_guidance(
    ctx: &InternalToolTurnContext,
    is_voice_turn: bool,
    include_html_preview: bool,
) -> String {
    if !matches!(
        ctx.channel_kind,
        Some(ChannelKind::BotDm | ChannelKind::BotSideChat | ChannelKind::Group)
    ) {
        return String::new();
    }
    if ctx.is_background_automation() || ctx.is_silent_digest || ctx.is_subagent || is_voice_turn {
        return String::new();
    }

    rich_markdown_guidance(include_html_preview)
}

/// Shared schema for rich Markdown rendered by chat and outcome detail.
pub(crate) fn rich_markdown_guidance(include_html_preview: bool) -> String {
    let mut sections = vec![
        "<rich_output_guidance>".to_owned(),
        "BotSeat renders rich visual blocks directly inside your Markdown reply. Proactively use them whenever presenting numeric comparisons, trends, proportions, KPI summaries, or structured status/budget tables—even if the user did not explicitly ask for a chart or table. Always include a concise text conclusion before or after the visual block.".to_owned(),
        "1. Charts & KPI cards (```chart ... ```, valid JSON, recommended <= 30 items / <= 8 stat items; NEVER pass raw ECharts `option`):".to_owned(),
        "- Types: `hbar` (horizontal comparison), `bar`, `line`, `area`, `pie`, `donut`, `scatter`, `radar`, `funnel`, `gauge`, `stat` (KPI cards).".to_owned(),
        "- Horizontal comparison example (use `highlight: true` on key items):".to_owned(),
        "```chart\n{\"type\":\"hbar\",\"title\":\"Memory Comparison\",\"unit\":\"GB\",\"data\":[{\"label\":\"Mac Studio\",\"value\":192,\"highlight\":true},{\"label\":\"Mac mini\",\"value\":64}]}\n```".to_owned(),
        "- Multi-series (`bar`/`line`/`area`): `{\"type\":\"line\",\"categories\":[\"W1\",\"W2\"],\"series\":[{\"name\":\"Latency\",\"values\":[420,390],\"highlight\":true}]}` (each `values.length` must equal `categories.length`).".to_owned(),
        "- KPI cards (`stat`): `{\"type\":\"stat\",\"title\":\"Key Metrics\",\"items\":[{\"label\":\"Completion\",\"value\":92,\"unit\":\"%\",\"delta\":\"+4%\",\"deltaTone\":\"positive\"}]}` (`deltaTone` is optional: `auto|positive|negative|neutral`).".to_owned(),
        "2. Enhanced data tables (```datatable ... ```, valid JSON, unique `columns[].key`, recommended <= 12 columns / <= 50 rows):".to_owned(),
        "- Cell types: `text`, `number`, `currency` (optional `currency`, default `CNY`), `percent`, `progress` (0-100 or `{value,tone}`), `ratio` (`[used,total]`), `badge` (string or `{text,tone}` where tone is `neutral|success|warning|danger|info`), `delta`.".to_owned(),
        "- Example:".to_owned(),
        "```datatable\n{\"title\":\"Weekly Summary\",\"columns\":[{\"key\":\"work\",\"label\":\"Workflow\"},{\"key\":\"prog\",\"label\":\"Progress\",\"type\":\"progress\"},{\"key\":\"budget\",\"label\":\"Used / Budget\",\"type\":\"ratio\",\"currency\":\"CNY\"},{\"key\":\"status\",\"label\":\"Status\",\"type\":\"badge\"}],\"rows\":[{\"work\":\"Release\",\"prog\":92,\"budget\":[12000,15000],\"status\":{\"text\":\"On track\",\"tone\":\"success\"}}]}\n```".to_owned(),
    ];

    if include_html_preview {
        sections.push(
            "3. Interactive HTML pages (```html-preview title=\"<concise title>\" ... ```): use when custom layouts, interactive calculators/dashboards, or custom charts beyond built-in chart types are needed. Standard HTML/CSS/JS and HTTPS CDN libraries (e.g., Chart.js) are supported in an isolated preview frame. You MUST always provide a concise, descriptive `title=\"...\"` on the opening fence line (in the user's language) — it is displayed in the top bar of the preview card.".to_owned(),
        );
    }

    sections.push("</rich_output_guidance>".to_owned());
    sections.join("\n")
}

/// Ephemeral resolved credential entry returned from `POST /api/internal/secure-fill/resolve`.
/// Redacts `value` in `Debug` and zeroizes `value` on `Drop`.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSecureFillEntry {
    pub value: String,
    pub field: String,
    pub target_hostname: String,
    pub provider: String,
}

impl Drop for ResolvedSecureFillEntry {
    fn drop(&mut self) {
        botseat_plugins::connectors::bitwarden::zeroize_string(&mut self.value);
    }
}

impl std::fmt::Debug for ResolvedSecureFillEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedSecureFillEntry")
            .field("value", &"[REDACTED]")
            .field("field", &self.field)
            .field("target_hostname", &self.target_hostname)
            .field("provider", &self.provider)
            .finish()
    }
}

/// HTTP client invoking `botseat-server`'s unified `POST /api/internal/tools/call` endpoint.
#[derive(Clone)]
pub struct InternalToolsHttpClient {
    http: reqwest::Client,
    base_url: String,
    control_token: Option<String>,
}

impl InternalToolsHttpClient {
    pub fn new(base_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            control_token,
        }
    }

    pub async fn call_tool(
        &self,
        ctx: &InternalToolTurnContext,
        tool_name: &str,
        args: &Value,
    ) -> Result<String, CoreError> {
        if botseat_core::library::is_forbidden_bot_delete_tool_name(tool_name) {
            return Err(CoreError::forbidden(
                "bot_delete_tool_forbidden",
                "Bots can only be deleted manually by the owner and cannot be deleted via bot tool calls",
            ));
        }

        let mut effective_args = args.clone();
        if tool_name == "CreateTodo"
            && let Some(uid) = ctx.user_message_id
            && let Some(obj) = effective_args.as_object_mut()
            && !obj.contains_key("ownerMessageId")
        {
            obj.insert("ownerMessageId".to_owned(), json!(uid.to_string()));
        }

        let url = format!("{}/api/internal/tools/call", self.base_url);
        let mut req = self.http.post(&url).json(&json!({
            "toolName": tool_name,
            "botId": ctx.bot_id,
            "runId": ctx.run_id,
            "channelId": ctx.channel_id,
            "userMessageId": ctx.user_message_id,
            "runOrigin": ctx.run_origin,
            "isSubagent": ctx.is_subagent,
            "subagentType": ctx.subagent_type,
            "isCoordinatedAssignedTurn": ctx.group_mode == Some(GroupMode::Coordinated),
            "projectId": ctx.project_id,
            "arguments": effective_args,
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }

        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "internal_tool_transport_error",
                format!("Failed calling internal tool '{tool_name}': {e}"),
            )
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();

        if !status.is_success() {
            let err_msg = serde_json::from_str::<Value>(&body_text)
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .or_else(|| v.get("error").and_then(|e| e.get("message")))
                        .or_else(|| v.get("result"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    if body_text.is_empty() {
                        format!("HTTP {}", status.as_u16())
                    } else {
                        body_text.clone()
                    }
                });
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_tool_args", err_msg),
                401 | 403 => CoreError::forbidden("tool_forbidden", err_msg),
                404 => CoreError::not_found("tool_target_not_found", err_msg),
                409 => CoreError::conflict("tool_conflict", err_msg),
                _ => CoreError::unavailable("internal_tool_http_error", err_msg),
            });
        }

        Ok(body_text)
    }

    /// Stream raw bytes from a server internal endpoint (e.g. `CopyToBox` downloadEndpoint)
    /// enforcing the 256 MiB transfer limit.
    pub async fn download_internal_bytes(
        &self,
        relative_path: &str,
    ) -> Result<(Vec<u8>, Option<String>), CoreError> {
        use futures_util::StreamExt;

        let path = if relative_path.starts_with('/') {
            relative_path.to_owned()
        } else {
            format!("/{relative_path}")
        };
        let url = format!("{}{path}", self.base_url);
        let mut req = self.http.get(&url);
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "file_transfer_download_failed",
                format!("Failed downloading staged transfer '{path}': {e}"),
            )
        })?;
        let status = resp.status();
        if !status.is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            return Err(CoreError::unavailable(
                "file_transfer_download_failed",
                format!(
                    "Staged transfer download failed (HTTP {}): {err_text}",
                    status.as_u16()
                ),
            ));
        }
        let sha_header = resp
            .headers()
            .get("x-botseat-sha256")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let mut out = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| {
                CoreError::unavailable(
                    "file_transfer_download_failed",
                    format!("Stream read error during CopyToBox download: {e}"),
                )
            })?;
            if (out.len() + bytes.len()) as u64
                > botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES
            {
                return Err(CoreError::validation(
                    "file_transfer_too_large",
                    "Staged file exceeds 256 MiB limit",
                ));
            }
            out.extend_from_slice(&bytes);
        }
        Ok((out, sha_header))
    }

    /// Read decrypted `process_secrets` (`ENV_NAME -> value`) for the active bot strictly in
    /// memory via `ReadProcessSecrets` for sandbox `Shell` env injection. Never log or persist
    /// the returned values.
    pub async fn read_process_secrets(
        &self,
        ctx: &InternalToolTurnContext,
    ) -> Result<BTreeMap<String, String>, CoreError> {
        let raw = self
            .call_tool(ctx, "ReadProcessSecrets", &json!({}))
            .await?;
        let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
            CoreError::unavailable(
                "process_secrets_invalid_response",
                "Invalid JSON from ReadProcessSecrets",
            )
        })?;
        let mut out = BTreeMap::new();
        if let Some(env_obj) = parsed.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(val) = v.as_str()
                    && let Ok(valid_name) = botseat_core::chat::validate_process_secret_name(k)
                {
                    out.insert(valid_name, val.to_owned());
                }
            }
        }
        Ok(out)
    }

    /// Resolve opaque `$BOTSEAT_CREDENTIAL_*` secure-fill references strictly in memory from
    /// `botseat-server` (`POST /api/internal/secure-fill/resolve`). Never logs or persists values.
    pub async fn resolve_secure_fill(
        &self,
        bot_id: Uuid,
        run_id: Option<Uuid>,
        references: &[String],
        consume: bool,
    ) -> Result<std::collections::HashMap<String, ResolvedSecureFillEntry>, CoreError> {
        let url = format!("{}/api/internal/secure-fill/resolve", self.base_url);
        let mut req = self.http.post(&url).json(&json!({
            "botId": bot_id,
            "runId": run_id,
            "references": references,
            "consume": consume,
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "secure_fill_transport_error",
                format!("Failed resolving secure-fill reference: {e}"),
            )
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(CoreError::forbidden(
                "credential_reference_expired",
                format!(
                    "Secure-fill reference resolution failed (HTTP {})",
                    status.as_u16()
                ),
            ));
        }
        let parsed: Value = serde_json::from_str(&body_text).map_err(|_| {
            CoreError::unavailable(
                "secure_fill_invalid_response",
                "Invalid JSON from secure-fill resolver",
            )
        })?;
        let mut out = std::collections::HashMap::new();
        if let Some(obj) = parsed.get("resolved").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Ok(entry) = serde_json::from_value::<ResolvedSecureFillEntry>(v.clone()) {
                    out.insert(k.clone(), entry);
                }
            }
        }
        Ok(out)
    }

    /// Purge any remaining turn/bot-scoped `SecureFillLease`s at turn end or cancellation.
    pub async fn purge_secure_fill(&self, bot_id: Uuid, run_id: Option<Uuid>) {
        let url = format!("{}/api/internal/secure-fill/purge", self.base_url);
        let mut req = self.http.post(&url).json(&json!({
            "botId": bot_id,
            "runId": run_id,
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let _ = req.send().await;
    }

    /// Stage and dispatch a `CopyFromBox` transfer directly over the server's 256 MiB binary
    /// streaming endpoint (`PUT /api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}`),
    /// bypassing the 10 MiB JSON RPC body limit on `/api/internal/tools/call`.
    pub async fn stage_copy_from_box(
        &self,
        ctx: &InternalToolTurnContext,
        machine_id: &str,
        host_path: &str,
        box_path: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, CoreError> {
        let byte_size = bytes.len() as u64;
        if byte_size > botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                "Box file exceeds 256 MiB transfer limit",
            ));
        }
        let init_text = self
            .call_tool(
                ctx,
                "CopyFromBox",
                &json!({
                    "machineId": machine_id,
                    "box_path": box_path,
                    "computer_path": host_path,
                    "byteSize": byte_size,
                    "initUpload": true,
                }),
            )
            .await?;
        let init_val: Value = serde_json::from_str(&init_text).map_err(|e| {
            CoreError::unavailable(
                "file_transfer_init_failed",
                format!("Invalid CopyFromBox init response JSON: {e}"),
            )
        })?;
        let transfer_id = init_val["result"]["transferId"]
            .as_str()
            .ok_or_else(|| {
                CoreError::unavailable(
                    "file_transfer_init_failed",
                    "Missing transferId in CopyFromBox init response",
                )
            })?
            .to_owned();
        let upload_ep = init_val["result"]["uploadEndpoint"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!("/api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}")
            });

        let put_url = format!("{}{upload_ep}", self.base_url);
        let mut put_req = self
            .http
            .put(&put_url)
            .header("content-type", "application/octet-stream")
            .body(bytes);
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            put_req = put_req.bearer_auth(tok);
        }
        let put_resp = put_req.send().await.map_err(|e| {
            CoreError::unavailable(
                "file_transfer_upload_failed",
                format!("Failed uploading CopyFromBox transfer stream: {e}"),
            )
        })?;
        let put_status = put_resp.status();
        let put_text = put_resp.text().await.unwrap_or_default();
        if !put_status.is_success() {
            return Err(match put_status.as_u16() {
                400 => CoreError::validation("invalid_tool_args", put_text),
                401 | 403 => CoreError::forbidden("file_transfer_not_allowed", put_text),
                409 => CoreError::conflict("machine_disconnected", put_text),
                413 => CoreError::validation("file_transfer_too_large", put_text),
                _ => CoreError::unavailable("file_transfer_upload_failed", put_text),
            });
        }
        let complete_val: Value = serde_json::from_str(&put_text).unwrap_or_else(|_| json!({}));
        Ok(json!({
            "ok": true,
            "result": {
                "transferId": transfer_id,
                "machineId": machine_id,
                "boxPath": box_path,
                "computerPath": host_path,
                "byteSize": complete_val.get("byteSize").and_then(Value::as_u64).unwrap_or(byte_size),
                "sha256": complete_val.get("sha256").and_then(Value::as_str).unwrap_or(""),
            }
        }))
    }

    /// Stream raw file bytes (up to 100 MiB) read from a sandbox or cloud computer directly to
    /// `POST /api/internal/channels/{channel_id}/deliver-file`.
    pub async fn deliver_channel_file(
        &self,
        ctx: &InternalToolTurnContext,
        file_name: &str,
        client_id: &str,
        text: Option<&str>,
        bytes: Vec<u8>,
    ) -> Result<String, CoreError> {
        let channel_id = ctx.channel_id.ok_or_else(|| {
            CoreError::unavailable(
                "send_to_user_not_bound",
                "SendToUser is not bound to a delivery channel in this turn",
            )
        })?;
        let max_bytes = botseat_core::sandbox::MAX_SANDBOX_CHAT_FILE_BYTES;
        if bytes.is_empty() {
            return Err(CoreError::validation(
                "invalid_document",
                "Cannot deliver an empty file",
            ));
        }
        if bytes.len() as u64 > max_bytes {
            return Err(CoreError::validation(
                "file_too_large",
                format!(
                    "File '{file_name}' ({} bytes) exceeds the {} MiB chat delivery limit",
                    bytes.len(),
                    max_bytes / (1024 * 1024)
                ),
            ));
        }
        let url = format!(
            "{}/api/internal/channels/{channel_id}/deliver-file",
            self.base_url
        );
        let bot_id_str = ctx.bot_id.to_string();
        let run_id_str = ctx.run_id.map(|id| id.to_string());
        let mut query: Vec<(&str, &str)> = vec![
            ("botId", bot_id_str.as_str()),
            ("fileName", file_name),
            ("clientId", client_id),
        ];
        if let Some(ref rid) = run_id_str {
            query.push(("runId", rid.as_str()));
        }
        if let Some(caption) = text.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("text", caption));
        }
        let mut req = self
            .http
            .post(&url)
            .query(&query)
            .header("content-type", "application/octet-stream")
            .body(bytes);
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "file_delivery_failed",
                format!("Failed delivering file '{file_name}' to server: {e}"),
            )
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_document", body_text),
                401 | 403 => CoreError::forbidden("file_delivery_forbidden", body_text),
                404 => CoreError::not_found("channel_not_found", body_text),
                413 => CoreError::validation("file_too_large", body_text),
                _ => CoreError::unavailable("file_delivery_failed", body_text),
            });
        }
        Ok(body_text)
    }

    /// Download raw bytes (up to 100 MiB) of an authorized channel attachment or bot library file
    /// from `GET /api/internal/channels/{channel_id}/attachments/{sha256}` so the worker can
    /// materialize it into the active sandbox or cloud computer workspace.
    pub async fn download_channel_attachment(
        &self,
        ctx: &InternalToolTurnContext,
        sha256: &str,
    ) -> Result<DownloadedChannelAttachment, CoreError> {
        let channel_id = ctx.channel_id.ok_or_else(|| {
            CoreError::unavailable(
                "channel_not_bound",
                "ReadChannelAttachment(saveToPath) requires an active channel",
            )
        })?;
        let sha = sha256.trim().to_ascii_lowercase();
        if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(CoreError::validation(
                "invalid_asset_sha256",
                "ReadChannelAttachment requires a valid 64-character hex assetSha256",
            ));
        }
        let url = format!(
            "{}/api/internal/channels/{channel_id}/attachments/{sha}",
            self.base_url
        );
        let bot_id_str = ctx.bot_id.to_string();
        let run_id_str = ctx.run_id.map(|id| id.to_string());
        let mut query: Vec<(&str, &str)> = vec![("botId", bot_id_str.as_str())];
        if let Some(ref rid) = run_id_str {
            query.push(("runId", rid.as_str()));
        }
        let mut req = self.http.get(&url).query(&query);
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "attachment_download_failed",
                format!("Failed downloading attachment '{sha}': {e}"),
            )
        })?;
        let status = resp.status();
        if !status.is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_asset_sha256", err_text),
                401 | 403 => CoreError::forbidden("attachment_access_denied", err_text),
                404 => CoreError::not_found("asset_not_found", err_text),
                413 => CoreError::validation("file_too_large", err_text),
                _ => CoreError::unavailable("attachment_download_failed", err_text),
            });
        }
        let mime_type = resp
            .headers()
            .get("x-asset-mime-type")
            .or_else(|| resp.headers().get(reqwest::header::CONTENT_TYPE))
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_owned();
        let file_name = resp
            .headers()
            .get("x-asset-file-name-b64")
            .and_then(|v| v.to_str().ok())
            .and_then(|b64| {
                use base64::Engine as _;
                base64::engine::general_purpose::STANDARD.decode(b64).ok()
            })
            .and_then(|raw| String::from_utf8(raw).ok());
        let bytes = resp.bytes().await.map_err(|e| {
            CoreError::unavailable(
                "attachment_download_failed",
                format!("Failed reading attachment response body: {e}"),
            )
        })?;
        let max_bytes = botseat_core::sandbox::MAX_SANDBOX_CHAT_FILE_BYTES;
        if bytes.len() as u64 > max_bytes {
            return Err(CoreError::validation(
                "file_too_large",
                format!(
                    "Attachment '{sha}' exceeds the {} MiB sandbox transfer limit",
                    max_bytes / (1024 * 1024)
                ),
            ));
        }
        let actual_sha = {
            use sha2::Digest as _;
            hex::encode(sha2::Sha256::digest(&bytes))
        };
        if !actual_sha.eq_ignore_ascii_case(&sha) {
            return Err(CoreError::unavailable(
                "attachment_sha256_mismatch",
                format!("Downloaded attachment SHA-256 mismatch: expected {sha}, got {actual_sha}"),
            ));
        }
        Ok(DownloadedChannelAttachment {
            sha256: sha,
            file_name,
            mime_type,
            bytes: bytes.to_vec(),
        })
    }

    fn build_connector_transfer_header(
        ctx: &InternalToolTurnContext,
        tool: &str,
        args: &Value,
    ) -> Result<String, CoreError> {
        use base64::Engine as _;
        let env = json!({
            "tool": tool,
            "botId": ctx.bot_id,
            "runId": ctx.run_id,
            "channelId": ctx.channel_id,
            "runOrigin": ctx.run_origin,
            "isSubagent": ctx.is_subagent,
            "subagentType": ctx.subagent_type,
            "arguments": args,
        });
        let raw = serde_json::to_vec(&env).map_err(|e| {
            CoreError::validation(
                "invalid_transfer_header",
                format!("Failed serializing transfer envelope: {e}"),
            )
        })?;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw))
    }

    /// Stream raw file bytes (up to `CONNECTOR_TRANSFER_MAX_BYTES`) from sandbox to
    /// `POST /api/internal/connector-transfer` for `UploadFile`.
    pub async fn upload_connector_file(
        &self,
        ctx: &InternalToolTurnContext,
        args: &Value,
        bytes: Vec<u8>,
    ) -> Result<String, CoreError> {
        let max_bytes = botseat_core::tool_contracts::CONNECTOR_TRANSFER_MAX_BYTES;
        if bytes.len() as u64 > max_bytes {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                format!(
                    "File ({} bytes) exceeds UploadFile limit of {} MiB",
                    bytes.len(),
                    max_bytes / (1024 * 1024)
                ),
            ));
        }
        let header_val = Self::build_connector_transfer_header(ctx, "UploadFile", args)?;
        let url = format!("{}/api/internal/connector-transfer", self.base_url);
        let mut req = self
            .http
            .post(&url)
            .header("content-type", "application/octet-stream")
            .header("x-botseat-transfer", header_val)
            .body(bytes);
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "connector_transfer_failed",
                format!("Failed uploading file via connector transfer: {e}"),
            )
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_tool_args", body_text),
                401 | 403 => CoreError::forbidden("tool_forbidden", body_text),
                404 => CoreError::not_found("tool_target_not_found", body_text),
                413 => CoreError::validation("file_transfer_too_large", body_text),
                _ => CoreError::unavailable("connector_transfer_failed", body_text),
            });
        }
        Ok(body_text)
    }

    /// Stream raw file bytes (up to `CONNECTOR_TRANSFER_MAX_BYTES`) from
    /// `POST /api/internal/connector-transfer` for `DownloadFile`.
    pub async fn download_connector_file(
        &self,
        ctx: &InternalToolTurnContext,
        args: &Value,
    ) -> Result<ConnectorDownloadResponse, CoreError> {
        use base64::Engine as _;
        use futures_util::StreamExt;

        let header_val = Self::build_connector_transfer_header(ctx, "DownloadFile", args)?;
        let url = format!("{}/api/internal/connector-transfer", self.base_url);
        let mut req = self
            .http
            .post(&url)
            .header("content-type", "application/octet-stream")
            .header("x-botseat-transfer", header_val);
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "connector_transfer_failed",
                format!("Failed downloading file via connector transfer: {e}"),
            )
        })?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if !status.is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_tool_args", err_text),
                401 | 403 => CoreError::forbidden("tool_forbidden", err_text),
                404 => CoreError::not_found("tool_target_not_found", err_text),
                413 => CoreError::validation("file_transfer_too_large", err_text),
                _ => CoreError::unavailable("connector_transfer_failed", err_text),
            });
        }
        if content_type.contains("application/json") {
            let body_text = resp.text().await.unwrap_or_default();
            return Ok(ConnectorDownloadResponse::OutcomeJson(body_text));
        }

        let meta_hdr = resp
            .headers()
            .get("x-botseat-transfer-result")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let metadata: Value = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(meta_hdr.trim())
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_else(|| json!({}));

        let max_bytes = botseat_core::tool_contracts::CONNECTOR_TRANSFER_MAX_BYTES;
        let mut out = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| {
                CoreError::unavailable(
                    "connector_transfer_failed",
                    format!("Stream read error during DownloadFile: {e}"),
                )
            })?;
            if (out.len() + bytes.len()) as u64 > max_bytes {
                return Err(CoreError::validation(
                    "file_transfer_too_large",
                    "Downloaded file exceeds 64 MiB transfer limit",
                ));
            }
            out.extend_from_slice(&bytes);
        }
        Ok(ConnectorDownloadResponse::Bytes {
            bytes: out,
            metadata,
        })
    }
}

/// Response from `POST /api/internal/connector-transfer` for `DownloadFile`.
#[derive(Debug, Clone)]
pub enum ConnectorDownloadResponse {
    Bytes { bytes: Vec<u8>, metadata: Value },
    OutcomeJson(String),
}

/// Verified raw attachment payload downloaded from `botseat-server` for materialization into a
/// sandbox or cloud computer workspace.
#[derive(Debug, Clone)]
pub struct DownloadedChannelAttachment {
    pub sha256: String,
    pub file_name: Option<String>,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dm_ctx() -> InternalToolTurnContext {
        InternalToolTurnContext {
            bot_id: Uuid::now_v7(),
            is_primary_bot: true,
            is_enterprise: false,
            run_id: Some(Uuid::now_v7()),
            channel_id: Some(Uuid::now_v7()),
            channel_kind: Some(ChannelKind::BotDm),
            group_mode: None,
            is_group_coordinator: false,
            run_origin: "user".to_owned(),
            is_subagent: false,
            subagent_type: None,
            is_silent_digest: false,
            user_message_id: None,
            project_id: None,
        }
    }

    #[test]
    fn delegation_chat_is_only_for_the_foreground_enterprise_primary_dm() {
        let has = |ctx: &InternalToolTurnContext| {
            build_internal_tool_plan(ctx)
                .all_tools()
                .iter()
                .any(|t| t.name == "PrepareEnterpriseDelegation")
        };
        let mut ctx = sample_dm_ctx();
        assert!(!has(&ctx));
        ctx.is_enterprise = true;
        assert!(has(&ctx));
        ctx.is_primary_bot = false;
        assert!(!has(&ctx));
        ctx.is_primary_bot = true;
        ctx.is_subagent = true;
        assert!(!has(&ctx));
        ctx.is_subagent = false;
        ctx.run_origin = "routine".into();
        assert!(!has(&ctx));
        ctx.run_origin = "user".into();
        ctx.channel_kind = Some(ChannelKind::Group);
        assert!(!has(&ctx));
    }

    #[test]
    fn static_three_tier_plan_exposes_tier1_direct_tier2_preloaded_and_tier3_catalog() {
        let plan = build_internal_tool_plan(&sample_dm_ctx());

        // Tier 1 direct internal tools include UpdateRoutine, UpdateSkill, UpdateMemory, RecallMemory
        let direct_names: Vec<&str> = plan.direct_tools.iter().map(|t| t.name.as_str()).collect();
        for required in [
            "ReactToMessage",
            "ReadChannelAttachment",
            "RecallMemory",
            "UpdateMemory",
            "UpdateRoutine",
            "UpdateSkill",
        ] {
            assert!(
                direct_names.contains(&required),
                "Tier 1 direct tools must contain {required}"
            );
        }

        // UpdateRoutine schema has full 8 actions from embedded single source of truth
        let ur = plan
            .direct_tools
            .iter()
            .find(|t| t.name == "UpdateRoutine")
            .unwrap();
        let actions = ur.parameters["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        for act in [
            "create", "get", "list", "update", "pause", "resume", "run", "delete",
        ] {
            assert!(actions.iter().any(|v| v.as_str() == Some(act)));
        }

        // Tier 2 preloaded tools include ReadSkill and CreateOutcome
        let t2: Vec<&str> = plan
            .tier2_preloaded
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        for req_t2 in [
            "CreateOutcome",
            "ReadSkill",
            "RequestUserForm",
            "SendToAgent",
            "StopSubagent",
            "Task",
            "TodoWrite",
        ] {
            assert!(t2.contains(&req_t2), "Tier 2 must preload {req_t2}");
        }

        // Catalog renders compact namespace index + preloaded schemas with zero legacy names
        let catalog = render_dynamic_tool_catalog(&plan, true, &[]);
        assert!(catalog.contains("<dynamic_tool_catalog>"));
        assert!(catalog.contains("<preloaded_tool_schemas>"));
        assert!(catalog.contains("name=\"browser\""));
        assert!(catalog.contains("name=\"desktop\""));
        assert!(!catalog.contains("DiscoverTools"));
        assert!(!catalog.contains("GetDynamicTools"));
        assert!(!catalog.contains("CallDynamicTool"));

        // Guidance uses FindTools/CallTool and platform prompt sections
        let guidance = render_platform_tool_guidance(&sample_dm_ctx(), true, true);
        assert!(guidance.contains("## Routines"));
        assert!(guidance.contains("## Skills"));
        assert!(guidance.contains("FindTools"));
        assert!(guidance.contains("CallTool"));
        assert!(!guidance.contains("DiscoverTools"));
        assert!(!guidance.contains("## Enterprise Templates"));

        // Enterprise context unlocks enterprise namespace & prompt section
        let mut ent_ctx = sample_dm_ctx();
        ent_ctx.is_enterprise = true;
        let ent_plan = build_internal_tool_plan(&ent_ctx);
        assert!(
            ent_plan
                .lazy_categories
                .iter()
                .any(|c| c.id == "enterprise")
        );
        assert!(
            render_platform_tool_guidance(&ent_ctx, false, true)
                .contains("## Enterprise Templates")
        );

        // Non-primary bot never receives CreateAgent or GetTokenUsage
        let mut secondary = sample_dm_ctx();
        secondary.is_primary_bot = false;
        let sec_all = build_internal_tool_descriptors(&secondary);
        assert!(!sec_all.iter().any(|t| t.name == "CreateAgent"));
        assert!(!sec_all.iter().any(|t| t.name == "GetTokenUsage"));
        assert!(
            sec_all
                .iter()
                .all(|t| !botseat_core::library::is_forbidden_bot_delete_tool_name(&t.name))
        );
    }

    #[test]
    fn cross_instance_tools_require_an_enterprise_primary() {
        let mut ctx = sample_dm_ctx();
        for (enterprise, primary, subagent, expected) in [
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            ctx.is_enterprise = enterprise;
            ctx.is_primary_bot = primary;
            ctx.is_subagent = subagent;
            let tools = build_internal_tool_descriptors(&ctx);
            for name in [
                "ListProjectSeats",
                "ReadProjectMessage",
                "SendProjectMessage",
                "AssignProjectTask",
                "ReportProjectProgress",
                "SubmitProjectDeliverable",
                "ReviewProjectDeliverable",
            ] {
                assert_eq!(tools.iter().any(|t| t.name == name), expected, "{name}");
            }
        }
    }

    #[test]
    fn subagent_and_silent_digest_strip_parent_only_tools() {
        let mut sub_ctx = sample_dm_ctx();
        sub_ctx.is_subagent = true;
        sub_ctx.subagent_type = Some("executor".to_owned());
        let sub_tools = build_internal_tool_descriptors(&sub_ctx);
        assert!(!sub_tools.iter().any(|t| t.name == "CreateAgent"));
        assert!(!sub_tools.iter().any(|t| t.name == "GetTokenUsage"));
        assert!(!sub_tools.iter().any(|t| t.name == "UpdateProfile"));
        assert!(sub_tools.iter().any(|t| t.name == "RecallMemory"));
        assert!(sub_tools.iter().any(|t| t.name == "ReadSkill"));

        let mut zero_ctx = sub_ctx.clone();
        zero_ctx.subagent_type = Some("videoReview".to_owned());
        assert!(build_internal_tool_descriptors(&zero_ctx).is_empty());

        let mut digest_ctx = sample_dm_ctx();
        digest_ctx.is_silent_digest = true;
        let digest_tools = build_internal_tool_descriptors(&digest_ctx);
        assert_eq!(digest_tools.len(), 2);
    }

    #[test]
    fn computer_use_subagent_exposes_tier3_credential_tools_while_others_and_routines_stay_blocked()
    {
        let cred_tools = [
            "GetCredentialProviderStatus",
            "ListCredentials",
            "RequestCredentialReadApproval",
            "ReadCredential",
        ];

        // computerUse subagent receives the 4 credential tools ONLY in Tier 3 `builtin` lazy category
        let mut cu_ctx = sample_dm_ctx();
        cu_ctx.is_subagent = true;
        cu_ctx.subagent_type = Some("computerUse".to_owned());
        let cu_plan = build_internal_tool_plan(&cu_ctx);
        for name in cred_tools {
            assert!(
                !cu_plan.direct_tools.iter().any(|t| t.name == name),
                "{name} must NOT be promoted into top-level direct_tools for computerUse"
            );
        }
        let builtin_cat = cu_plan
            .lazy_categories
            .iter()
            .find(|c| c.id == "builtin")
            .expect("computerUse subagent must have Tier 3 builtin lazy category");
        for name in cred_tools {
            assert!(
                builtin_cat.tools.iter().any(|t| t.name == name),
                "computerUse Tier 3 builtin category must expose {name}"
            );
        }

        // All other subagent types MUST NOT receive credential tools
        for other_sub in ["executor", "knowledgeWork", "videoReview", "watchVideo"] {
            let mut ctx = sample_dm_ctx();
            ctx.is_subagent = true;
            ctx.subagent_type = Some(other_sub.to_owned());
            let all = build_internal_tool_descriptors(&ctx);
            for name in cred_tools {
                assert!(
                    !all.iter().any(|t| t.name == name),
                    "subagent '{other_sub}' must NOT receive {name}"
                );
            }
        }

        // Background automation / routine origins MUST NOT receive credential tools
        for origin in ["routine", "automation", "curation", "voice_digest_silent"] {
            let mut ctx = sample_dm_ctx();
            ctx.run_origin = origin.to_owned();
            let all = build_internal_tool_descriptors(&ctx);
            for name in cred_tools {
                assert!(
                    !all.iter().any(|t| t.name == name),
                    "origin '{origin}' must NOT receive {name}"
                );
            }
        }
    }
}

#[cfg(test)]
mod os_sandbox_prompt_tests {
    use super::*;

    #[test]
    fn os_sandbox_capabilities_omit_browser_and_desktop_from_layer0_and_layer1() {
        let ctx = InternalToolTurnContext {
            bot_id: uuid::Uuid::now_v7(),
            is_primary_bot: true,
            is_enterprise: false,
            run_id: Some(uuid::Uuid::now_v7()),
            channel_id: Some(uuid::Uuid::now_v7()),
            channel_kind: Some(ChannelKind::BotDm),
            group_mode: None,
            is_group_coordinator: false,
            run_origin: "user".to_owned(),
            is_subagent: false,
            subagent_type: None,
            is_silent_digest: false,
            user_message_id: None,
            project_id: None,
        };
        let frozen = ctx.to_frozen_tool_plan_with_caps(true, false, false, true);
        assert!(frozen.has_sandbox);
        assert!(!frozen.supports_browser);
        assert!(!frozen.supports_screen);

        let plan = build_internal_tool_plan_with_frozen(&ctx, Some(&frozen));
        let catalog = render_dynamic_tool_catalog_with_caps(
            &plan,
            frozen.has_sandbox,
            frozen.supports_browser,
            frozen.supports_screen,
            &[],
        );
        assert!(catalog.contains("name=\"sandbox\""));
        assert!(!catalog.contains("name=\"browser\""));
        assert!(!catalog.contains("name=\"desktop\""));

        let guidance = render_platform_tool_guidance_with_caps(
            &ctx,
            frozen.has_sandbox,
            frozen.supports_browser,
            frozen.supports_screen,
            frozen.has_web_search,
        );
        assert!(guidance.contains("Local OS sandbox"));
        assert!(guidance.contains("sourcePath='/workspace/...'"));
        assert!(guidance.contains("Never use `desktop_job`"));
        assert!(guidance.contains("saveToPath='/workspace/...'"));
        assert!(!guidance.contains("FindTools(\"browser\")"));
        assert!(!guidance.contains("FindTools(\"desktop\")"));

        let headless_guidance =
            render_platform_tool_guidance_with_caps(&ctx, false, false, false, true);
        assert!(
            headless_guidance.contains("without a sandbox, use `SendToUser(type='desktop_job')`")
        );
        assert!(!headless_guidance.contains("sourcePath="));
    }

    #[test]
    fn spec004_3_tools_expose_conditionally_in_tier3_and_render_namespace_instructions() {
        let ctx = InternalToolTurnContext {
            bot_id: Uuid::nil(),
            is_primary_bot: true,
            is_enterprise: false,
            run_id: None,
            channel_id: Some(Uuid::nil()),
            channel_kind: Some(ChannelKind::BotDm),
            group_mode: None,
            is_group_coordinator: false,
            run_origin: "user".to_owned(),
            is_subagent: false,
            subagent_type: None,
            is_silent_digest: false,
            user_message_id: None,
            project_id: None,
        };
        let no_transfer_frozen = ctx.to_frozen_tool_plan_with_task_config_and_transfers(
            true,
            false,
            false,
            false,
            &TaskConfiguration::default(),
            false,
            false,
        );
        let plan_none = build_internal_tool_plan_with_frozen(&ctx, Some(&no_transfer_frozen));
        let names_none: BTreeSet<String> =
            plan_none.all_tools().into_iter().map(|t| t.name).collect();
        for always_builtin in [
            "UninstallMcpServer",
            "RenameMcpAccount",
            "RemoveMcpAccount",
            "SetMcpInstructions",
            "RemapUserFormTargets",
        ] {
            assert!(
                names_none.contains(always_builtin),
                "Tier 3 builtin must expose '{always_builtin}'"
            );
            assert!(
                !plan_none
                    .direct_tools
                    .iter()
                    .any(|t| t.name == always_builtin),
                "'{always_builtin}' must stay in Tier 3, never Tier 1 direct_tools"
            );
        }
        assert!(!names_none.contains("UploadFile"));
        assert!(!names_none.contains("DownloadFile"));

        // With read-only file transfer capability -> only DownloadFile exposed
        let ro_frozen = ctx.to_frozen_tool_plan_with_task_config_and_transfers(
            true,
            false,
            false,
            false,
            &TaskConfiguration::default(),
            false,
            true,
        );
        let plan_ro = build_internal_tool_plan_with_frozen(&ctx, Some(&ro_frozen));
        let names_ro: BTreeSet<String> = plan_ro.all_tools().into_iter().map(|t| t.name).collect();
        assert!(!names_ro.contains("UploadFile"));
        assert!(names_ro.contains("DownloadFile"));

        // With read+write file transfer capability -> both exposed in Tier 3 builtin
        let rw_frozen = ctx.to_frozen_tool_plan_with_task_config_and_transfers(
            true,
            false,
            false,
            false,
            &TaskConfiguration::default(),
            true,
            true,
        );
        let plan_rw = build_internal_tool_plan_with_frozen(&ctx, Some(&rw_frozen));
        let names_rw: BTreeSet<String> = plan_rw.all_tools().into_iter().map(|t| t.name).collect();
        assert!(names_rw.contains("UploadFile"));
        assert!(names_rw.contains("DownloadFile"));
        assert!(!plan_rw.direct_tools.iter().any(|t| t.name == "UploadFile"));
        assert!(
            !plan_rw
                .direct_tools
                .iter()
                .any(|t| t.name == "DownloadFile")
        );

        // Spec 005.3 disabled tools filter still removes any of the 7 tools cleanly
        let disabled_cfg = TaskConfiguration {
            disabled_tool_identifiers: Some(vec![
                "SET_MCP_INSTRUCTIONS".to_owned(),
                "UPLOAD_FILE".to_owned(),
            ]),
            ..Default::default()
        };
        let disabled_frozen = ctx.to_frozen_tool_plan_with_task_config_and_transfers(
            true,
            false,
            false,
            false,
            &disabled_cfg,
            true,
            true,
        );
        let plan_disabled = build_internal_tool_plan_with_frozen(&ctx, Some(&disabled_frozen));
        let names_disabled: BTreeSet<String> = plan_disabled
            .all_tools()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(!names_disabled.contains("SetMcpInstructions"));
        assert!(!names_disabled.contains("UploadFile"));
        assert!(names_disabled.contains("DownloadFile"));

        // Catalog renders per-server custom instructions as `namespaceUseInstructions`
        let catalog = render_dynamic_tool_catalog(
            &plan_rw,
            true,
            &[CatalogNamespaceSummary {
                name: "mcp:slack".to_owned(),
                source: "mcp".to_owned(),
                status: "ready".to_owned(),
                status_message: None,
                instructions: Some("Always reply in threads & keep concise.".to_owned()),
                tools: vec!["mcp:slack:post_message".to_owned()],
            }],
        );
        assert!(
            catalog.contains(
                "namespaceUseInstructions=\"Always reply in threads &amp; keep concise.\""
            )
        );

        // Subagent exposure: Executor/KnowledgeWork get Tier 3 UploadFile/DownloadFile when frozen,
        // while ComputerUse and zero-tool subagents NEVER receive them.
        for (sub_type, expect_upload, expect_download) in [
            ("executor", true, true),
            ("knowledgeWork", true, true),
            ("computerUse", false, false),
            ("videoReview", false, false),
        ] {
            let sub_ctx = InternalToolTurnContext {
                is_subagent: true,
                subagent_type: Some(sub_type.to_owned()),
                run_origin: "subagent".to_owned(),
                ..ctx.clone()
            };
            let sub_frozen = sub_ctx.to_frozen_tool_plan_with_task_config_and_transfers(
                true,
                false,
                false,
                false,
                &TaskConfiguration::default(),
                true,
                true,
            );
            let sub_plan = build_internal_tool_plan_with_frozen(&sub_ctx, Some(&sub_frozen));
            let sub_names: BTreeSet<String> =
                sub_plan.all_tools().into_iter().map(|t| t.name).collect();
            assert_eq!(
                sub_names.contains("UploadFile"),
                expect_upload,
                "subagent '{sub_type}' UploadFile mismatch"
            );
            assert_eq!(
                sub_names.contains("DownloadFile"),
                expect_download,
                "subagent '{sub_type}' DownloadFile mismatch"
            );
            assert!(
                !sub_plan
                    .direct_tools
                    .iter()
                    .any(|t| t.name == "UploadFile" || t.name == "DownloadFile"),
                "subagent '{sub_type}' must never put UploadFile/DownloadFile in Tier 1 direct_tools"
            );
        }
    }

    #[test]
    fn rich_markdown_guidance_requires_title_for_html_preview() {
        let with_html = rich_markdown_guidance(true);
        assert!(with_html.contains("```html-preview title=\"<concise title>\""));
        assert!(with_html.contains("MUST always provide a concise, descriptive `title=\"...\"`"));

        let without_html = rich_markdown_guidance(false);
        assert!(!without_html.contains("html-preview"));
    }

    #[test]
    fn routine_credential_grants_tool_plan_exposes_only_list_and_read_in_tier3() {
        let base_ctx = |origin: &str| InternalToolTurnContext {
            bot_id: Uuid::now_v7(),
            is_primary_bot: true,
            is_enterprise: false,
            run_id: Some(Uuid::now_v7()),
            channel_id: Some(Uuid::now_v7()),
            channel_kind: Some(ChannelKind::BotDm),
            group_mode: None,
            is_group_coordinator: false,
            run_origin: origin.to_owned(),
            is_subagent: false,
            subagent_type: None,
            is_silent_digest: false,
            user_message_id: None,
            project_id: None,
        };
        let routine_ctx = base_ctx("routine");

        // 1. Without pre-authorized routine grants: all 4 credential tools stay hidden
        let plan_none =
            build_internal_tool_plan_with_frozen_and_routine_grants(&routine_ctx, None, false);
        let names_none: BTreeSet<String> =
            plan_none.all_tools().into_iter().map(|t| t.name).collect();
        for tool in [
            "GetCredentialProviderStatus",
            "ListCredentials",
            "RequestCredentialReadApproval",
            "ReadCredential",
        ] {
            assert!(
                !names_none.contains(tool),
                "routine without grants must hide {tool}"
            );
        }

        // 2. With pre-authorized routine grants: ONLY ListCredentials & ReadCredential in Tier 3 builtin,
        //    Tier 1 direct_tools stays 100% identical (prefix stability invariant)
        let plan_granted =
            build_internal_tool_plan_with_frozen_and_routine_grants(&routine_ctx, None, true);
        assert_eq!(
            plan_none.direct_tools, plan_granted.direct_tools,
            "routine credential grants must NEVER alter top-level Tier 1 direct_tools"
        );
        let names_granted: BTreeSet<String> = plan_granted
            .all_tools()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(names_granted.contains("ListCredentials"));
        assert!(names_granted.contains("ReadCredential"));
        assert!(!names_granted.contains("RequestCredentialReadApproval"));
        assert!(!names_granted.contains("GetCredentialProviderStatus"));
        assert!(
            !plan_granted
                .direct_tools
                .iter()
                .any(|t| t.name == "ListCredentials" || t.name == "ReadCredential")
        );

        // 3. Non-routine background origin (`curation`) MUST still hide all 4 even if flag is true
        let curation_ctx = base_ctx("curation");
        let plan_curation =
            build_internal_tool_plan_with_frozen_and_routine_grants(&curation_ctx, None, true);
        let names_curation: BTreeSet<String> = plan_curation
            .all_tools()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(!names_curation.contains("ListCredentials"));
        assert!(!names_curation.contains("ReadCredential"));
    }
}
