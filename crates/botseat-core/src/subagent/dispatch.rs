//! 5 canonical subagent types, parent-only tool filtering, and `<system_reminder>` synthesis (`FP-035`).

use serde::{Deserialize, Serialize};

pub const MAX_SUBAGENT_TITLE_CHARS: usize = 80;
pub const MAX_TASK_RESULT_SUMMARY_CHARS: usize = 4000;
pub const MAX_SIDE_CHAT_AUTO_TITLE_CHARS: usize = 32;

/// Deterministically truncate any UTF-8 string on a valid Unicode scalar boundary (`char`),
/// appending `"..."` when truncated so multi-byte characters are never corrupted.
pub fn truncate_utf8_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_owned();
    }
    if max_chars <= 3 {
        return input.chars().take(max_chars).collect();
    }
    let mut out: String = input.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

/// Derive a compact single-line temporary session title from an initial message.
pub fn normalize_side_chat_title(raw: &str) -> String {
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = single_line.trim();
    if trimmed.is_empty() {
        return "临时会话".to_owned();
    }
    truncate_utf8_chars(trimmed, MAX_SIDE_CHAT_AUTO_TITLE_CHARS)
}

/// Tools unconditionally restricted to parent bots (never exposed to ANY subagent).
pub const BASE_PARENT_ONLY_TOOLS: &[&str] = &[
    "SendToUser",
    "SendRichMessageToUser",
    "RequestUserForm",
    "RecordUserFormRemap",
    "RemapUserFormTargets",
    "UpdateMemory",
    "RetireMemory",
    "ListMemory",
    "UpdateProfile",
    "UpdateAvatar",
    "UpdateRoutine",
    "RequestRoutineWebhookSecret",
    "UpdateSkill",
    "FindEnterpriseColleagues",
    "ListEnterpriseDelegations",
    "PrepareEnterpriseDelegation",
    "CreateAgent",
    "GetTokenUsage",
    "GetUserLocation",
    "UpdateAgent",
    "CreateChannel",
    "UpdateChannel",
    "DisconnectChannel",
    "CreateBotShareJson",
    "InstallPlugin",
    "UninstallPlugin",
    "AddMcpServer",
    "UninstallMcpServer",
    "AuthenticateMcpServer",
    "RestartMcpServers",
    "RenameMcpAccount",
    "ProjectSpaceListSeats",
    "ProjectSpaceAssignTask",
    "ProjectSpaceSubmitDeliverable",
    "ProjectSpaceReviewDeliverable",
    "ProjectSpaceListKnowledge",
    "ProjectSpaceReadKnowledge",
    "RemoveMcpAccount",
    "SetMcpInstructions",
    "SearchPlugins",
    "GetPlugin",
    "GetPluginStats",
    "GetMcpServerStatus",
    "DraftExternalMessage",
    "FindIMessageChats",
    "ChatItems",
    "SearchIMessages",
    "IMessageActivity",
    "FetchIMessageAttachment",
    "CheckIMessagePermissions",
    "FindContacts",
    "SendIMessage",
    "Task",
    "CheckSubagent",
    "MessageSubagent",
    "StopSubagent",
    "SendToAgent",
    "ReactToMessage",
    "TrackOutcome",
    "CloseOutcome",
    "CreateTodo",
    "SuggestTodo",
    "ListGroupTasks",
    "CreateGroupTask",
    "ClaimGroupTask",
    "UpdateGroupTask",
    "DelegateGroupWork",
    "SetGroupGoal",
    "ReviewGroupStage",
    "UpdateGroupMemory",
    "ReportGroupWork",
    "WakeParent",
    "request_box_help",
];

/// Additional tools forbidden specifically for `computerUse` subagents.
pub const COMPUTER_USE_EXTRA_FORBIDDEN_TOOLS: &[&str] = &[
    "CopyToBox",
    "CopyFromBox",
    "UploadFile",
    "DownloadFile",
    "WebSearch",
    "WebFetch",
];

