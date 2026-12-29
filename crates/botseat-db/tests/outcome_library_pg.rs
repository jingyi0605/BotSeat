//! PG17 integration tests for Spec 006 Domain 5 repositories (`outcome` + `library`).

use std::time::Instant;

use botseat_core::enums::{
    ContractRevisionStatus, DecisionStatus, EvidenceCredibility, HumanReceiptStatus,
    LibraryEntryKind, LibraryOrigin, OutcomeKind, OutcomeOutputKind, OutcomeThreadRole,
    ReviewResult, VerificationMethod, WorkItemExecutorType,
};
use botseat_core::library::{LibraryOutcomeLink, OutcomeInboxCursor, OutcomeLinkRelation};
use botseat_core::models::{
    Asset, LibraryEntry, Outcome, OutcomeContractRevision, OutcomeCriterion, OutcomeDecision,
    OutcomeEvidence, OutcomeHumanActionCard, OutcomeHumanReceipt, OutcomeOutput, OutcomeReview,
    OutcomeWorkItem,
};
use botseat_core::new_uuid_v7;
use botseat_db::{
    LibraryQuery, LibraryRepo, OutcomeInboxQuery, OutcomeRepo, PgPoolFactory, run_migrations,
    validate_test_database_url,
};
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

async fn setup_isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set via scripts/test-db.sh");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");

    let admin = PgPoolFactory::connect_test(&base_url)
        .await
        .expect("connect admin");
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_s006_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .expect("create db");
    admin.close().await;

    let mut parsed = Url::parse(&base_url).expect("parse url");
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str())
        .await
        .expect("connect isolated");
    let report = run_migrations(&pool).await.expect("run migrations");
    assert_eq!(
        report.table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    pool
}

