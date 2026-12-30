//! Subagent dispatch normalization, parent/child tool isolation, `<system_reminder>` generation,
//! and global task configuration (`FP-035`, `Spec 005.3`).

pub mod dispatch;
pub mod task_config;

pub use dispatch::{
    BASE_PARENT_ONLY_TOOLS, COMPUTER_USE_EXTRA_FORBIDDEN_TOOLS, MAX_SIDE_CHAT_AUTO_TITLE_CHARS,
    MAX_SUBAGENT_TITLE_CHARS, MAX_TASK_RESULT_SUMMARY_CHARS, SubagentType,
    build_parent_tool_reminder, filter_tools_for_subagent, normalize_side_chat_title,
    normalize_subagent_title, normalize_subagent_type, parent_only_tools_for, truncate_utf8_chars,
};
pub use task_config::{
    ExecutorProfile, MAX_DISABLED_TOOL_IDENTIFIERS, MAX_EXECUTOR_DESCRIPTION_CHARS,
    MAX_EXECUTOR_PROFILES, ResolvedExecutorInference, TaskConfiguration, canonical_tool_identifier,
    is_task_tool_enabled, is_task_tool_enabled_in_namespace, is_valid_disabled_tool_identifier,
    is_valid_executor_profile_name, normalize_task_model_id, normalize_task_provider_id,
    parse_stored_task_configuration, parse_task_configuration, render_task_profiles_prompt_section,
    resolve_executor_profile,
};
