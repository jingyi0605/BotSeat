//! Property-based tests (`proptest`) verifying Spec 005 correctness properties in zero-IO `botseat-core`.

use botseat_core::bot::{ENTERPRISE_FORBIDDEN_RECIPE_FIELDS, sanitize_recipe_for_enterprise};
use botseat_core::calendar::{escape_ical_text, fold_ical_line, unescape_ical_text};
use botseat_core::chat::{
    QuestionCardState, QuestionDismissalReason, SilentReplyResult, evaluate_question_dismiss,
    evaluate_question_response, may_be_silent_reply_prefix, sanitize_silent_reply_text,
};
use botseat_core::enums::GroupTaskStatus;
use botseat_core::group::{
    GroupTaskAction, GroupTaskMutationInput, validate_group_task_transition,
};
use botseat_core::memory::{
    MemoryCurationGuardState, compute_curation_retire_budget,
    erase_logical_id_from_snapshot_changes, erase_logical_id_from_snapshot_facts,
};
use botseat_core::subagent::{SubagentType, filter_tools_for_subagent, parent_only_tools_for};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use uuid::Uuid;

proptest! {
    #[test]
    fn prop_enterprise_recipe_sanitization_removes_all_forbidden_fields(
        extra_val in "[a-zA-Z0-9_-]{1,32}"
    ) {
        let mut obj = Map::new();
        for key in ENTERPRISE_FORBIDDEN_RECIPE_FIELDS {
            obj.insert((*key).to_owned(), Value::String(extra_val.clone()));
        }
        obj.insert("safeName".to_owned(), Value::String("kept".to_owned()));
        let cleaned = sanitize_recipe_for_enterprise(&Value::Object(obj));
        let map = cleaned.as_object().unwrap();
        for key in ENTERPRISE_FORBIDDEN_RECIPE_FIELDS {
            prop_assert!(!map.contains_key(*key));
        }
        prop_assert_eq!(map.get("safeName").and_then(Value::as_str), Some("kept"));
    }

    #[test]
    fn prop_curation_guardrail_never_exceeds_budget_or_retires_owner(
        total in 0u32..5000u32,
        attempts in 1u32..60u32,
    ) {
        let mut guard = MemoryCurationGuardState::new(total);
        let max_budget = compute_curation_retire_budget(total);
        prop_assert!((3..=30).contains(&max_budget));

        for _ in 0..attempts {
            let owner_res = guard.try_retire("owner");
            let owner_refused = matches!(
                owner_res,
                botseat_core::memory::CurationActionDecision::Refused { .. }
            );
            prop_assert!(owner_refused);
            let _ = guard.try_retire("extract");
            let _ = guard.try_update_memory("add");
        }
        prop_assert!(guard.retired_count <= max_budget);
        prop_assert!(guard.written_count <= 10);
    }

    #[test]
    fn prop_memory_permanent_erase_removes_text_everywhere(
        secret_text in "[A-Za-z0-9]{8,40}"
    ) {
        let facts = json!([
            { "logicalId": "target", "tier": "profile", "fact": secret_text },
            { "logicalId": "other", "tier": "log", "fact": "benign-keep" }
        ]);
        let changes = json!([
            { "action": "add", "logicalId": "target", "tier": "profile", "fact": secret_text }
        ]);
        let (sf, _) = erase_logical_id_from_snapshot_facts(&facts, "target");
        let (sc, _) = erase_logical_id_from_snapshot_changes(&changes, "target");
        prop_assert!(!serde_json::to_string(&sf).unwrap().contains(&secret_text));
        prop_assert!(!serde_json::to_string(&sc).unwrap().contains(&secret_text));
    }

    #[test]
    fn prop_question_card_terminal_state_is_irreversible_and_wakes_at_most_once(
        ops in prop::collection::vec(0u8..4u8, 1..20)
    ) {
        let mut state = QuestionCardState::Open;
        let mut wake_count = 0usize;
        for op in ops {
            let outcome = match op {
                0 => evaluate_question_response(&state, json!("yes")),
                1 => evaluate_question_dismiss(&state, QuestionDismissalReason::MovedOn),
                2 => evaluate_question_dismiss(&state, QuestionDismissalReason::Dismissed),
                _ => evaluate_question_dismiss(&state, QuestionDismissalReason::Superseded),
            };
            if outcome.should_wake_bot {
                wake_count += 1;
            }
            if !state.is_open() {
                prop_assert!(!outcome.transitioned);
                prop_assert_eq!(outcome.new_state.clone(), state.clone());
            }
            state = outcome.new_state;
        }
        prop_assert!(wake_count <= 1);
    }

    #[test]
    fn prop_group_task_terminal_states_never_reopen(
        terminal_done in any::<bool>(),
        rev in 1i32..100i32
    ) {
        let bot = Uuid::now_v7();
        let st = GroupTaskMutationInput {
            current_status: if terminal_done { GroupTaskStatus::Done } else { GroupTaskStatus::Cancelled },
            creator_bot_id: Some(bot),
            assignee_bot_id: Some(bot),
            current_revision: rev,
            expected_revision: Some(rev),
        };
        let claim_err = validate_group_task_transition(
            &st,
            &GroupTaskAction::Claim { actor_bot_id: bot },
        )
        .is_err();
        let release_err = validate_group_task_transition(
            &st,
            &GroupTaskAction::Release {
                actor_bot_id: Some(bot),
                is_owner: true,
                note: None,
            },
        )
        .is_err();
        prop_assert!(claim_err);
        prop_assert!(release_err);
    }

    #[test]
    fn prop_subagent_never_receives_parent_only_tools(
        ty_idx in 0usize..5usize
    ) {
        let ty = [
            SubagentType::Executor,
            SubagentType::KnowledgeWork,
            SubagentType::ComputerUse,
            SubagentType::VideoReview,
            SubagentType::WatchVideo,
        ][ty_idx];
        let forbidden = parent_only_tools_for(ty);
        let mut candidates = forbidden.clone();
        candidates.push("Read");
        candidates.push("Shell");
        let filtered = filter_tools_for_subagent(&candidates, ty);
        for f in &forbidden {
            prop_assert!(!filtered.contains(f));
        }
        if ty.is_zero_tool() {
            prop_assert!(filtered.is_empty());
        }
    }

    #[test]
    fn prop_ical_escape_and_fold_roundtrip(
        text in "[^\r]{0,200}"
    ) {
        let escaped = escape_ical_text(&text);
        let folded = fold_ical_line(&format!("SUMMARY:{escaped}"));
        for seg in folded.split("\r\n") {
            prop_assert!(seg.len() <= 75);
        }
        let unfolded = botseat_core::calendar::icalendar::unfold_ical_lines(&folded);
        prop_assert_eq!(unfolded.len(), 1);
        let recovered = unescape_ical_text(unfolded[0].strip_prefix("SUMMARY:").unwrap());
        prop_assert_eq!(recovered, text);
    }

    #[test]
    fn prop_silent_reply_never_delivers_empty(
        prefix in prop::sample::select(vec!["NO_REPLY", "(pass)", "(no change.)", "（无需回复）", "（这条刚报过，不重复。）"])
    ) {
        prop_assert_eq!(sanitize_silent_reply_text(prefix), SilentReplyResult::Suppressed);
        prop_assert!(may_be_silent_reply_prefix(prefix));
    }
}