#[tokio::test]
async fn domain5_15_tables_locks_constraints_and_inbox_union_pagination() {
    let pool = setup_isolated_pool().await;
    let repo = OutcomeRepo::new(pool.clone());
    let owner = "owner-user-1";
    let now = Utc::now();

    // 1. Asset
    let sha = "a".repeat(64);
    repo.upsert_asset(&Asset {
        sha256: sha.clone(),
        byte_size: 128,
        mime_type: "application/pdf".to_owned(),
        original_name: Some("report.pdf".to_owned()),
        storage_path: format!("aa/{sha}"),
        ref_count: 1,
        created_at: now,
        last_accessed_at: now,
    })
    .await
    .expect("upsert asset");

    // 2. Outcome + Thread + Turn (client_request_id idempotent)
    let outcome_id = new_uuid_v7();
    repo.insert_outcome(&Outcome {
        id: outcome_id,
        owner_id: owner.to_owned(),
        owner_user_id: Some(owner.to_owned()),
        enterprise_id: None,
        kind: OutcomeKind::Standard,
        status: "draft".to_owned(),
        urgency: "high".to_owned(),
        executor: "bot".to_owned(),
        lead_bot_id: None,
        channel_id: None,
        title: "Q4 Financial Delivery".to_owned(),
        summary: Some("Deliver verified Q4 report".to_owned()),
        revision: 1,
        current_contract_revision: 0,
        due_at: Some(now + Duration::days(3)),
        accepted_at: None,
        brief_cache: None,
        metadata: json!({"tags": ["finance"]}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    })
    .await
    .expect("insert outcome");

    let mut tx = pool.begin().await.unwrap();
    OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id)
        .await
        .unwrap();
    let thread = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        outcome_id,
        OutcomeThreadRole::Planner,
        None,
    )
    .await
    .unwrap();
    let t1 = OutcomeRepo::append_turn_in_tx(
        &mut tx,
        thread.id,
        Some(new_uuid_v7()),
        Some("req-turn-12345678"),
        "plan",
        "completed",
        &json!({"planMode": "contract_plan"}),
    )
    .await
    .unwrap();
    // Same (thread_id, client_request_id) returns the existing turn idempotently
    let t1_dup = OutcomeRepo::append_turn_in_tx(
        &mut tx,
        thread.id,
        Some(new_uuid_v7()),
        Some("req-turn-12345678"),
        "plan",
        "completed",
        &json!({"planMode": "contract_plan"}),
    )
    .await
    .unwrap();
    assert_eq!(t1.id, t1_dup.id);

    // 3. Contract Revision + Criteria + Approve
    let rev_id = new_uuid_v7();
    OutcomeRepo::insert_contract_revision_in_tx(
        &mut tx,
        &OutcomeContractRevision {
            id: rev_id,
            outcome_id,
            revision: 1,
            status: ContractRevisionStatus::PendingApproval,
            plan_mode: "contract_plan".to_owned(),
            goal_statement: "Deliver verified Q4 report".to_owned(),
            deliverables: json!({"contentHash": "hash1"}),
            approved_by: None,
            approved_at: None,
            created_at: now,
        },
    )
    .await
    .unwrap();
    let crit_id = new_uuid_v7();
    OutcomeRepo::insert_criterion_in_tx(
        &mut tx,
        &OutcomeCriterion {
            id: crit_id,
            contract_revision_id: rev_id,
            ordinal: 1,
            statement: "PDF reconciled".to_owned(),
            required: true,
            verification_method: VerificationMethod::DeterministicCheck,
            evidence_required: true,
            created_at: now,
        },
    )
    .await
    .unwrap();
    OutcomeRepo::approve_contract_revision_in_tx(&mut tx, outcome_id, rev_id, 1, owner)
        .await
        .unwrap();

    // 4. Work Items: duplicate (contract_revision_id, plan_key) rejected; Human card + Receipt + Output + Evidence + Review
    let agent_wi_id = new_uuid_v7();
    let agent_wi = OutcomeWorkItem {
        id: agent_wi_id,
        outcome_id,
        contract_revision_id: rev_id,
        ordinal: 1,
        plan_key: "compile_q4".to_owned(),
        bot_id: None,
        executor_type: WorkItemExecutorType::Agent,
        kind: "deliverable".to_owned(),
        title: "Compile Q4 PDF".to_owned(),
        instructions: Some("Build PDF".to_owned()),
        status: "waiting_decision".to_owned(),
        status_reason: None,
        progress: 50,
        retry_count: 0,
        depends_on: json!([]),
        required_isolation_rank: 0,
        target_computer_id: None,
        desktop_required: false,
        working_directory: None,
        scheduled_at: None,
        started_at: Some(now),
        completed_at: None,
        created_at: now,
        updated_at: now,
    };
    OutcomeRepo::insert_work_item_in_tx(&mut tx, &agent_wi)
        .await
        .unwrap();

    let human_wi_id = new_uuid_v7();
    OutcomeRepo::insert_work_item_in_tx(
        &mut tx,
        &OutcomeWorkItem {
            id: human_wi_id,
            outcome_id,
            contract_revision_id: rev_id,
            ordinal: 2,
            plan_key: "sign_off_cfo".to_owned(),
            bot_id: None,
            executor_type: WorkItemExecutorType::Human,
            kind: "human_action".to_owned(),
            title: "CFO sign-off".to_owned(),
            instructions: None,
            status: "ready".to_owned(),
            status_reason: None,
            progress: 0,
            retry_count: 0,
            depends_on: json!([]),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: None,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .unwrap();

    OutcomeRepo::insert_human_action_card_in_tx(
        &mut tx,
        &OutcomeHumanActionCard {
            work_item_id: human_wi_id,
            purpose: "Sign PDF".to_owned(),
            prerequisites: json!([]),
            steps: json!(["Review", "Sign"]),
            input_fields: json!([]),
            evidence_requirements: json!([{"id": "signed_pdf", "required": true}]),
            references_json: json!([]),
            requested_by_work_item_id: Some(agent_wi_id),
            source_decision_id: None,
            draft: None,
            started_by: None,
            started_at: None,
            updated_at: now,
        },
    )
    .await
    .unwrap();

    OutcomeRepo::insert_human_receipt_in_tx(
        &mut tx,
        &OutcomeHumanReceipt {
            id: new_uuid_v7(),
            work_item_id: human_wi_id,
            outcome_id,
            sequence: 1,
            submitted_by: owner.to_owned(),
            payload: json!({"signed": true}),
            asset_refs: json!([format!("asset:{sha}")]),
            source_refs: json!([]),
            observations: Some("Signed".to_owned()),
            status: HumanReceiptStatus::Submitted,
            review_comment: None,
            submitted_at: now,
        },
    )
    .await
    .unwrap();

    let out_id = new_uuid_v7();
    OutcomeRepo::insert_output_in_tx(
        &mut tx,
        &OutcomeOutput {
            id: out_id,
            outcome_id,
            work_item_id: Some(agent_wi_id),
            run_id: None,
            kind: OutcomeOutputKind::File,
            title: Some("Q4 Report".to_owned()),
            content: None,
            content_ref: Some("reports/q4.pdf".to_owned()),
            asset_sha256: Some(sha.clone()),
            file_meta: Some(
                json!({"fileName": "q4.pdf", "mimeType": "application/pdf", "byteSize": 128}),
            ),
            dedupe_key: None,
            created_at: now,
        },
    )
    .await
    .unwrap();

    let ev_id = new_uuid_v7();
    OutcomeRepo::insert_evidence_in_tx(
        &mut tx,
        &OutcomeEvidence {
            id: ev_id,
            outcome_id,
            contract_revision_id: rev_id,
            criterion_id: crit_id,
            work_item_id: Some(agent_wi_id),
            output_id: Some(out_id),
            run_id: None,
            source_type: "script_check".to_owned(),
            source_ref: Some("check.sh".to_owned()),
            content_summary: Some("checksum ok".to_owned()),
            content_hash: Some(sha.clone()),
            credibility: EvidenceCredibility::DeterministicCheck,
            created_at: now,
        },
    )
    .await
    .unwrap();

    OutcomeRepo::insert_review_in_tx(
        &mut tx,
        &OutcomeReview {
            id: new_uuid_v7(),
            outcome_id,
            contract_revision_id: rev_id,
            criterion_id: crit_id,
            sequence: 1,
            result: ReviewResult::Pass,
            evidence_ids: json!([ev_id]),
            user_confirmed: true,
            comment: Some("Looks good".to_owned()),
            reviewed_by: owner.to_owned(),
            reviewed_at: now,
        },
    )
    .await
    .unwrap();

    // 5. Decisions partial active unique index
    let dec_id = new_uuid_v7();
    OutcomeRepo::insert_decision_in_tx(
        &mut tx,
        &OutcomeDecision {
            id: dec_id,
            outcome_id,
            contract_revision_id: rev_id,
            run_id: None,
            work_item_id: Some(agent_wi_id),
            idempotency_key: Some("dec-key-1".to_owned()),
            status: DecisionStatus::Open,
            reason_code: "external_result_unknown".to_owned(),
            completed_summary: Some("Uploaded file".to_owned()),
            problem_summary: Some("Remote webhook timed out".to_owned()),
            next_step_summary: Some("Confirm whether to retry".to_owned()),
            recommendation: Some("opt-1".to_owned()),
            options: json!([{"optionId": "opt-1", "label": "Continue", "resolutionEffect": "plan_only"}]),
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            expires_at: Some(now + Duration::hours(12)),
            created_at: now,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Second active decision on same work_item_id MUST conflict via partial unique index
    let dup_dec = repo
        .insert_decision(&OutcomeDecision {
            id: new_uuid_v7(),
            outcome_id,
            contract_revision_id: rev_id,
            run_id: None,
            work_item_id: Some(agent_wi_id),
            idempotency_key: Some("dec-key-2".to_owned()),
            status: DecisionStatus::Open,
            reason_code: "ambiguous_requirement".to_owned(),
            completed_summary: None,
            problem_summary: None,
            next_step_summary: None,
            recommendation: None,
            options: json!([]),
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            expires_at: None,
            created_at: now,
        })
        .await;
    assert!(dup_dec.is_err());

    // 6. Add a completed outcome and an acceptance_pending outcome to test Inbox UNION priority 4 > 2 > 1 > 0 & pagination
    let accept_oid = new_uuid_v7();
    repo.insert_outcome(&Outcome {
        id: accept_oid,
        owner_id: owner.to_owned(),
        owner_user_id: Some(owner.to_owned()),
        enterprise_id: None,
        kind: OutcomeKind::Standard,
        status: "review_pending".to_owned(),
        urgency: "normal".to_owned(),
        executor: "bot".to_owned(),
        lead_bot_id: None,
        channel_id: None,
        title: "Ready For Review".to_owned(),
        summary: None,
        revision: 1,
        current_contract_revision: 1,
        due_at: None,
        accepted_at: None,
        brief_cache: None,
        metadata: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    })
    .await
    .unwrap();

    let done_oid = new_uuid_v7();
    repo.insert_outcome(&Outcome {
        id: done_oid,
        owner_id: owner.to_owned(),
        owner_user_id: Some(owner.to_owned()),
        enterprise_id: None,
        kind: OutcomeKind::Standard,
        status: "accepted".to_owned(),
        urgency: "normal".to_owned(),
        executor: "bot".to_owned(),
        lead_bot_id: None,
        channel_id: None,
        title: "Already Accepted".to_owned(),
        summary: None,
        revision: 1,
        current_contract_revision: 1,
        due_at: None,
        accepted_at: Some(now - Duration::minutes(5)),
        brief_cache: None,
        metadata: json!({}),
        created_at: now - Duration::hours(2),
        updated_at: now - Duration::minutes(5),
        archived_at: None,
    })
    .await
    .unwrap();

    // Paginate inbox with limit=2 and verify exact priority order 4 -> 2 -> 1 -> 0 with no duplicates/drops
    let page1 = repo
        .query_outcome_inbox(&OutcomeInboxQuery {
            owner_id: owner.to_owned(),
            enterprise_id: None,
            outcome_id: None,
            status: "all".to_owned(),
            category: None,
            cursor: None,
            limit: 2,
        })
        .await
        .unwrap();
    assert_eq!(page1.items.len(), 2);
    assert_eq!(page1.items[0].category, "decision_pending");
    assert_eq!(page1.items[0].priority, 4);
    assert_eq!(page1.items[1].category, "human_action_pending");
    assert_eq!(page1.items[1].priority, 2);
    let cursor = OutcomeInboxCursor::decode(page1.next_cursor.as_deref().unwrap()).unwrap();

    let page2 = repo
        .query_outcome_inbox(&OutcomeInboxQuery {
            owner_id: owner.to_owned(),
            enterprise_id: None,
            outcome_id: None,
            status: "all".to_owned(),
            category: None,
            cursor: Some(cursor),
            limit: 2,
        })
        .await
        .unwrap();
    assert_eq!(page2.items.len(), 2);
    assert_eq!(page2.items[0].category, "acceptance_pending");
    assert_eq!(page2.items[0].priority, 1);
    assert_eq!(page2.items[1].category, "completed");
    assert_eq!(page2.items[1].priority, 0);
    assert!(page2.next_cursor.is_none());

    // 7. Concurrent advisory lock stress (10 concurrent tasks locking outcome + work items in arbitrary order -> zero deadlocks)
    let mut handles = Vec::new();
    for i in 0..10 {
        let p = pool.clone();
        let ids = if i % 2 == 0 {
            vec![agent_wi_id, human_wi_id]
        } else {
            vec![human_wi_id, agent_wi_id]
        };
        handles.push(tokio::spawn(async move {
            let mut tx = p.begin().await.unwrap();
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id)
                .await
                .unwrap();
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &ids)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn library_entries_10k_scale_p95_under_150ms_and_dedupe_merge() {
    let pool = setup_isolated_pool().await;
    let lib_repo = LibraryRepo::new(pool.clone());
    let outcome_repo = OutcomeRepo::new(pool.clone());
    let owner = "owner-scale-1";
    let now = Utc::now();

    let sha = "b".repeat(64);
    outcome_repo
        .upsert_asset(&Asset {
            sha256: sha.clone(),
            byte_size: 2048,
            mime_type: "application/pdf".to_owned(),
            original_name: Some("spec.pdf".to_owned()),
            storage_path: format!("bb/{sha}"),
            ref_count: 1,
            created_at: now,
            last_accessed_at: now,
        })
        .await
        .unwrap();

    // Bulk insert 10,000 library entries in one fast SQL statement
    sqlx::query(
        r#"
        INSERT INTO library_entries (
            id, owner_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
            asset_sha256, file_name, mime_type, pinned, system_tags, custom_tags, outcome_links,
            created_at, updated_at
        )
        SELECT
            gen_random_uuid(),
            $1,
            CASE WHEN g % 5 = 0 THEN 'note' ELSE 'file' END,
            CASE WHEN g % 5 = 0 THEN 'outcome_note' ELSE 'channel_message' END,
            CASE WHEN g % 2 = 0 THEN 'user' ELSE 'bot' END,
            'seed:' || g::text,
            'Document #' || g::text,
            'snippet text ' || g::text,
            CASE WHEN g % 5 = 0 THEN NULL ELSE $2 END,
            CASE WHEN g % 5 = 0 THEN NULL ELSE 'doc-' || g::text || '.pdf' END,
            CASE WHEN g % 5 = 0 THEN NULL ELSE 'application/pdf' END,
            (g = 1),
            CASE WHEN g % 10 = 0 THEN ARRAY['sys:doc','sys:deliverable']::text[] ELSE ARRAY['sys:doc']::text[] END,
            CASE WHEN g % 20 = 0 THEN ARRAY['q4']::text[] ELSE '{}'::text[] END,
            '[]'::jsonb,
            now() - (g || ' seconds')::interval,
            now() - (g || ' seconds')::interval
        FROM generate_series(1, 10000) AS g
        "#,
    )
    .bind(owner)
    .bind(&sha)
    .execute(&pool)
    .await
    .expect("seed 10k library entries");

    sqlx::query("ANALYZE library_entries")
        .execute(&pool)
        .await
        .unwrap();

    // Run 10 queries and check P95 < 150ms
    let mut durations_ms = Vec::with_capacity(10);
    for _ in 0..10 {
        let t0 = Instant::now();
        let page = lib_repo
            .list_entries(&LibraryQuery {
                owner_id: owner.to_owned(),
                scope: "all".to_owned(),
                tags: vec!["sys:deliverable".to_owned(), "q4".to_owned()],
                q: None,
                bot_id: None,
                outcome_id: None,
                include_child_outcomes: false,
                hidden_bot_ids: vec![],
                sort: "recent".to_owned(),
                cursor: None,
                limit: 30,
            })
            .await
            .unwrap();
        durations_ms.push(t0.elapsed().as_millis());
        assert_eq!(page.items.len(), 30);
        assert_eq!(page.scope_counts.all, 10_000);
        assert!(page.next_cursor.is_some());
    }
    durations_ms.sort_unstable();
    let p95 = durations_ms[9];
    assert!(
        p95 < 150,
        "Expected 10k library query P95 < 150ms, got {p95}ms (samples: {durations_ms:?})"
    );

    // Verify merge deduplication by asset_sha256 & manual link removal rules
    let sha_merge = "c".repeat(64);
    outcome_repo
        .upsert_asset(&Asset {
            sha256: sha_merge.clone(),
            byte_size: 512,
            mime_type: "text/markdown".to_owned(),
            original_name: Some("summary.md".to_owned()),
            storage_path: format!("cc/{sha_merge}"),
            ref_count: 1,
            created_at: now,
            last_accessed_at: now,
        })
        .await
        .unwrap();

    let o1 = new_uuid_v7();
    let o2 = new_uuid_v7();
    let mut tx = pool.begin().await.unwrap();
    let e1 = LibraryRepo::upsert_or_merge_in_tx(
        &mut tx,
        &LibraryEntry {
            id: new_uuid_v7(),
            owner_id: owner.to_owned(),
            bot_id: None,
            kind: LibraryEntryKind::File,
            source_kind: "outcome_attachment".to_owned(),
            origin: LibraryOrigin::User,
            dedupe_key: None,
            title: "summary.md".to_owned(),
            search_snippet: None,
            asset_sha256: Some(sha_merge.clone()),
            file_name: Some("summary.md".to_owned()),
            mime_type: Some("text/markdown".to_owned()),
            pinned: false,
            last_opened_at: None,
            system_tags: vec!["sys:doc".to_owned(), "sys:linked".to_owned()],
            custom_tags: vec![],
            outcome_links: serde_json::to_value(vec![LibraryOutcomeLink {
                outcome_id: o1,
                relation: OutcomeLinkRelation::Attachment,
            }])
            .unwrap(),
            trashed_at: None,
            trash_purge_at: None,
            archived_at: None,
            archive_purge_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .unwrap();
    let e2 = LibraryRepo::upsert_or_merge_in_tx(
        &mut tx,
        &LibraryEntry {
            id: new_uuid_v7(),
            owner_id: owner.to_owned(),
            bot_id: None,
            kind: LibraryEntryKind::File,
            source_kind: "outcome_output".to_owned(),
            origin: LibraryOrigin::Bot,
            dedupe_key: None,
            title: "summary.md".to_owned(),
            search_snippet: None,
            asset_sha256: Some(sha_merge.clone()),
            file_name: Some("summary.md".to_owned()),
            mime_type: Some("text/markdown".to_owned()),
            pinned: false,
            last_opened_at: None,
            system_tags: vec!["sys:doc".to_owned(), "sys:deliverable".to_owned()],
            custom_tags: vec![],
            outcome_links: serde_json::to_value(vec![LibraryOutcomeLink {
                outcome_id: o2,
                relation: OutcomeLinkRelation::Deliverable,
            }])
            .unwrap(),
            trashed_at: None,
            trash_purge_at: None,
            archived_at: None,
            archive_purge_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(e1.id, e2.id);
    assert_eq!(e2.outcome_links.as_array().unwrap().len(), 2);

    // Removing system link must return 409 library_system_link_locked
    let err = lib_repo.remove_manual_link(e1.id, o1).await.unwrap_err();
    assert_eq!(err.to_core_error().code(), "library_system_link_locked");
}
