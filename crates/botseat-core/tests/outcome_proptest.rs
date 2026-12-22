//! Unit & property tests for Spec 006 pure domain rules (`botseat-core`).

use botseat_core::enums::{
    ContractRevisionStatus, EvidenceCredibility, OutcomeKind, OutcomeThreadRole, ReviewResult,
    SpacePolicyState, VerificationMethod, WorkItemExecutorType,
};
use botseat_core::event_topics::{ALL_INTERNAL_OUTCOME_TOPICS, is_internal_outcome_topic};
use botseat_core::library::{
    LibraryCursor, OutcomeInboxCursor, OutcomeListCursor, SYS_TAG_ARCHIVE, SYS_TAG_DELIVERABLE,
    SYS_TAG_DOC, SYS_TAG_IMAGE, SYS_TAG_LINKED, SYS_TAG_MEDIA, SYS_TAG_SHEET, SYS_TAG_SITE_CODE,
    SYS_TAG_SLIDES, derive_library_system_tags, validate_and_normalize_custom_tags,
};
use botseat_core::outcome::{
    ContractBoundaries, ContractCriterionInput, ContractDraft, CreateOutcomeValidation,
    DeferPolicy, ExistingWorkItemLockInfo, FrozenDecisionOption, OutcomeAction,
    OutcomeThreadTurnMode, PlanTask, PrereviewCriterionSuggestion, PrereviewReport,
    StandardOutcomeFacts, TurnAccessGuard, WorkItemNature, build_note_memory_summary,
    compute_contract_hash, derive_standard_outcome_status, detect_contract_conflicts,
    evaluate_outcome_action, map_internal_outcome_to_public_goal_topic, resolve_outcome_turn_model,
    sanitize_and_freeze_decision_options, standard_status_priority, validate_convert_outcome,
    validate_create_outcome, validate_criterion_review_submission, validate_defer_work_item,
    validate_plan_dag, validate_post_approval_plan_update, validate_prereview_report,
    validate_task_review_rejection, validate_work_item_schedule_edit,
};
use botseat_core::task_overview::{
    OutcomeTodoAttention, OutcomeTodoDisplayState, OutcomeTodoUpcomingReason, TaskPolicy,
    TodoScheduleInput, WorkItemDisplayState, derive_outcome_todo_attention,
    derive_outcome_todo_display_state, derive_outcome_todo_upcoming,
    derive_work_item_display_state, is_overdue, local_date_of,
};
use botseat_core::{SpaceContext, new_uuid_v7};
use chrono::{Duration, TimeZone, Utc};
use proptest::prelude::*;
use serde_json::json;

