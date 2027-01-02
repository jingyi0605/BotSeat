//! Single-source-of-truth static tool contracts, platform system prompt sections,
//! managed skills catalog, Tier 1/2/3 tool stratification, reconstructible `FrozenToolPlan`,
//! and deterministic Prompt Cache fingerprints.
//!
//! Zero IO / zero network / zero `HashMap` iteration ordering: every collection uses `BTreeMap`
//! or deterministically sorted `Vec` so serialized prompts and tool arrays stay byte-stable.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

const TOOL_CONTRACTS_JSON: &str = include_str!("../assets/tool_contracts.json");
const PLATFORM_PROMPT_JSON: &str = include_str!("../assets/platform_prompt.json");
const MANAGED_SKILLS_JSON: &str = include_str!("../assets/managed_skills.json");

/// Tier placement of a built-in tool in the static three-tier architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolTier {
    /// Always exposed directly in the immutable top-level `tools` array.
    Tier1Direct,
    /// Full schema preloaded inside frozen Layer 1 `<preloaded_tool_schemas>`; 0-hop via `CallTool`.
    Tier2Preloaded,
    /// Listed by name only in `<dynamic_tool_catalog>`; schema fetched via `FindTools` on demand.
    Tier3Dynamic,
}

/// Implementation status in the authoritative parity matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolParityStatus {
    Implemented,
    NotApplicable,
}

