//! Unit and proptest property suites for the 4 core pure-function state machines:
//! 1. Outcome contract & 5-tier credibility acceptance FSM
//! 2. Decision card FSM
//! 3. ControlLease screen control generation FSM
//! 4. BotHandover single-owner epoch FSM
//!
//! Also covers ChannelRound, space/ownership guards, and core DTO helpers.

use botseat_core::enums::{
    ChannelDeliveryStatus, ChannelRoundStatus, ContractRevisionStatus, DecisionStatus,
    EnterpriseLifecycle, EvidenceCredibility, JobQueueName, ReviewResult, SpacePolicyState,
    SpaceType, VerificationMethod,
};
use botseat_core::fsm::{
    BotHandoverEvent, BotHandoverFsm, BotHandoverState, ChannelRoundEvent, ChannelRoundFsm,
    ChannelRoundState, ContractRevisionEvent, ContractRevisionFsm, ContractRevisionState,
    ControlLeaseEvent, ControlLeaseFsm, ControlLeaseMode, ControlLeaseState, CriterionEvaluation,
    DecisionEvent, DecisionFsm, DecisionOption, DecisionState, OutcomeAcceptanceEvent,
    OutcomeAcceptanceFsm, OutcomeAcceptanceState, OutcomeAcceptanceStatus, OutcomeActor,
    pass_is_supported,
};
use botseat_core::ids::{new_id_string, new_uuid_v7};
use botseat_core::models::{EnqueueJob, ProductEvent};
use botseat_core::space::{OwnershipGuard, SpaceContext, SpacePolicyGuard};
use chrono::Utc;
use proptest::prelude::*;
use serde_json::json;

fn arb_actor() -> impl Strategy<Value = OutcomeActor> {
    (
        prop_oneof![Just("owner-1".to_owned()), Just("other-user".to_owned())],
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(user_id, is_bot, via_bot_handover_only)| OutcomeActor {
            user_id,
            is_bot,
            via_bot_handover_only,
        })
}

fn arb_contract_event() -> impl Strategy<Value = ContractRevisionEvent> {
    prop_oneof![
        Just(ContractRevisionEvent::SubmitForApproval),
        Just(ContractRevisionEvent::ReturnToDraft),
        arb_actor().prop_map(|actor| ContractRevisionEvent::Approve { actor }),
        Just(ContractRevisionEvent::Supersede),
        Just(ContractRevisionEvent::Close),
        arb_actor().prop_map(|actor| ContractRevisionEvent::UpdateSchedule { actor }),
    ]
}

fn arb_decision_event() -> impl Strategy<Value = DecisionEvent> {
    prop_oneof![
        Just(DecisionEvent::Present),
        (
            arb_actor(),
            prop_oneof![
                Just("opt-a".to_owned()),
                Just("opt-b".to_owned()),
                Just("forged-opt".to_owned()),
            ],
            1i32..=3i32,
        )
            .prop_map(|(actor, option_id, expected_contract_revision)| {
                DecisionEvent::Resolve {
                    actor,
                    option_id,
                    expected_contract_revision,
                }
            }),
        arb_actor().prop_map(|actor| DecisionEvent::Withdraw { actor }),
        Just(DecisionEvent::Expire),
    ]
}

fn arb_control_id() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("viewer-1".to_owned()),
        Just("viewer-2".to_owned()),
        Just("viewer-3".to_owned()),
    ]
}

fn arb_control_event() -> impl Strategy<Value = ControlLeaseEvent> {
    prop_oneof![
        (arb_control_id(), any::<bool>())
            .prop_map(|(control_id, force)| ControlLeaseEvent::BeginTakeover { control_id, force }),
        (arb_control_id(), 0u64..10u64).prop_map(|(control_id, generation)| {
            ControlLeaseEvent::BeginRelease {
                control_id,
                generation,
            }
        }),
        Just(ControlLeaseEvent::CommitPersist),
        Just(ControlLeaseEvent::AbortPersist),
        Just(ControlLeaseEvent::ForceClear),
    ]
}