#[test]
fn unified_outcome_kinds_validation_and_actions() {
    let now = Utc::now();
    let bot_id = new_uuid_v7();

    // standard requires botId
    let err = validate_create_outcome(&CreateOutcomeValidation {
        kind: OutcomeKind::Standard,
        title: "Ship report",
        description: None,
        bot_id: None,
        due_at: None,
        scheduled_at: None,
        prepare_at: None,
        sync_to_memory: None,
        budget: None,
        urgency: Some("normal"),
    })
    .unwrap_err();
    assert_eq!(err.code(), "outcome_bot_required");

    // scheduled_once requires scheduledAt + description + botId
    let err = validate_create_outcome(&CreateOutcomeValidation {
        kind: OutcomeKind::ScheduledOnce,
        title: "Ping API",
        description: None,
        bot_id: Some(bot_id),
        due_at: None,
        scheduled_at: Some(now + Duration::hours(2)),
        prepare_at: None,
        sync_to_memory: None,
        budget: None,
        urgency: None,
    })
    .unwrap_err();
    assert_eq!(err.code(), "invalid_request");

    // prepareAt must be earlier than scheduledAt and dueAt
    let err = validate_create_outcome(&CreateOutcomeValidation {
        kind: OutcomeKind::Todo,
        title: "Prep presentation",
        description: Some("slides"),
        bot_id: None,
        due_at: Some(now + Duration::hours(1)),
        scheduled_at: None,
        prepare_at: Some(now + Duration::hours(2)),
        sync_to_memory: None,
        budget: None,
        urgency: None,
    })
    .unwrap_err();
    assert_eq!(err.code(), "invalid_schedule");

    // syncToMemory only allowed for note; budget only allowed for explore_idea
    assert_eq!(
        validate_create_outcome(&CreateOutcomeValidation {
            kind: OutcomeKind::Todo,
            title: "T",
            description: None,
            bot_id: None,
            due_at: None,
            scheduled_at: None,
            prepare_at: None,
            sync_to_memory: Some(true),
            budget: None,
            urgency: None,
        })
        .unwrap_err()
        .code(),
        "invalid_outcome_kind"
    );
    assert_eq!(
        validate_create_outcome(&CreateOutcomeValidation {
            kind: OutcomeKind::Note,
            title: "N",
            description: None,
            bot_id: None,
            due_at: None,
            scheduled_at: None,
            prepare_at: None,
            sync_to_memory: Some(true),
            budget: Some(&json!({"maxUsd": 10})),
            urgency: None,
        })
        .unwrap_err()
        .code(),
        "invalid_outcome_kind"
    );

    // Note unarchive restores BOTH archived and cancelled notes to active
    let t1 = evaluate_outcome_action(
        OutcomeKind::Note,
        "archived",
        None,
        OutcomeAction::Unarchive,
        false,
        None,
    )
    .unwrap();
    assert_eq!(t1.next_status, "active");
    let t2 = evaluate_outcome_action(
        OutcomeKind::Note,
        "cancelled",
        None,
        OutcomeAction::Unarchive,
        false,
        None,
    )
    .unwrap();
    assert_eq!(t2.next_status, "active");

    // Convert explore_idea -> standard requires botId
    assert_eq!(
        validate_convert_outcome(
            OutcomeKind::ExploreIdea,
            "draft",
            OutcomeKind::Standard,
            None,
            None,
            None
        )
        .unwrap_err()
        .code(),
        "outcome_bot_required"
    );
    assert_eq!(
        validate_convert_outcome(
            OutcomeKind::ExploreIdea,
            "draft",
            OutcomeKind::Standard,
            Some(bot_id),
            None,
            None
        )
        .unwrap(),
        "draft"
    );

    // Note memory summary bounded to <= 500 chars
    let long_body = "中".repeat(700);
    let summary = build_note_memory_summary("标题", Some(&long_body));
    assert!(summary.chars().count() <= 500);
}