/// Static tool contract loaded from `assets/tool_contracts.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticToolContract {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolContractsBundle {
    pub schema_version: String,
    pub revision: String,
    pub tools: BTreeMap<String, StaticToolContract>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformPromptSection {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub enterprise_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformPromptBundle {
    pub schema_version: String,
    pub revision: String,
    pub sections: Vec<PlatformPromptSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSkillRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSkillsBundle {
    pub schema_version: String,
    pub revision: String,
    pub skills: Vec<ManagedSkillRecord>,
}

/// Reconstructible tool plan frozen into `context_sessions.prompt_snapshot.prefixFreeze`
/// so transient capability fluctuations (e.g. temporary sandbox disconnect) never mutate
/// Layer 0 top-level `tools` mid-epoch.
fn default_true_cap() -> bool {
    true
}

/// Hard raw-byte cap for `UploadFile` / `DownloadFile` connector file transfers (64 MiB).
pub const CONNECTOR_TRANSFER_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Deterministic frozen tool plan persisted per Compaction Epoch so top-level `tools` and
/// Layer 0/1 prompts stay byte-identical across turns (`Spec 004.2`, `Spec 007.2`, `Spec 005.3`, `Spec 004.3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenToolPlan {
    pub has_sandbox: bool,
    #[serde(default = "default_true_cap")]
    pub supports_browser: bool,
    #[serde(default = "default_true_cap")]
    pub supports_screen: bool,
    pub has_web_search: bool,
    pub has_channel: bool,
    pub is_primary_bot: bool,
    pub is_group: bool,
    pub is_coordinated_group: bool,
    pub is_group_coordinator: bool,
    pub is_enterprise: bool,
    #[serde(default = "default_true_cap")]
    pub graphical_available: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_tool_identifiers: BTreeSet<String>,
    /// True when the bot has at least one authorized `ready` file-transfer connection supporting upload.
    #[serde(default)]
    pub has_file_upload: bool,
    /// True when the bot has at least one authorized `ready` file-transfer connection supporting download.
    #[serde(default)]
    pub has_file_download: bool,
    #[serde(default)]
    pub has_messages: bool,
}

/// Authoritative Tier 1 direct tool names (excluding conditional sandbox/search/channel guards).
pub const TIER1_CORE_DIRECT_TOOLS: &[&str] = &[
    "CallTool",
    "FindTools",
    "ListDir",
    "ReactToMessage",
    "ReadChannelAttachment",
    "ReadFile",
    "RecallMemory",
    "SendToUser",
    "Shell",
    "UpdateMemory",
    "UpdateRoutine",
    "UpdateSkill",
    "WebFetch",
    "WebSearch",
    "WriteFile",
];

/// Authoritative Tier 2 preloaded tool names (`builtin` namespace, 0-hop via `CallTool`).
pub const TIER2_PRELOADED_TOOLS: &[&str] = &[
    "CreateOutcome",
    "ReadSkill",
    "RequestUserForm",
    "SendToAgent",
    "StopSubagent",
    "Task",
    "TodoWrite",
];

/// Read-only tools safe to execute concurrently within a multi-call batch.
pub const READ_ONLY_SAFE_TOOLS: &[&str] = &[
    "ChatItems",
    "CheckIMessagePermissions",
    "CheckSubagent",
    "FetchIMessageAttachment",
    "FindContacts",
    "FindIMessageChats",
    "FindTools",
    "GetCredentialProviderStatus",
    "GetEnterpriseTemplate",
    "GetMcpServerStatus",
    "GetPlugin",
    "GetPluginStats",
    "GetTokenUsage",
    "GetUserLocation",
    "IMessageActivity",
    "ListAgents",
    "ListProjectSeats",
    "ReadProjectMessage",
    "ListCredentials",
    "ListDir",
    "ListGroupTasks",
    "ListMachines",
    "ListMemory",
    "ListSections",
    "ProjectSpaceListKnowledge",
    "ProjectSpaceListSeats",
    "ProjectSpaceReadKnowledge",
    "QueryOutcomes",
    "ReadAgentActivity",
    "ReadChannelAttachment",
    "ReadFile",
    "ReadSkill",
    "ReadTranscript",
    "RecallMemory",
    "Screenshot",
    "SearchEnterpriseTemplates",
    "SearchIMessages",
    "SearchPlugins",
    "WebFetch",
    "WebSearch",
    "browser_console_messages",
    "browser_find",
    "browser_snapshot",
    "browser_take_screenshot",
];

/// Return true if an unwrapped tool name (with optional action argument) is strictly read-only
/// and safe for concurrent batch execution.
pub fn is_strictly_read_only_tool(tool_name: &str, args: &Value) -> bool {
    if tool_name == "UpdateRoutine" {
        return matches!(
            args.get("action").and_then(Value::as_str),
            Some("get" | "list")
        );
    }
    if tool_name == "UpdateAvatar" {
        return matches!(args.get("action").and_then(Value::as_str), Some("inspect"));
    }
    if tool_name == "ReadChannelAttachment" {
        let writes_file = args
            .get("saveToPath")
            .or_else(|| args.get("save_to_path"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        return !writes_file;
    }
    if tool_name == "ProjectSpaceReadKnowledge" {
        let saves_to_workspace = args
            .get("saveToWorkspace")
            .or_else(|| args.get("save_to_workspace"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return !saves_to_workspace;
    }
    READ_ONLY_SAFE_TOOLS.contains(&tool_name)
}

/// Deterministic SHA-256 prefix fingerprint (first 16 hex chars) of any JSON-serializable value.
pub fn sha256_short_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let full = hex::encode(hasher.finalize());
    full[..16].to_owned()
}

/// Recursively canonicalize any JSON value so object keys are deterministically sorted (`BTreeMap`).
pub fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_json(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

pub fn canonical_json_string(value: &Value) -> String {
    serde_json::to_string(&canonicalize_json(value)).unwrap_or_default()
}

/// Fingerprint of an actual outbound LLM request prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptFingerprint {
    pub tools_sha: String,
    pub system_sha: String,
    pub frozen_prefix_sha: String,
    pub compaction_epoch: i32,
}

impl PromptFingerprint {
    pub fn compute(
        tools_json: &Value,
        system_prompt: &str,
        frozen_user_info: &str,
        compaction_epoch: i32,
    ) -> Self {
        let canonical_tools = canonical_json_string(tools_json);
        let tools_sha = sha256_short_hex(&canonical_tools);
        let system_sha = sha256_short_hex(system_prompt);
        let combined = format!("{canonical_tools}\n---\n{system_prompt}\n---\n{frozen_user_info}");
        let frozen_prefix_sha = sha256_short_hex(&combined);
        Self {
            tools_sha,
            system_sha,
            frozen_prefix_sha,
            compaction_epoch,
        }
    }
}

/// Registry holding the parsed static assets compiled into `botseat-core`.
pub struct ToolContractRegistry {
    contracts: ToolContractsBundle,
    platform_prompt: PlatformPromptBundle,
    managed_skills: ManagedSkillsBundle,
    managed_skills_by_id: BTreeMap<String, usize>,
}

static REGISTRY: OnceLock<ToolContractRegistry> = OnceLock::new();

impl ToolContractRegistry {
    pub fn global() -> &'static Self {
        REGISTRY.get_or_init(|| {
            let contracts: ToolContractsBundle = serde_json::from_str(TOOL_CONTRACTS_JSON)
                .expect("embedded assets/tool_contracts.json must be valid JSON");
            let platform_prompt: PlatformPromptBundle = serde_json::from_str(PLATFORM_PROMPT_JSON)
                .expect("embedded assets/platform_prompt.json must be valid JSON");
            let managed_skills: ManagedSkillsBundle = serde_json::from_str(MANAGED_SKILLS_JSON)
                .expect("embedded assets/managed_skills.json must be valid JSON");

            let mut managed_skills_by_id = BTreeMap::new();
            for (idx, skill) in managed_skills.skills.iter().enumerate() {
                managed_skills_by_id.insert(skill.id.clone(), idx);
            }
            Self {
                contracts,
                platform_prompt,
                managed_skills,
                managed_skills_by_id,
            }
        })
    }

    pub fn contract(&self, name: &str) -> Option<&StaticToolContract> {
        self.contracts.tools.get(name)
    }

    pub fn all_contracts(&self) -> &BTreeMap<String, StaticToolContract> {
        &self.contracts.tools
    }

    pub fn revision(&self) -> &str {
        &self.contracts.revision
    }

    pub fn platform_sections(&self) -> &[PlatformPromptSection] {
        &self.platform_prompt.sections
    }

    /// Render the Layer 0 global static platform system prompt in deterministic section order.
    pub fn render_platform_system_prompt(
        &self,
        is_enterprise: bool,
        is_automation: bool,
    ) -> String {
        let automation_omitted: BTreeSet<&str> = [
            "files-and-visuals",
            "native-outcome-records",
            "delegating-and-multitasking",
        ]
        .into_iter()
        .collect();

        let mut parts = Vec::new();
        for section in &self.platform_prompt.sections {
            if section.enterprise_only && !is_enterprise {
                continue;
            }
            if is_automation && automation_omitted.contains(section.id.as_str()) {
                continue;
            }
            if !section.text.trim().is_empty() {
                parts.push(section.text.as_str());
            }
        }
        parts.join("\n\n")
    }

    pub fn managed_skills(&self) -> &[ManagedSkillRecord] {
        &self.managed_skills.skills
    }

    pub fn managed_skill(&self, slug_or_id: &str) -> Option<&ManagedSkillRecord> {
        let needle = slug_or_id.trim();
        if let Some(&idx) = self.managed_skills_by_id.get(needle) {
            return self.managed_skills.skills.get(idx);
        }
        let lower = needle.to_lowercase();
        self.managed_skills
            .skills
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&lower) || s.name.eq_ignore_ascii_case(&lower))
    }

    /// Return the static tier for a built-in tool name.
    pub fn tier_for(name: &str) -> ToolTier {
        if TIER1_CORE_DIRECT_TOOLS.contains(&name) {
            ToolTier::Tier1Direct
        } else if TIER2_PRELOADED_TOOLS.contains(&name) {
            ToolTier::Tier2Preloaded
        } else {
            ToolTier::Tier3Dynamic
        }
    }
}

/// Legacy or intentionally unsupported tool names that must return an explicit `tool_unsupported`
/// response rather than falling through to 404 or sandbox errors.
///
/// The 8 `FP-093`/`FP-094` macOS Messages & Contacts tools (`FindIMessageChats`, `ChatItems`,
/// `SearchIMessages`, `IMessageActivity`, `FetchIMessageAttachment`, `CheckIMessagePermissions`,
/// `FindContacts`, `SendIMessage`) are routed end to end in `Spec 013.2` and removed from here.
pub const DEFERRED_UNSUPPORTED_TOOLS: &[&str] = &["ReadIMessages"];

/// Return true if `tool_name` is one of the deferred built-in tools (`FP-093`/`FP-094`).
///
/// Only the exact bare name matches; a `ns:tool` string is not rewritten. Callers pass the tool
/// name as the model wrote it, so an MCP tool that happens to share one of these names is blocked
/// too: these names are reserved platform contracts.
pub fn is_deferred_unsupported_tool(tool_name: &str) -> bool {
    DEFERRED_UNSUPPORTED_TOOLS.contains(&tool_name.trim())
}

/// Authoritative list of all built-in tools implemented in `botseat-rs` (for static parity checks).
pub const IMPLEMENTED_BUILTIN_TOOLS: &[&str] = &[
    // Tier 1
    "CallTool",
    "FindTools",
    "ListDir",
    "ReactToMessage",
    "ReadChannelAttachment",
    "ReadFile",
    "RecallMemory",
    "SendToUser",
    "Shell",
    "UpdateMemory",
    "UpdateRoutine",
    "UpdateSkill",
    "WebFetch",
    "WebSearch",
    "WriteFile",
    // Tier 2
    "CreateOutcome",
    "ReadSkill",
    "RequestUserForm",
    "SendToAgent",
    "StopSubagent",
    "Task",
    "TodoWrite",
    // Tier 3 builtin
    "AddMcpServer",
    "AuthenticateMcpServer",
    "ChatItems",
    "CheckIMessagePermissions",
    "CheckSubagent",
    "CloseOutcome",
    "CopyFromBox",
    "CopyToBox",
    "CreateAgent",
    "CreateBotShareJson",
    "CreateChannel",
    "CreateTodo",
    "DisconnectChannel",
    "DownloadFile",
    "DraftExternalMessage",
    "FetchIMessageAttachment",
    "FindContacts",
    "FindIMessageChats",
    "GetCredentialProviderStatus",
    "GetMcpServerStatus",
    "GetPlugin",
    "GetPluginStats",
    "GetTokenUsage",
    "GetUserLocation",
    "HostScreen",
    "IMessageActivity",
    "InstallPlugin",
    "ListAgents",
    "ListCredentials",
    "ListMachines",
    "ListMemory",
    "ListSections",
    "MessageSubagent",
    "QueryOutcomes",
    "ReadAgentActivity",
    "ReadCredential",
    "ReadTranscript",
    "RemapUserFormTargets",
    "RemoveMcpAccount",
    "RenameMcpAccount",
    "RequestCookieOriginApproval",
    "RequestCredentialReadApproval",
    "RequestRoutineWebhookSecret",
    "RestartMcpServers",
    "RetireMemory",
    "SearchIMessages",
    "SearchPlugins",
    "SendIMessage",
    "SetMcpInstructions",
    "SuggestTodo",
    "TrackOutcome",
    "UninstallMcpServer",
    "UninstallPlugin",
    "UpdateAgent",
    "UpdateAvatar",
    "UpdateChannel",
    "UpdateComputerNetworkPolicy",
    "UpdateOutcome",
    "UpdateProfile",
    "UploadFile",
    "WakeParent",
    "request_box_help",
    // Tier 3 group_ops
    "ClaimGroupTask",
    "CreateGroupTask",
    "DelegateGroupWork",
    "ListGroupTasks",
    "ReportGroupWork",
    "ReviewGroupStage",
    "SetGroupGoal",
    "UpdateGroupMemory",
    "UpdateGroupTask",
    // Tier 3 enterprise
    "AssignProjectTask",
    "ListProjectSeats",
    "ReadProjectMessage",
    "ReportProjectProgress",
    "ReviewProjectDeliverable",
    "SendProjectMessage",
    "SubmitProjectDeliverable",
    "FindEnterpriseColleagues",
    "GetEnterpriseTemplate",
    "InstallEnterpriseSkill",
    "InstallEnterpriseTemplate",
    "InvokeEnterpriseTemplate",
    "ListEnterpriseDelegations",
    "PrepareEnterpriseDelegation",
    "ProjectSpaceAssignTask",
    "ProjectSpaceListKnowledge",
    "ProjectSpaceListSeats",
    "ProjectSpaceReadKnowledge",
    "ProjectSpaceReviewDeliverable",
    "ProjectSpaceSubmitDeliverable",
    "SearchEnterpriseTemplates",
    // Tier 3 sandbox, desktop & browser
    "AwaitShell",
    "Computer",
    "Screenshot",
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
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn embedded_assets_load_deterministically_and_have_no_legacy_tool_names() {
        let reg = ToolContractRegistry::global();
        assert!(reg.all_contracts().len() >= 100);
        assert_eq!(reg.managed_skills().len(), 25);
        assert!(reg.platform_sections().len() >= 14);

        for name in IMPLEMENTED_BUILTIN_TOOLS {
            assert!(
                reg.contract(name).is_some(),
                "Implemented tool '{name}' must exist in embedded assets/tool_contracts.json"
            );
        }

        for deferred in DEFERRED_UNSUPPORTED_TOOLS {
            assert!(
                reg.contract(deferred).is_none(),
                "Deferred tool '{deferred}' (FP-093/FP-094) must NOT be embedded in assets/tool_contracts.json"
            );
        }

        // Verify routines managed skill includes the scheduled_once split rule
        let routines_skill = reg
            .managed_skill("routines")
            .expect("managed routines skill must exist");
        assert!(routines_skill.content.contains("scheduled_once"));
        assert!(routines_skill.content.contains("CreateOutcome"));

        // Verify zero legacy dynamic tool references in any contract, prompt, or skill
        for contract in reg.all_contracts().values() {
            let serialized = serde_json::to_string(contract).unwrap();
            for forbidden in ["GetDynamicTools", "CallDynamicTool", "DiscoverTools"] {
                assert!(
                    !serialized.contains(forbidden),
                    "Tool '{}' still contains forbidden legacy reference '{}'",
                    contract.name,
                    forbidden
                );
            }
        }
        let sys_personal = reg.render_platform_system_prompt(false, false);
        assert!(sys_personal.contains("## Routines"));
        assert!(sys_personal.contains("## Skills"));
        assert!(!sys_personal.contains("## Enterprise Templates"));
        let sys_ent = reg.render_platform_system_prompt(true, false);
        assert!(sys_ent.contains("## Enterprise Templates"));
        for forbidden in ["GetDynamicTools", "CallDynamicTool", "DiscoverTools"] {
            assert!(!sys_ent.contains(forbidden));
        }

        // Spec 016 & Spec 018 SendToUser fields preserved
        let send = reg.contract("SendToUser").unwrap();
        let types = send.input_schema["properties"]["type"]["enum"]
            .as_array()
            .unwrap();
        for required_type in [
            "text",
            "file",
            "desktop_job",
            "presentation",
            "question",
            "secret",
        ] {
            assert!(
                types.iter().any(|v| v.as_str() == Some(required_type)),
                "SendToUser must preserve type '{required_type}'"
            );
        }
    }

    #[test]
    fn prompt_fingerprint_is_deterministic_regardless_of_json_key_order() {
        let a = json!({"b": 1, "a": {"d": 2, "c": 3}});
        let b = json!({"a": {"c": 3, "d": 2}, "b": 1});
        let fp1 = PromptFingerprint::compute(&a, "sys", "info", 1);
        let fp2 = PromptFingerprint::compute(&b, "sys", "info", 1);
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.tools_sha.len(), 16);
        assert_eq!(fp1.system_sha.len(), 16);
        assert_eq!(fp1.frozen_prefix_sha.len(), 16);
    }

    #[test]
    fn read_only_classification_respects_action_fields() {
        assert!(is_strictly_read_only_tool(
            "UpdateRoutine",
            &json!({"action": "list"})
        ));
        assert!(is_strictly_read_only_tool(
            "UpdateRoutine",
            &json!({"action": "get", "id": "abc"})
        ));
        assert!(!is_strictly_read_only_tool(
            "UpdateRoutine",
            &json!({"action": "create"})
        ));
        assert!(is_strictly_read_only_tool(
            "UpdateAvatar",
            &json!({"action": "inspect"})
        ));
        assert!(!is_strictly_read_only_tool(
            "UpdateAvatar",
            &json!({"action": "set"})
        ));
        assert!(is_strictly_read_only_tool("ReadSkill", &json!({})));
        assert!(!is_strictly_read_only_tool("Shell", &json!({})));
        assert!(is_strictly_read_only_tool(
            "ProjectSpaceListKnowledge",
            &json!({})
        ));
        assert!(is_strictly_read_only_tool(
            "ProjectSpaceReadKnowledge",
            &json!({"itemId": "k1"})
        ));
        assert!(!is_strictly_read_only_tool(
            "ProjectSpaceReadKnowledge",
            &json!({"itemId": "k1", "saveToWorkspace": true})
        ));
    }

    #[test]
    fn frozen_tool_plan_defaults_file_transfer_flags_for_legacy_snapshots() {
        let legacy = json!({
            "hasSandbox": true,
            "hasWebSearch": false,
            "hasChannel": true,
            "isPrimaryBot": true,
            "isGroup": false,
            "isCoordinatedGroup": false,
            "isGroupCoordinator": false,
            "isEnterprise": false
        });
        let parsed: FrozenToolPlan = serde_json::from_value(legacy).unwrap();
        assert!(!parsed.has_file_upload);
        assert!(!parsed.has_file_download);
    }
}
