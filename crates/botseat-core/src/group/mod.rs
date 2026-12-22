//! Pure rules for multi-bot group relay, scoped parallel bot leases, group task board FSM,
//! and coordinated group mode (`FP-033`, `FP-034`).

pub mod coordination;
pub mod routing;
pub mod tasks;

pub use coordination::{
    COORDINATOR_ONLY_TOOLS, DelegationAssignmentInput, GroupGoalReviewDecision, GroupGoalStage,
    GroupGoalStageStatus, GroupGoalStatus, MAX_COORDINATED_MEMBERS, MAX_DELEGATION_ASSIGNMENTS,
    MAX_GROUP_GOAL_CRITERIA_CHARS, MAX_GROUP_GOAL_STAGES, MAX_GROUP_GOAL_TITLE_CHARS,
    MAX_GROUP_MEMORY_CHARS, MEMBER_ONLY_COORDINATION_TOOLS, WakePolicy, apply_group_goal_review,
    is_coordinator_only_tool, resolve_coordinated_responder_ids, validate_delegation_assignments,
    validate_group_goal_input, validate_group_memory, visible_coordination_tools,
};
pub use routing::{
    BotLeaseScope, GroupMemberDescriptor, MAX_RELAY_MEMBERS, extract_mentioned_bot_ids,
    resolve_relay_responder_ids, validate_group_member_count,
};
pub use tasks::{
    GroupTaskAction, GroupTaskMutationInput, GroupTaskSnapshotItem, MAX_ACTIVE_GROUP_TASKS,
    MAX_BOARD_SNAPSHOT_CHARS, MAX_BOARD_SNAPSHOT_LINES, MAX_GROUP_TASK_DESC_CHARS,
    MAX_GROUP_TASK_NOTE_CHARS, MAX_GROUP_TASK_SUBTASKS, MAX_GROUP_TASK_TITLE_CHARS,
    normalize_group_task_title_key, render_group_task_board_snapshot, requires_group_task_claim,
    validate_group_task_transition,
};