#[test]
fn plan_dag_contract_conflicts_locks_and_schedule_orthogonality() {
    let draft = ContractDraft {
        title: "Q4 Report".to_owned(),
        goal_statement: "Deliver Q4 financial report".to_owned(),
        goal: vec!["Compile revenue".to_owned()],
        boundaries: ContractBoundaries {
            included: vec!["Q4 revenue".to_owned()],
            excluded: vec!["Q4 revenue".to_owned()],
        },
        criteria: vec![ContractCriterionInput {
            ordinal: 1,
            statement: "PDF exported".to_owned(),
            required: true,
            verification_method: VerificationMethod::DeterministicCheck,
            evidence_required: true,
        }],
        execution_bot_id: None,
        budget: None,
    };
    let conflicts = detect_contract_conflicts(&draft).unwrap();
    assert!(
        conflicts
            .iter()
            .any(|c| c.code == "goal_boundary_conflict" && c.blocking)
    );

    // Hash determinism
    let h1 = compute_contract_hash(&draft);
    let h2 = compute_contract_hash(&draft);
    assert_eq!(h1, h2);

    // Cycle detection
    let cyclic = vec![
        PlanTask {
            key: "a".to_owned(),
            title: "A".to_owned(),
            instructions: None,
            bot_id: None,
            executor_type: WorkItemExecutorType::Agent,
            nature: WorkItemNature::Deliverable,
            depends_on: vec!["b".to_owned()],
            criterion_ordinals: vec![1],
            start_at: None,
            due_at: None,
            estimate_minutes: Some(30),
        },
        PlanTask {
            key: "b".to_owned(),
            title: "B".to_owned(),
            instructions: None,
            bot_id: None,
            executor_type: WorkItemExecutorType::Agent,
            nature: WorkItemNature::Deliverable,
            depends_on: vec!["a".to_owned()],
            criterion_ordinals: vec![1],
            start_at: None,
            due_at: None,
            estimate_minutes: Some(30),
        },
    ];
    assert_eq!(
        validate_plan_dag(&cyclic, &[1]).unwrap_err().code(),
        "plan_cycle"
    );

    // Uncovered criteria
    let valid_dag = vec![PlanTask {
        key: "step1".to_owned(),
        title: "Step 1".to_owned(),
        instructions: None,
        bot_id: None,
        executor_type: WorkItemExecutorType::Agent,
        nature: WorkItemNature::Deliverable,
        depends_on: vec![],
        criterion_ordinals: vec![1],
        start_at: None,
        due_at: None,
        estimate_minutes: Some(60),
    }];
    assert_eq!(
        validate_plan_dag(&valid_dag, &[1, 2]).unwrap_err().code(),
        "plan_uncovered_criteria"
    );
    assert_eq!(validate_plan_dag(&valid_dag, &[1]).unwrap(), vec!["step1"]);

    // Post-approval task lock
    let existing = vec![ExistingWorkItemLockInfo {
        plan_key: "step1".to_owned(),
        status: "running".to_owned(),
        title: "Step 1".to_owned(),
        instructions: None,
        bot_id: None,
        depends_on: vec![],
    }];
    let mut mutated = valid_dag.clone();
    mutated[0].title = "Mutated".to_owned();
    assert_eq!(
        validate_post_approval_plan_update(&existing, &mutated)
            .unwrap_err()
            .code(),
        "plan_task_locked"
    );

    // Schedule edit lock for running agent task or submitted human task
    assert_eq!(
        validate_work_item_schedule_edit(
            WorkItemExecutorType::Agent,
            "running",
            false,
            None,
            None,
            Some(30)
        )
        .unwrap_err()
        .code(),
        "schedule_not_editable"
    );
    assert_eq!(
        validate_work_item_schedule_edit(
            WorkItemExecutorType::Human,
            "submitted",
            true,
            None,
            None,
            Some(30)
        )
        .unwrap_err()
        .code(),
        "schedule_not_editable"
    );

    // Defer limit check
    let now = Utc::now();
    assert_eq!(
        validate_defer_work_item(3, now, now + Duration::hours(1), DeferPolicy::default())
            .unwrap_err()
            .code(),
        "defer_limit_reached"
    );

    // Model precedence + enterprise custom model rejection (403)
    let personal = SpaceContext::personal("u1");
    assert_eq!(
        resolve_outcome_turn_model(
            &personal,
            Some("p-mod"),
            Some("r-mod"),
            Some("b-mod"),
            Some("g-mod")
        )
        .unwrap()
        .as_deref(),
        Some("p-mod")
    );
    assert_eq!(
        resolve_outcome_turn_model(&personal, None, Some("r-mod"), Some("b-mod"), Some("g-mod"))
            .unwrap()
            .as_deref(),
        Some("r-mod")
    );
    let ent = SpaceContext::enterprise("e1", "u1", SpacePolicyState::Active);
    assert_eq!(
        resolve_outcome_turn_model(
            &ent,
            None,
            Some("custom-role-model"),
            None,
            Some("hub-default")
        )
        .unwrap_err()
        .http_status(),
        403
    );
}