fn arb_handover_event() -> impl Strategy<Value = BotHandoverEvent> {
    prop_oneof![
        Just(BotHandoverEvent::Freeze),
        Just(BotHandoverEvent::Unfreeze),
        Just(BotHandoverEvent::DrainRunsComplete),
        Just(BotHandoverEvent::Export),
        Just(BotHandoverEvent::RollbackExport),
        Just(BotHandoverEvent::FinalizeSourceCleanup),
        (
            prop_oneof![Just("emp-b".to_owned()), Just("emp-c".to_owned())],
            1i32..10i32,
        )
            .prop_map(
                |(target_owner, target_epoch)| BotHandoverEvent::StageImport {
                    target_owner,
                    target_epoch,
                }
            ),
        Just(BotHandoverEvent::CleanupStaged),
        any::<bool>().prop_map(|authority_committed| BotHandoverEvent::Activate {
            authority_committed,
        }),
    ]
}

proptest! {
    /// Property 1: Contract revision terminal states never regress, schedule updates never
    /// mutate revision/status, and non-owners/bots/handover-only users can never approve.
    #[test]
    fn prop_contract_revision_invariants(events in prop::collection::vec(arb_contract_event(), 1..40)) {
        let mut state = ContractRevisionState::new_draft("owner-1", 1);
        for ev in events {
            let was_terminal = state.is_terminal();
            let prev_status = state.status;
            let prev_rev = state.revision;
            let res = ContractRevisionFsm::transition(&state, &ev);

            if was_terminal {
                prop_assert!(res.is_err(), "Terminal contract must reject all transitions");
                continue;
            }

            match (&ev, &res) {
                (ContractRevisionEvent::Approve { actor }, Ok(next)) => {
                    prop_assert_eq!(actor.user_id.as_str(), "owner-1");
                    prop_assert!(!actor.is_bot);
                    prop_assert!(!actor.via_bot_handover_only);
                    prop_assert_eq!(next.status, ContractRevisionStatus::Approved);
                }
                (ContractRevisionEvent::UpdateSchedule { actor }, Ok(next)) => {
                    prop_assert_eq!(actor.user_id.as_str(), "owner-1");
                    prop_assert_eq!(next.status, prev_status);
                    prop_assert_eq!(next.revision, prev_rev);
                }
                _ => {}
            }

            if let Ok(next) = res {
                prop_assert_eq!(next.revision, prev_rev);
                state = next;
            }
        }
    }

    /// Property 2: Decision cards can resolve at most once, never accept forged options or
    /// non-owner resolutions, and terminal states never transition again.
    #[test]
    fn prop_decision_invariants(events in prop::collection::vec(arb_decision_event(), 1..40)) {
        let mut state = DecisionState::open(
            "owner-1",
            2,
            vec![
                DecisionOption {
                    option_id: "opt-a".to_owned(),
                    effect: "plan_only".to_owned(),
                    requires_snapshot: false,
                    has_snapshot: false,
                },
                DecisionOption {
                    option_id: "opt-b".to_owned(),
                    effect: "scope_change".to_owned(),
                    requires_snapshot: true,
                    has_snapshot: true,
                },
            ],
        )
        .unwrap();

        let mut resolved_count = 0u32;
        for ev in events {
            let was_terminal = state.is_terminal();
            let res = DecisionFsm::transition(&state, &ev);

            if was_terminal {
                prop_assert!(res.is_err(), "Terminal decision must reject all transitions");
                continue;
            }

            if let Ok(next) = res {
                if next.status == DecisionStatus::Resolved {
                    resolved_count += 1;
                    prop_assert!(matches!(
                        next.resolved_option_id.as_deref(),
                        Some("opt-a") | Some("opt-b")
                    ));
                    prop_assert_eq!(next.resolved_by.as_deref(), Some("owner-1"));
                }
                state = next;
            }
        }
        prop_assert!(resolved_count <= 1);
    }

    /// Property 3: ControlLease generation is strictly monotonic, at most one controller
    /// (either Agent OR one Viewer, never both) is authorized at any point, and stale
    /// generations are always rejected with `stale_control_generation`.
    #[test]
    fn prop_control_lease_single_controller_and_monotonic_generation(
        events in prop::collection::vec(arb_control_event(), 1..60)
    ) {
        let mut state = ControlLeaseState::default();
        for ev in events {
            let prev_gen = state.generation;
            let res = ControlLeaseFsm::transition(&state, &ev);
            if let Ok(next) = res {
                prop_assert!(next.generation >= prev_gen, "generation must never decrease");
                if matches!(ev, ControlLeaseEvent::CommitPersist) {
                    prop_assert_eq!(next.generation, prev_gen + 1);
                }

                let mut active_controllers = 0;
                if next.agent_may_input() {
                    active_controllers += 1;
                }
                for cid in ["viewer-1", "viewer-2", "viewer-3"] {
                    if next.authorize_viewer_input(cid, next.generation).is_ok() {
                        active_controllers += 1;
                    }
                    if next.generation > 0 {
                        let err = next
                            .authorize_viewer_input(cid, next.generation - 1)
                            .unwrap_err();
                        prop_assert_eq!(err.code(), "stale_control_generation");
                    }
                }
                if matches!(next.mode, ControlLeaseMode::Transitioning { .. }) {
                    prop_assert_eq!(active_controllers, 0);
                } else {
                    prop_assert_eq!(active_controllers, 1);
                }
                state = next;
            }
        }
    }

    /// Property 4: BotHandover epoch never decreases, export requires Frozen with 0 active runs,
    /// activation strictly advances epoch, and former owner loses access at old epoch.
    #[test]
    fn prop_bot_handover_epoch_monotonic_and_zero_dual_control(
        initial_runs in 0u32..3u32,
        events in prop::collection::vec(arb_handover_event(), 1..40),
    ) {
        let mut state = BotHandoverState::active_enterprise("emp-a", 1);
        state.active_runs = initial_runs;

        for ev in events {
            let prev_epoch = state.ownership_epoch;
            let prev_lifecycle = state.lifecycle;
            let prev_runs = state.active_runs;
            let res = BotHandoverFsm::transition(&state, &ev);

            if let Ok(next) = res {
                prop_assert!(next.ownership_epoch >= prev_epoch);
                if matches!(ev, BotHandoverEvent::Export) {
                    prop_assert_eq!(prev_lifecycle, EnterpriseLifecycle::Frozen);
                    prop_assert_eq!(prev_runs, 0);
                    prop_assert_eq!(next.lifecycle, EnterpriseLifecycle::HandoverPending);
                }
                if matches!(ev, BotHandoverEvent::Activate { .. }) {
                    prop_assert!(next.ownership_epoch > prev_epoch);
                    prop_assert_eq!(next.lifecycle, EnterpriseLifecycle::Active);
                    prop_assert!(OwnershipGuard::check_bot_owner(
                        &next.owner_user_id,
                        &next.owner_user_id,
                        prev_epoch,
                        next.ownership_epoch,
                        next.lifecycle,
                    ).is_err());
                }
                state = next;
            }
        }
    }
}