/// The 5 canonical subagent classifications (`Spec 005` §10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SubagentType {
    #[serde(rename = "executor")]
    Executor,
    #[serde(rename = "knowledgeWork")]
    KnowledgeWork,
    #[serde(rename = "computerUse")]
    ComputerUse,
    #[serde(rename = "videoReview")]
    VideoReview,
    #[serde(rename = "watchVideo")]
    WatchVideo,
}

impl SubagentType {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Executor => "executor",
            Self::KnowledgeWork => "knowledgeWork",
            Self::ComputerUse => "computerUse",
            Self::VideoReview => "videoReview",
            Self::WatchVideo => "watchVideo",
        }
    }

    /// True for single-turn media review subagents that must receive ZERO tools.
    pub const fn is_zero_tool(&self) -> bool {
        matches!(self, Self::VideoReview | Self::WatchVideo)
    }
}

/// Normalize an arbitrary incoming `subagent_type` string into one of the 5 canonical types.
pub fn normalize_subagent_type(raw: Option<&str>) -> SubagentType {
    let cleaned = raw
        .unwrap_or("executor")
        .trim()
        .to_ascii_lowercase()
        .replace(['-', '_', ' '], "");
    match cleaned.as_str() {
        "knowledgework" | "knowledge" | "research" | "analyst" => SubagentType::KnowledgeWork,
        "computeruse" | "computer" | "browser" | "gui" => SubagentType::ComputerUse,
        "videoreview" | "reviewvideo" => SubagentType::VideoReview,
        "watchvideo" | "video" | "watch" => SubagentType::WatchVideo,
        _ => SubagentType::Executor,
    }
}

/// Normalize a subagent title to a single clean line of at most 80 characters.
pub fn normalize_subagent_title(description: Option<&str>, prompt: &str) -> String {
    let source = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| prompt.trim());
    let single_line = source.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = single_line.chars().take(MAX_SUBAGENT_TITLE_CHARS).collect();
    if truncated.is_empty() {
        "Subagent task".to_owned()
    } else {
        truncated
    }
}

/// Credential tools hidden from non-`computerUse` subagents (`executor`, `knowledgeWork`,
/// `videoReview`, `watchVideo`) per Spec 010.4 & tool-injection guide §3.3.
pub const NON_COMPUTER_USE_CREDENTIAL_FORBIDDEN_TOOLS: &[&str] = &[
    "GetCredentialProviderStatus",
    "ListCredentials",
    "RequestCredentialReadApproval",
    "ReadCredential",
];

/// Return the forbidden parent-only tool names for a given `SubagentType`.
pub fn parent_only_tools_for(subagent_type: SubagentType) -> Vec<&'static str> {
    let mut out = BASE_PARENT_ONLY_TOOLS.to_vec();
    if subagent_type == SubagentType::ComputerUse {
        out.extend_from_slice(COMPUTER_USE_EXTRA_FORBIDDEN_TOOLS);
    } else {
        out.extend_from_slice(NON_COMPUTER_USE_CREDENTIAL_FORBIDDEN_TOOLS);
    }
    out
}

/// Filter a candidate tool catalog strictly for `subagent_type`.
/// `videoReview` and `watchVideo` always return an empty tool list (zero-tool single-turn review).
pub fn filter_tools_for_subagent<'a>(
    candidate_tools: &[&'a str],
    subagent_type: SubagentType,
) -> Vec<&'a str> {
    if subagent_type.is_zero_tool() {
        return Vec::new();
    }
    let forbidden = parent_only_tools_for(subagent_type);
    candidate_tools
        .iter()
        .copied()
        .filter(|tool| !forbidden.contains(tool))
        .collect()
}