#[test]
fn evidence_credibility_decision_freezing_and_research_readonly_guard() {
    let cid = new_uuid_v7();
    // agent_report & ai_prereview alone MUST fail with 422 evidence_missing
    let err = validate_criterion_review_submission(
        cid,
        true,
        VerificationMethod::HumanReview,
        ReviewResult::Pass,
        &[
            EvidenceCredibility::AgentReport,
            EvidenceCredibility::AiPrereview,
        ],
        false,
        false,
    )
    .unwrap_err();
    assert_eq!(err.http_status(), 422);
    assert_eq!(err.code(), "evidence_missing");

    // human_review + userConfirmed = true succeeds
    assert!(
        validate_criterion_review_submission(
            cid,
            true,
            VerificationMethod::HumanReview,
            ReviewResult::Pass,
            &[EvidenceCredibility::AiPrereview],
            true,
            false,
        )
        .is_ok()
    );

    // deterministic_check requires real non-advisory evidence even with userConfirmed = true
    assert_eq!(
        validate_criterion_review_submission(
            cid,
            true,
            VerificationMethod::DeterministicCheck,
            ReviewResult::Pass,
            &[EvidenceCredibility::AgentReport],
            true,
            false,
        )
        .unwrap_err()
        .code(),
        "evidence_missing"
    );

    // Deliverable task max 1 rejection; action & human forbidden
    assert_eq!(
        validate_task_review_rejection(
            WorkItemExecutorType::Agent,
            WorkItemNature::Action,
            0,
            &["bug".to_owned()]
        )
        .unwrap_err()
        .code(),
        "review_not_rejectable"
    );
    assert_eq!(
        validate_task_review_rejection(
            WorkItemExecutorType::Agent,
            WorkItemNature::Deliverable,
            1,
            &["bug".to_owned()]
        )
        .unwrap_err()
        .code(),
        "review_reject_exhausted"
    );

    // Decision freezing truncates to 4 and strips credentialGrant from agent tools
    let opts: Vec<FrozenDecisionOption> = (1..=6)
        .map(|i| FrozenDecisionOption {
            option_id: format!("opt-{i}"),
            label: format!("Option {i}"),
            description: None,
            resolution_effect: "plan_only".to_owned(),
            contract_snapshot: None,
            manual_action_snapshot: None,
            credential_grant: Some(json!({"secret": "injected"})),
        })
        .collect();
    let frozen =
        sanitize_and_freeze_decision_options("ambiguous_requirement", opts, false).unwrap();
    assert_eq!(frozen.options.len(), 4);
    assert_eq!(frozen.truncated_option_count, 2);
    assert!(frozen.options.iter().all(|o| o.credential_grant.is_none()));

    // Prereview progressive disclosure
    let good_pr = PrereviewReport {
        headline: Some("全部交付已完成，建议验收".to_owned()),
        bullets: vec!["数据校验通过".to_owned(), "PDF 已归档".to_owned()],
        charts: vec![json!({"type": "bar"})],
        attention: vec![],
        criteria: vec![PrereviewCriterionSuggestion {
            criterion_id: cid,
            verdict: "likely_pass".to_owned(),
            rationale: None,
        }],
    };
    assert!(validate_prereview_report(&good_pr).is_ok());

    // research_readonly dichotomy: allows SavePlan/SaveOutcomeContract, forbids external writes & ApproveContract
    assert!(
        TurnAccessGuard::check_tool_invocation(
            OutcomeThreadRole::Planner,
            OutcomeThreadTurnMode::ContractPlan,
            "draft",
            "SavePlan",
            false,
            false
        )
        .is_ok()
    );
    assert_eq!(
        TurnAccessGuard::check_tool_invocation(
            OutcomeThreadRole::Planner,
            OutcomeThreadTurnMode::ContractPlan,
            "draft",
            "ShellExec",
            false,
            true
        )
        .unwrap_err()
        .code(),
        "readonly_action_forbidden"
    );
    assert_eq!(
        TurnAccessGuard::check_tool_invocation(
            OutcomeThreadRole::Planner,
            OutcomeThreadTurnMode::ContractPlan,
            "draft",
            "ApproveContract",
            false,
            false
        )
        .unwrap_err()
        .code(),
        "outcome_thread_tool_forbidden"
    );

    // Every single one of the 24 internal outcome.* topics maps cleanly to a public goal.* topic
    assert_eq!(ALL_INTERNAL_OUTCOME_TOPICS.len(), 24);
    for topic in ALL_INTERNAL_OUTCOME_TOPICS {
        let mapped = map_internal_outcome_to_public_goal_topic(topic)
            .unwrap_or_else(|| panic!("unmapped internal topic: {topic}"));
        assert!(mapped.starts_with("goal."));
        assert!(!is_internal_outcome_topic(mapped));
    }
}