#[test]
fn outcome_contract_and_acceptance_all_branches_covered() {
    let owner = OutcomeActor::owner("owner-1");
    let c1 = new_uuid_v7();
    let c2 = new_uuid_v7();
    let c3 = new_uuid_v7();

    // ContractRevisionFsm: full lifecycle + invalid branches
    let draft = ContractRevisionState::new_draft("owner-1", 1);
    assert!(ContractRevisionFsm::transition(&draft, &ContractRevisionEvent::Supersede).is_err());
    let pending =
        ContractRevisionFsm::transition(&draft, &ContractRevisionEvent::SubmitForApproval).unwrap();
    let back_to_draft =
        ContractRevisionFsm::transition(&pending, &ContractRevisionEvent::ReturnToDraft).unwrap();
    assert_eq!(back_to_draft.status, ContractRevisionStatus::Draft);
    let pending2 =
        ContractRevisionFsm::transition(&back_to_draft, &ContractRevisionEvent::SubmitForApproval)
            .unwrap();
    let approved = ContractRevisionFsm::transition(
        &pending2,
        &ContractRevisionEvent::Approve {
            actor: owner.clone(),
        },
    )
    .unwrap();
    let sched_updated = ContractRevisionFsm::transition(
        &approved,
        &ContractRevisionEvent::UpdateSchedule {
            actor: owner.clone(),
        },
    )
    .unwrap();
    assert_eq!(sched_updated.revision, 1);
    assert_eq!(sched_updated.schedule_revision, 2);

    let superseded =
        ContractRevisionFsm::transition(&sched_updated, &ContractRevisionEvent::Supersede).unwrap();
    assert!(superseded.is_terminal());
    assert!(ContractRevisionFsm::transition(&superseded, &ContractRevisionEvent::Close).is_err());

    let closed = ContractRevisionFsm::transition(&draft, &ContractRevisionEvent::Close).unwrap();
    assert!(closed.is_terminal());

    // 5-tier credibility helper
    assert!(!pass_is_supported(
        VerificationMethod::DeterministicCheck,
        &[
            EvidenceCredibility::AgentReport,
            EvidenceCredibility::AiPrereview,
        ],
        true,
    ));
    assert!(pass_is_supported(
        VerificationMethod::HumanReview,
        &[EvidenceCredibility::AiPrereview],
        true,
    ));
    assert!(!pass_is_supported(
        VerificationMethod::HumanReview,
        &[EvidenceCredibility::AiPrereview],
        false,
    ));
    assert!(pass_is_supported(
        VerificationMethod::DeterministicCheck,
        &[EvidenceCredibility::DeterministicCheck],
        false,
    ));

    // OutcomeAcceptanceFsm: unapproved contract, blocking work, unverified waiver, incomplete review, cancel
    let mut state = OutcomeAcceptanceState {
        outcome_owner_id: "owner-1".to_owned(),
        contract_revision: 1,
        contract_status: ContractRevisionStatus::Draft,
        acceptance_status: OutcomeAcceptanceStatus::InProgress,
        unfinished_work_items: 1,
        unresolved_decisions: 0,
        unfinished_human_cards: 0,
        criteria: vec![
            CriterionEvaluation {
                criterion_id: c1,
                required: true,
                verification_method: VerificationMethod::DeterministicCheck,
                review_result: Some(ReviewResult::Pass),
                user_confirmed: false,
                waived_by_approved_successor: false,
                evidence_credibilities: vec![EvidenceCredibility::AgentReport],
            },
            CriterionEvaluation {
                criterion_id: c2,
                required: false,
                verification_method: VerificationMethod::HumanReview,
                review_result: None,
                user_confirmed: false,
                waived_by_approved_successor: false,
                evidence_credibilities: vec![],
            },
            CriterionEvaluation {
                criterion_id: c3,
                required: true,
                verification_method: VerificationMethod::HumanReview,
                review_result: Some(ReviewResult::WaivedByApprovedChange),
                user_confirmed: false,
                waived_by_approved_successor: false,
                evidence_credibilities: vec![],
            },
        ],
        rework_count: 0,
    };

    // Unapproved contract -> Accept and Rework both fail
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::Accept {
                actor: owner.clone()
            }
        )
        .unwrap_err()
        .code(),
        "contract_revision_not_approved"
    );
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::RequestRework {
                actor: owner.clone()
            }
        )
        .unwrap_err()
        .code(),
        "rework_not_allowed"
    );

    // Approved contract but blocking work -> 409 outcome_has_blocking_work
    state.contract_status = ContractRevisionStatus::Approved;
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::Accept {
                actor: owner.clone()
            }
        )
        .unwrap_err()
        .code(),
        "outcome_has_blocking_work"
    );

    // Clear blocking work -> evidence_missing on c1
    state.unfinished_work_items = 0;
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::Accept {
                actor: owner.clone()
            }
        )
        .unwrap_err()
        .code(),
        "evidence_missing"
    );

    // Satisfy c1 -> waiver_unverified on c3
    state.criteria[0].evidence_credibilities = vec![EvidenceCredibility::DeterministicCheck];
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::Accept {
                actor: owner.clone()
            }
        )
        .unwrap_err()
        .code(),
        "waiver_unverified"
    );

    // Fail result on c3 -> review_incomplete
    state.criteria[2].review_result = Some(ReviewResult::Fail);
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::Accept {
                actor: owner.clone()
            }
        )
        .unwrap_err()
        .code(),
        "review_incomplete"
    );

    // Properly waived c3 -> handover successor still gets 403
    state.criteria[2].review_result = Some(ReviewResult::WaivedByApprovedChange);
    state.criteria[2].waived_by_approved_successor = true;
    assert_eq!(
        OutcomeAcceptanceFsm::transition(
            &state,
            &OutcomeAcceptanceEvent::Accept {
                actor: OutcomeActor {
                    user_id: "owner-1".to_owned(),
                    is_bot: false,
                    via_bot_handover_only: true,
                }
            }
        )
        .unwrap_err()
        .code(),
        "outcome_acceptance_forbidden"
    );

    // Rework + Accept + Terminal rejection
    let reworked = OutcomeAcceptanceFsm::transition(
        &state,
        &OutcomeAcceptanceEvent::RequestRework {
            actor: owner.clone(),
        },
    )
    .unwrap();
    assert_eq!(reworked.rework_count, 1);

    let accepted = OutcomeAcceptanceFsm::transition(
        &reworked,
        &OutcomeAcceptanceEvent::Accept {
            actor: owner.clone(),
        },
    )
    .unwrap();
    assert_eq!(
        accepted.acceptance_status,
        OutcomeAcceptanceStatus::Accepted
    );
    assert!(
        OutcomeAcceptanceFsm::transition(
            &accepted,
            &OutcomeAcceptanceEvent::Accept {
                actor: owner.clone()
            }
        )
        .is_err()
    );

    // Cancel path
    let cancelled =
        OutcomeAcceptanceFsm::transition(&state, &OutcomeAcceptanceEvent::Cancel { actor: owner })
            .unwrap();
    assert_eq!(
        cancelled.acceptance_status,
        OutcomeAcceptanceStatus::Cancelled
    );
}

