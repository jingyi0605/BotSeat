//! Subagent dispatch normalization, parent/child tool isolation, and `<system_reminder>` generation (`FP-035`).

pub mod dispatch;

pub use dispatch::{
    BASE_PARENT_ONLY_TOOLS, COMPUTER_USE_EXTRA_FORBIDDEN_TOOLS, MAX_SUBAGENT_TITLE_CHARS,
    SubagentType, build_parent_tool_reminder, filter_tools_for_subagent, normalize_subagent_title,
    normalize_subagent_type, parent_only_tools_for,
};