#[test]
fn task_overview_read_time_derivations_and_library_tags_cursors() {
    let now = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let policy = TaskPolicy::default();

    assert_eq!(
        derive_work_item_display_state(
            WorkItemExecutorType::Agent,
            "queued",
            Some("missed_schedule"),
            Some(now + Duration::hours(1)),
            true,
            now,
        ),
        WorkItemDisplayState::MissedSchedule
    );
    assert_eq!(
        derive_work_item_display_state(
            WorkItemExecutorType::Agent,
            "queued",
            Some("deferred_by_agent"),
            Some(now + Duration::hours(1)),
            true,
            now,
        ),
        WorkItemDisplayState::Deferred
    );
    assert_eq!(
        derive_work_item_display_state(
            WorkItemExecutorType::Agent,
            "queued",
            None,
            Some(now + Duration::hours(1)),
            true,
            now,
        ),
        WorkItemDisplayState::Scheduled
    );
    assert_eq!(
        derive_work_item_display_state(
            WorkItemExecutorType::Agent,
            "queued",
            None,
            None,
            true,
            now,
        ),
        WorkItemDisplayState::WaitingDependency
    );

    assert!(!is_overdue(None, false, now));
    assert!(is_overdue(Some(now - Duration::minutes(1)), false, now));
    assert!(!is_overdue(Some(now - Duration::minutes(1)), true, now));

    // Cross-timezone localDateOf check (UTC+8 vs UTC-8)
    let utc_late = Utc.with_ymd_and_hms(2026, 12, 22, 20, 0, 0).unwrap();
    assert_eq!(local_date_of(utc_late, 8 * 60).to_string(), "2026-12-23");
    assert_eq!(local_date_of(utc_late, -8 * 60).to_string(), "2026-12-22");

    assert_eq!(
        derive_outcome_todo_attention("open", Some(now - Duration::minutes(5)), None, None, now, 0),
        Some(OutcomeTodoAttention::Overdue)
    );
    assert_eq!(
        derive_outcome_todo_display_state(
            "waiting",
            Some(now + Duration::hours(5)),
            None,
            Some(now + Duration::hours(2)),
            now,
            0
        ),
        OutcomeTodoDisplayState::Snoozed
    );
    let up = derive_outcome_todo_upcoming(
        &TodoScheduleInput {
            kind: OutcomeKind::ScheduledOnce,
            status: "scheduled",
            due_at: None,
            scheduled_at: Some(now + Duration::hours(6)),
            prepare_at: None,
            follow_up_at: None,
        },
        now,
        policy,
    )
    .unwrap();
    assert_eq!(up.reason, OutcomeTodoUpcomingReason::AutoRun);

    // 9 system tags coverage
    assert!(
        derive_library_system_tags(
            Some("application/pdf"),
            Some("a.pdf"),
            "direct_upload",
            false
        )
        .contains(&SYS_TAG_DOC.to_owned())
    );
    assert!(
        derive_library_system_tags(None, Some("deck.pptx"), "direct_upload", false)
            .contains(&SYS_TAG_SLIDES.to_owned())
    );
    assert!(
        derive_library_system_tags(None, Some("data.xlsx"), "direct_upload", false)
            .contains(&SYS_TAG_SHEET.to_owned())
    );
    assert!(
        derive_library_system_tags(Some("image/png"), Some("p.png"), "direct_upload", false)
            .contains(&SYS_TAG_IMAGE.to_owned())
    );
    assert!(
        derive_library_system_tags(None, Some("main.rs"), "direct_upload", false)
            .contains(&SYS_TAG_SITE_CODE.to_owned())
    );
    assert!(
        derive_library_system_tags(Some("video/mp4"), Some("v.mp4"), "direct_upload", false)
            .contains(&SYS_TAG_MEDIA.to_owned())
    );
    assert!(
        derive_library_system_tags(None, Some("bundle.zip"), "direct_upload", false)
            .contains(&SYS_TAG_ARCHIVE.to_owned())
    );
    let deliv = derive_library_system_tags(
        Some("text/markdown"),
        Some("out.md"),
        "outcome_output",
        true,
    );
    assert!(deliv.contains(&SYS_TAG_DELIVERABLE.to_owned()));
    assert!(deliv.contains(&SYS_TAG_LINKED.to_owned()));

    // Custom tag sys: rejection
    assert!(validate_and_normalize_custom_tags(&["sys:doc".to_owned()]).is_err());
    assert_eq!(
        validate_and_normalize_custom_tags(&[
            " q4 ".to_owned(),
            "q4".to_owned(),
            "finance".to_owned()
        ])
        .unwrap(),
        vec!["q4".to_owned(), "finance".to_owned()]
    );

    // Cursors roundtrip + invariant check
    let id = new_uuid_v7();
    let lib_cur = LibraryCursor {
        pinned: true,
        pinned_at: Some(now),
        ts: now,
        id,
    };
    let enc = lib_cur.encode().unwrap();
    assert!(!enc.contains('='));
    assert_eq!(LibraryCursor::decode(&enc).unwrap(), lib_cur);

    let bad_cur = LibraryCursor {
        pinned: true,
        pinned_at: None,
        ts: now,
        id,
    };
    assert!(bad_cur.encode().is_err());

    let o_cur = OutcomeListCursor {
        updated_at: now,
        id,
    };
    assert_eq!(OutcomeListCursor::decode(&o_cur.encode()).unwrap(), o_cur);

    let i_cur = OutcomeInboxCursor {
        priority: 3,
        available_at: now,
        id: format!("decision_pending:{id}"),
        snapshot_at: now,
    };
    assert_eq!(
        OutcomeInboxCursor::decode(&i_cur.encode().unwrap()).unwrap(),
        i_cur
    );
}