#[test]
fn decision_control_lease_handover_and_channel_round_edge_branches() {
    let owner = OutcomeActor::owner("owner-1");

    // DecisionState::open validation branches
    assert_eq!(
        DecisionState::open("owner-1", 1, vec![])
            .unwrap_err()
            .code(),
        "decision_options_empty"
    );
    assert_eq!(
        DecisionState::open(
            "owner-1",
            1,
            vec![DecisionOption {
                option_id: "scope".to_owned(),
                effect: "scope_change".to_owned(),
                requires_snapshot: true,
                has_snapshot: false,
            }]
        )
        .unwrap_err()
        .code(),
        "decision_option_snapshot_missing"
    );

    let d0 = DecisionState::open(
        "owner-1",
        1,
        vec![DecisionOption {
            option_id: "ok".to_owned(),
            effect: "plan_only".to_owned(),
            requires_snapshot: false,
            has_snapshot: false,
        }],
    )
    .unwrap();
    let d_pres = DecisionFsm::transition(&d0, &DecisionEvent::Present).unwrap();
    let d_pres2 = DecisionFsm::transition(&d_pres, &DecisionEvent::Present).unwrap();
    assert_eq!(d_pres2.status, DecisionStatus::Presented);
    let d_withdrawn = DecisionFsm::transition(
        &d_pres2,
        &DecisionEvent::Withdraw {
            actor: owner.clone(),
        },
    )
    .unwrap();
    assert_eq!(d_withdrawn.status, DecisionStatus::Withdrawn);
    assert!(DecisionFsm::transition(&d_withdrawn, &DecisionEvent::Expire).is_err());

    let d_expired = DecisionFsm::transition(&d0, &DecisionEvent::Expire).unwrap();
    assert_eq!(d_expired.status, DecisionStatus::Expired);

    // ControlLeaseFsm edge branches: active_viewer, overflow, invalid transitions
    let s0 = ControlLeaseState::default();
    assert_eq!(s0.active_viewer(), None);
    assert!(ControlLeaseFsm::transition(&s0, &ControlLeaseEvent::CommitPersist).is_err());
    assert!(ControlLeaseFsm::transition(&s0, &ControlLeaseEvent::AbortPersist).is_err());

    let s1 = ControlLeaseFsm::transition(
        &s0,
        &ControlLeaseEvent::BeginTakeover {
            control_id: "viewer-a".to_owned(),
            force: false,
        },
    )
    .unwrap();
    assert_eq!(s1.active_viewer(), None);
    assert_eq!(
        ControlLeaseFsm::transition(
            &s1,
            &ControlLeaseEvent::BeginTakeover {
                control_id: "viewer-b".to_owned(),
                force: true,
            }
        )
        .unwrap_err()
        .code(),
        "screen_control_transitioning"
    );
    let s_aborted = ControlLeaseFsm::transition(&s1, &ControlLeaseEvent::AbortPersist).unwrap();
    assert_eq!(s_aborted.generation, 0);

    let s2 = ControlLeaseFsm::transition(&s1, &ControlLeaseEvent::CommitPersist).unwrap();
    assert_eq!(s2.active_viewer(), Some("viewer-a"));
    assert_eq!(
        ControlLeaseFsm::transition(
            &s2,
            &ControlLeaseEvent::BeginTakeover {
                control_id: "viewer-b".to_owned(),
                force: false,
            }
        )
        .unwrap_err()
        .code(),
        "screen_control_busy"
    );

    let s_release_begin = ControlLeaseFsm::transition(
        &s2,
        &ControlLeaseEvent::BeginRelease {
            control_id: "viewer-a".to_owned(),
            generation: 1,
        },
    )
    .unwrap();
    let s_release_abort =
        ControlLeaseFsm::transition(&s_release_begin, &ControlLeaseEvent::AbortPersist).unwrap();
    assert_eq!(s_release_abort.active_viewer(), Some("viewer-a"));
    let s_released =
        ControlLeaseFsm::transition(&s_release_begin, &ControlLeaseEvent::CommitPersist).unwrap();
    assert!(s_released.agent_may_input());
    assert_eq!(s_released.generation, 2);

    // Overflow checks for CommitPersist and ForceClear
    let max_trans = ControlLeaseState {
        generation: u64::MAX,
        mode: ControlLeaseMode::Transitioning {
            previous_owner: None,
            target_owner: Some("viewer-a".to_owned()),
        },
    };
    assert_eq!(
        ControlLeaseFsm::transition(&max_trans, &ControlLeaseEvent::CommitPersist)
            .unwrap_err()
            .code(),
        "generation_overflow"
    );
    assert_eq!(
        ControlLeaseFsm::transition(&max_trans, &ControlLeaseEvent::ForceClear)
            .unwrap_err()
            .code(),
        "generation_overflow"
    );

    // BotHandoverFsm edge branches (personal blocked, empty target, export/activate guards)
    let personal = BotHandoverState::personal("owner-1");
    assert_eq!(
        BotHandoverFsm::transition(&personal, &BotHandoverEvent::Freeze)
            .unwrap_err()
            .code(),
        "personal_bot_enterprise_action_forbidden"
    );
    let ent = BotHandoverState::active_enterprise("emp-a", 1);
    assert_eq!(
        BotHandoverFsm::transition(
            &ent,
            &BotHandoverEvent::StageImport {
                target_owner: "   ".to_owned(),
                target_epoch: 2,
            }
        )
        .unwrap_err()
        .code(),
        "handover_assignee_invalid"
    );

    // ChannelRoundFsm error branches
    let b1 = new_uuid_v7();
    let r0 = ChannelRoundState::queued(vec![b1]).unwrap();
    assert_eq!(
        ChannelRoundFsm::transition(&r0, &ChannelRoundEvent::CompleteCurrentDelivery)
            .unwrap_err()
            .code(),
        "delivery_not_processing"
    );
    assert_eq!(
        ChannelRoundFsm::transition(&r0, &ChannelRoundEvent::FailCurrentDelivery)
            .unwrap_err()
            .code(),
        "delivery_not_processing"
    );
    let mut bad_ord = r0.clone();
    bad_ord.current_ordinal = -1;
    assert_eq!(
        ChannelRoundFsm::transition(&bad_ord, &ChannelRoundEvent::StartNextDelivery)
            .unwrap_err()
            .code(),
        "invalid_round_ordinal"
    );
    let mut already_done_slot = r0.clone();
    already_done_slot.deliveries[0].status = ChannelDeliveryStatus::Completed;
    assert_eq!(
        ChannelRoundFsm::transition(&already_done_slot, &ChannelRoundEvent::SkipCurrentDelivery)
            .unwrap_err()
            .code(),
        "delivery_already_finalized"
    );
    let r_skip_all =
        ChannelRoundFsm::transition(&r0, &ChannelRoundEvent::SkipCurrentDelivery).unwrap();
    assert_eq!(r_skip_all.status, ChannelRoundStatus::Completed);

    // Core DTO & Guard helper coverage
    let id_str = new_id_string();
    assert_eq!(id_str.len(), 36);
    let ev = ProductEvent {
        sequence: 42,
        topic: "goal.updated".to_owned(),
        entity_id: None,
        payload: json!({}),
        created_at: Utc::now(),
    };
    assert_eq!(ev.sequence_string(), "42");
    let job = EnqueueJob::new(JobQueueName::Outcome, json!({"a": 1}));
    assert_eq!(job.max_attempts, 5);
    assert_eq!(format!("{}", SpaceType::Enterprise), "enterprise");

    for (policy, expected_code) in [
        (SpacePolicyState::Revoked, "enterprise_session_revoked"),
        (
            SpacePolicyState::RestrictedExpired,
            "enterprise_restricted_expired",
        ),
        (SpacePolicyState::Exiting, "enterprise_exiting"),
    ] {
        let ctx = SpaceContext::enterprise("e1", "u1", policy);
        assert_eq!(
            SpacePolicyGuard::check_enterprise_hub_ready(&ctx, true)
                .unwrap_err()
                .code(),
            expected_code
        );
    }
    assert!(
        SpacePolicyGuard::check_enterprise_client_capabilities(
            &SpaceContext::personal("u1"),
            &[],
            &[],
        )
        .is_ok()
    );
    assert_eq!(
        SpacePolicyGuard::check_enterprise_client_capabilities(
            &SpaceContext::enterprise("e1", "u1", SpacePolicyState::Active),
            &[],
            &["custom_enterprise_cap_v2".to_owned()],
        )
        .unwrap_err()
        .http_status(),
        426
    );
    assert_eq!(
        OwnershipGuard::check_bot_owner("u1", "u1", 1, 1, EnterpriseLifecycle::Frozen)
            .unwrap_err()
            .code(),
        "bot_frozen"
    );
    assert_eq!(
        OwnershipGuard::check_bot_owner("u1", "u1", 1, 1, EnterpriseLifecycle::HandoverPending)
            .unwrap_err()
            .code(),
        "handover_in_progress"
    );
}