/// If the dispatch prompt mentions any tool forbidden for `subagent_type`, synthesize a
/// `<system_reminder>` instructing the parent bot to handle those steps itself.
pub fn build_parent_tool_reminder(prompt: &str, subagent_type: SubagentType) -> Option<String> {
    let forbidden = parent_only_tools_for(subagent_type);
    let mut mentioned: Vec<&str> = forbidden
        .into_iter()
        .filter(|tool| prompt.contains(tool))
        .collect();
    if subagent_type.is_zero_tool() && mentioned.is_empty() {
        for common in ["Shell", "Read", "WebSearch", "WebFetch", "browser_navigate"] {
            if prompt.contains(common) {
                mentioned.push(common);
            }
        }
    }
    if mentioned.is_empty() {
        return None;
    }
    Some(format!(
        "<system_reminder>The dispatched '{}' subagent does not have access to parent-only or restricted tools ({}). Handle those steps yourself in the parent turn after the subagent reports back.</system_reminder>",
        subagent_type.as_str(),
        mentioned.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_5_subagent_types_and_enforces_strict_tool_isolation() {
        assert_eq!(
            normalize_subagent_type(Some("knowledge_work")),
            SubagentType::KnowledgeWork
        );
        assert_eq!(
            normalize_subagent_type(Some("computer-use")),
            SubagentType::ComputerUse
        );
        assert_eq!(
            normalize_subagent_type(Some("videoReview")),
            SubagentType::VideoReview
        );
        assert_eq!(
            normalize_subagent_type(Some("watch_video")),
            SubagentType::WatchVideo
        );
        assert_eq!(
            normalize_subagent_type(Some("unknown")),
            SubagentType::Executor
        );

        let all = &[
            "Shell",
            "Read",
            "WebSearch",
            "CopyToBox",
            "SendToUser",
            "UpdateMemory",
            "UpdateProfile",
            "Task",
            "browser_navigate",
        ];

        let exec_tools = filter_tools_for_subagent(all, SubagentType::Executor);
        assert!(exec_tools.contains(&"Shell"));
        assert!(exec_tools.contains(&"WebSearch"));
        assert!(!exec_tools.contains(&"SendToUser"));
        assert!(!exec_tools.contains(&"UpdateMemory"));
        assert!(!exec_tools.contains(&"Task"));

        let cu_tools = filter_tools_for_subagent(all, SubagentType::ComputerUse);
        assert!(cu_tools.contains(&"browser_navigate"));
        assert!(!cu_tools.contains(&"CopyToBox"));
        assert!(!cu_tools.contains(&"WebSearch"));
        assert!(!cu_tools.contains(&"SendToUser"));

        assert!(filter_tools_for_subagent(all, SubagentType::VideoReview).is_empty());
        assert!(filter_tools_for_subagent(all, SubagentType::WatchVideo).is_empty());

        let reminder = build_parent_tool_reminder(
            "Research this and then call SendToUser and UpdateMemory",
            SubagentType::KnowledgeWork,
        )
        .expect("must emit reminder");
        assert!(reminder.contains("<system_reminder>"));
        assert!(reminder.contains("SendToUser"));
        assert!(reminder.contains("UpdateMemory"));

        let title = normalize_subagent_title(None, &"x".repeat(120));
        assert_eq!(title.chars().count(), MAX_SUBAGENT_TITLE_CHARS);

        assert_eq!(truncate_utf8_chars("调研三家竞品最新报价", 5), "调研...");
        assert_eq!(truncate_utf8_chars("hello", 10), "hello");
        assert_eq!(
            normalize_side_chat_title("  帮我分析一下\n供应商报价  "),
            "帮我分析一下 供应商报价"
        );

        // Spec 004.3: Verify all 7 newly wired tools respect canonical subagent isolation
        let spec004_3 = &[
            "UninstallMcpServer",
            "RenameMcpAccount",
            "RemoveMcpAccount",
            "SetMcpInstructions",
            "RemapUserFormTargets",
            "UploadFile",
            "DownloadFile",
        ];
        let exec_004_3 = filter_tools_for_subagent(spec004_3, SubagentType::Executor);
        assert_eq!(exec_004_3, vec!["UploadFile", "DownloadFile"]);
        let cu_004_3 = filter_tools_for_subagent(spec004_3, SubagentType::ComputerUse);
        assert!(cu_004_3.is_empty());
        assert!(filter_tools_for_subagent(spec004_3, SubagentType::VideoReview).is_empty());
        assert!(filter_tools_for_subagent(spec004_3, SubagentType::WatchVideo).is_empty());
    }
}