proptest! {
    #[test]
    fn prop_standard_outcome_status_priority_strict_monotonic(
        is_cancelled in any::<bool>(),
        is_accepted in any::<bool>(),
        is_paused in any::<bool>(),
        active_decisions in 0u32..3,
        unfinished_human_items in 0u32..3,
        completed_work_items in 0u32..4,
        failed_work_items in 0u32..3,
        active_work_items in 0u32..3,
        has_active_replan in any::<bool>(),
        has_active_planning_turn in any::<bool>(),
        contract_state in 0u8..5,
    ) {
        let latest_contract_status = match contract_state {
            0 => None,
            1 => Some(ContractRevisionStatus::Draft),
            2 => Some(ContractRevisionStatus::PendingApproval),
            3 => Some(ContractRevisionStatus::Approved),
            _ => Some(ContractRevisionStatus::Superseded),
        };
        let total_work_items = completed_work_items + failed_work_items + active_work_items;
        let facts = StandardOutcomeFacts {
            is_cancelled,
            is_accepted,
            is_paused,
            active_decisions,
            unfinished_human_items,
            total_work_items,
            completed_work_items,
            failed_work_items,
            active_work_items,
            has_active_replan,
            has_active_planning_turn,
            latest_contract_status,
        };
        let derived = derive_standard_outcome_status(&facts);
        prop_assert!(standard_status_priority(derived) <= 12);

        if is_cancelled {
            prop_assert_eq!(derived, "cancelled");
        } else if is_accepted {
            prop_assert_eq!(derived, "accepted");
        } else if is_paused {
            prop_assert_eq!(derived, "paused");
        } else if active_decisions > 0 {
            prop_assert_eq!(derived, "decision_pending");
        } else if unfinished_human_items > 0 {
            prop_assert_eq!(derived, "human_action_pending");
        }
    }
}
