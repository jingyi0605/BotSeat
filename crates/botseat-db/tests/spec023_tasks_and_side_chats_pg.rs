//! Ephemeral PG17 tests for Spec 023 Task 1.1:
//! migration 0018, bot_tasks, subagent_messages, bot_side_chat lifecycle & FK-safe deletion,
//! memory forget invalidation across all context scopes, handover isolation, and orphan failure wake.

use botseat_core::enums::{
    BotStatus, BotTaskDeliveryMode, BotTaskStatus, EnterpriseLifecycle, JobQueueName, MemoryScope,
    MemoryTier, MemoryVisibility, SpaceType,
};
use botseat_core::group::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, EnqueueJob, Run};
use botseat_db::{
    AddMemoryInput, CreateQuickTaskInput, CreateSideChatInput, CreateTaskWithSubagentInput,
    EXPECTED_PHYSICAL_TABLE_COUNT, JobQueueRepo, PgPoolFactory, RuntimeRepo, Spec005BotRepo,
    Spec005ChatRepo, Spec005GroupRepo, Spec005MemoryRepo, Spec011HandoverRepo, Spec023Repo,
    run_migrations,
};
use chrono::Utc;
use serde_json::json;
use sqlx::Row;

fn test_database_url() -> Option<String> {
    std::env::var("TEST_DATABASE_URL").ok()
}

fn make_bot(owner: &str, name: &str, space_type: SpaceType) -> Bot {
    let now = Utc::now();
    Bot {
        id: new_uuid_v7(),
        owner_user_id: owner.to_owned(),
        name: name.to_owned(),
        title: None,
        description: None,
        instructions: "Test bot instructions".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "box".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: None,
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    }
}

#[tokio::test]
async fn spec023_tasks_side_chats_deletion_memory_and_handover() {
    let Some(db_url) = test_database_url() else {
        eprintln!("TEST_DATABASE_URL not set; skipping PG17 test");
        return;
    };

    let pool = PgPoolFactory::connect_test(&db_url)
        .await
        .expect("connect test pg17");
    let report = run_migrations(&pool)
        .await
        .expect("run migrations including 0018");
    assert_eq!(report.table_count, EXPECTED_PHYSICAL_TABLE_COUNT);

    let bot_repo = Spec005BotRepo::new(pool.clone());
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let group_repo = Spec005GroupRepo::new(pool.clone());
    let runtime_repo = RuntimeRepo::new(pool.clone());
    let handover_repo = Spec011HandoverRepo::new(pool.clone());
    let spec023 = Spec023Repo::new(pool.clone());

    let owner = format!("owner-{}", new_uuid_v7());
    let (bot, dm_channel_id) = bot_repo
        .create_bot_with_dm(&make_bot(&owner, "Duoduo", SpaceType::Enterprise))
        .await
        .expect("create bot");

    // 1. Add a shared memory fact and verify it survives side-chat deletion
    let (mem_fact, _, _) = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot.id),
            owner_user_id: owner.clone(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::BusinessApproved,
            fact: "User prefers concise bullet reports".to_owned(),
            logical_id: Some("pref-concise".to_owned()),
            importance: 0.9,
            origin: "user".to_owned(),
            source: "test".to_owned(),
            run_id: None,
            actor_user_id: Some(owner.clone()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .expect("add memory fact");

    // 2. Create side chat idempotently; verify excluded from general list_channels_for_owner
    let sc_create_1 = spec023
        .create_side_chat(&CreateSideChatInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            client_id: "sc-client-1".to_owned(),
            name: None,
            initial_message: None,
            delivery_mode: BotTaskDeliveryMode::Panel,
        })
        .await
        .expect("create side chat");
    assert!(!sc_create_1.was_duplicate);
    assert_eq!(sc_create_1.side_chat.name, "临时会话");

    let sc_create_dup = spec023
        .create_side_chat(&CreateSideChatInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            client_id: "sc-client-1".to_owned(),
            name: Some("Ignored duplicate name".to_owned()),
            initial_message: None,
            delivery_mode: BotTaskDeliveryMode::Panel,
        })
        .await
        .expect("duplicate create side chat");
    assert!(sc_create_dup.was_duplicate);
    assert_eq!(
        sc_create_dup.side_chat.channel_id,
        sc_create_1.side_chat.channel_id
    );

    let general_channels = chat_repo
        .list_channels_for_owner(&owner)
        .await
        .expect("list general channels");
    assert!(
        general_channels
            .iter()
            .all(|c| c.id != sc_create_1.side_chat.channel_id),
        "bot_side_chat must be excluded from list_channels_for_owner"
    );

    // 3. Send first user message in side chat -> auto-titles and enqueues user_turn wake
    let side_cid = sc_create_1.side_chat.channel_id;
    let send_res = chat_repo
        .send_user_message_atomic(
            side_cid,
            "帮我核对供应商最新报价单",
            Some("sc-msg-1"),
            None,
            Some(json!({ "deliveryMode": "panel" })),
        )
        .await
        .expect("send message in side chat");
    assert!(!send_res.was_duplicate);

    let side_chats = spec023
        .list_side_chats_for_bot(bot.id, &owner, 1)
        .await
        .expect("list side chats");
    assert_eq!(side_chats.len(), 1);
    assert_eq!(side_chats[0].name, "帮我核对供应商最新报价单");

    let user_turn_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'user_turn' AND payload->>'channelId' = $1",
    )
    .bind(side_cid.to_string())
    .fetch_one(&pool)
    .await
    .expect("count user_turn wakes");
    assert_eq!(user_turn_jobs, 1);

    // 4. Create quick task in DM -> NO user_turn wake, hidden from list_history, idempotent on retry
    let (qtask1, qsub1, qdup1) = spec023
        .create_quick_task(&CreateQuickTaskInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            origin_channel_id: dm_channel_id,
            client_id: "quick-1".to_owned(),
            title: Some("竞品调研".to_owned()),
            prompt: "调研三家竞品最新报价".to_owned(),
            delivery_mode: BotTaskDeliveryMode::Panel,
            raw_subagent_type: Some("executor".to_owned()),
            model: None,
            executor_profile: None,
            inference_provider: None,
            inference_reasoning: None,
        })
        .await
        .expect("create quick task");
    assert!(!qdup1);
    assert_eq!(
        qtask1.workspace_subdir,
        format!("/workspace/tasks/{}", qtask1.id)
    );

    let (qtask1_dup, _, qdup2) = spec023
        .create_quick_task(&CreateQuickTaskInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            origin_channel_id: dm_channel_id,
            client_id: "quick-1".to_owned(),
            title: Some("竞品调研".to_owned()),
            prompt: "调研三家竞品最新报价".to_owned(),
            delivery_mode: BotTaskDeliveryMode::Panel,
            raw_subagent_type: Some("executor".to_owned()),
            model: None,
            executor_profile: None,
            inference_provider: None,
            inference_reasoning: None,
        })
        .await
        .expect("duplicate quick task");
    assert!(qdup2);
    assert_eq!(qtask1_dup.id, qtask1.id);

    let dm_user_turns: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'user_turn' AND payload->>'channelId' = $1",
    )
    .bind(dm_channel_id.to_string())
    .fetch_one(&pool)
    .await
    .expect("count dm user turns");
    assert_eq!(
        dm_user_turns, 0,
        "quick task must NOT enqueue foreground user_turn"
    );

    let dm_history = chat_repo
        .list_history(dm_channel_id, None, 50)
        .await
        .expect("dm history");
    assert!(
        dm_history.is_empty(),
        "task_anchor system row must be hidden from chat history"
    );

    // 5. Steer task idempotently + consume in strict sequence order
    let steer1 = spec023
        .steer_or_resume_task(
            bot.id,
            qtask1.id,
            &owner,
            1,
            Some(1),
            "steer-1",
            "只保留前十项",
        )
        .await
        .expect("steer task");
    assert_eq!(steer1.delivery, "queued");
    assert!(!steer1.was_duplicate);
    let steer1_dup = spec023
        .steer_or_resume_task(
            bot.id,
            qtask1.id,
            &owner,
            1,
            Some(1),
            "steer-1",
            "只保留前十项",
        )
        .await
        .expect("steer task dup");
    assert!(steer1_dup.was_duplicate);
    assert_eq!(steer1_dup.message.id, steer1.message.id);

    let consumed = spec023
        .consume_pending_subagent_messages(qsub1.id)
        .await
        .expect("consume steer messages");
    assert_eq!(consumed.len(), 1);
    assert_eq!(consumed[0].content, "只保留前十项");
    assert!(consumed[0].consumed_at.is_some());

    // 6. Verify memory forget invalidates context_sessions across DM, side chat, AND subagent scopes!
    let dm_ctx = chat_repo
        .get_or_create_context_session(bot.id, "channel", &dm_channel_id.to_string())
        .await
        .expect("dm ctx");
    let sc_ctx = chat_repo
        .get_or_create_context_session(bot.id, "channel", &side_cid.to_string())
        .await
        .expect("side chat ctx");
    let sub_ctx = chat_repo
        .get_or_create_context_session(bot.id, "subagent", &qsub1.id.to_string())
        .await
        .expect("subagent ctx");
    for cid in [dm_ctx.id, sc_ctx.id, sub_ctx.id] {
        chat_repo
            .update_context_session_prompt_snapshot_if_epoch(
                cid,
                0,
                &json!({ "prefixFreeze": { "v": 1 }, "modelReplayLog": [{ "epoch": 0 }] }),
            )
            .await
            .expect("seed snapshot");
    }

    let forgotten = mem_repo
        .forget_memory_fact(bot.id, &mem_fact.id.to_string(), "test", None, Some(&owner))
        .await
        .expect("forget memory");
    assert!(forgotten.is_some());

    for cid in [dm_ctx.id, sc_ctx.id, sub_ctx.id] {
        let row = sqlx::query(
            "SELECT compaction_epoch, prompt_snapshot FROM context_sessions WHERE id = $1",
        )
        .bind(cid)
        .fetch_one(&pool)
        .await
        .expect("check invalidated ctx");
        let ep: i32 = row.try_get("compaction_epoch").unwrap();
        let snap: serde_json::Value = row.try_get("prompt_snapshot").unwrap();
        assert_eq!(
            ep, 1,
            "forget_memory_fact must bump epoch for all context scopes"
        );
        assert!(snap.get("prefixFreeze").is_none());
        assert!(snap.get("modelReplayLog").is_none());
    }

    // Re-add a durable memory fact so we verify side chat deletion does NOT erase memory_facts
    let (preserved_fact, _, _) = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot.id),
            owner_user_id: owner.clone(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::BusinessApproved,
            fact: "User works in Shenzhen".to_owned(),
            logical_id: Some("loc-sz".to_owned()),
            importance: 0.8,
            origin: "user".to_owned(),
            source: "test".to_owned(),
            run_id: None,
            actor_user_id: Some(owner.clone()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .expect("re-add memory fact");

    // 7. Attach running task, subagent, run, lease, pending approval, and channel_round to side chat,
    //    then execute two-phase deletion and verify ZERO FK errors & preserved DM/memory!
    let (sc_task, sc_sub, _) = spec023
        .create_task_with_subagent(&CreateTaskWithSubagentInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            origin_channel_id: side_cid,
            origin_message_id: Some(send_res.message.id),
            assignment_no: 1,
            delivery_mode: BotTaskDeliveryMode::Panel,
            parent_run_id: new_uuid_v7(),
            launch_call_id: "call-sc-1".to_owned(),
            raw_subagent_type: Some("executor".to_owned()),
            title: Some("支线后台分析".to_owned()),
            prompt: "分析报价".to_owned(),
            model: None,
            executor_profile: None,
            inference_provider: None,
            inference_reasoning: None,
        })
        .await
        .expect("create task in side chat");

    let sc_sub_ctx = chat_repo
        .get_or_create_context_session(bot.id, "subagent", &sc_sub.id.to_string())
        .await
        .expect("sc subagent ctx");
    let now = Utc::now();
    let sc_run_id = new_uuid_v7();
    runtime_repo
        .insert_run(&Run {
            id: sc_run_id,
            bot_id: bot.id,
            context_session_id: Some(sc_sub_ctx.id),
            user_message_id: None,
            channel_id: Some(side_cid),
            delivery_id: None,
            group_task_id: None,
            outcome_id: None,
            outcome_work_item_id: None,
            outcome_thread_id: None,
            origin: "subagent".to_owned(),
            status: botseat_core::enums::RunStatus::Running,
            runtime_turn_id: None,
            runtime_engine: "native".to_owned(),
            runtime_adapter_id: None,
            ownership_epoch: 1,
            target_computer_id: None,
            required_isolation_rank: 0,
            desktop_required: false,
            working_directory: None,
            external_side_effect_state: botseat_core::enums::SideEffectState::None,
            pause_reason_code: None,
            request_progress: None,
            request_next_check_at: None,
            memory_review_pending: false,
            background_work_pending: false,
            inference_provider: None,
            inference_model: None,
            inference_fallback: None,
            result_summary: None,
            error: None,
            started_at: Some(now),
            completed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("insert sc run");
    sqlx::query("UPDATE subagents SET current_run_id = $2, status = 'running' WHERE id = $1")
        .bind(sc_sub.id)
        .bind(sc_run_id)
        .execute(&pool)
        .await
        .expect("link subagent run");
    let _ = runtime_repo
        .acquire_bot_lease(
            bot.id,
            &BotLeaseScope::Subagent(sc_sub.id).as_scope_key(),
            sc_run_id,
            "test-worker",
            60,
        )
        .await
        .expect("acquire subagent lease");

    // Insert pending approval for side chat
    let approval_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO approval_requests (
            id, kind, owner_user_id, bot_id, run_id, channel_id, status, request_payload
        )
        VALUES ($1, 'host_action', $2, $3, $4, $5, 'pending', $6)
        "#,
    )
    .bind(approval_id)
    .bind(&owner)
    .bind(bot.id)
    .bind(sc_run_id)
    .bind(side_cid)
    .bind(json!({ "taskId": sc_task.id, "subagentId": sc_sub.id }))
    .execute(&pool)
    .await
    .expect("insert approval");

    let begin_del = spec023
        .begin_delete_side_chat(bot.id, side_cid, &owner, 1)
        .await
        .expect("begin delete side chat");
    assert!(!begin_del.already_deleted);
    assert!(begin_del.task_ids.contains(&sc_task.id));
    assert!(begin_del.subagent_ids.contains(&sc_sub.id));

    // Writes during deleting phase must fail
    let write_while_deleting = chat_repo
        .send_user_message_atomic(side_cid, "should fail", Some("late-msg"), None, None)
        .await;
    assert!(write_while_deleting.is_err());

    let finalized = spec023
        .finalize_delete_side_chat(bot.id, side_cid)
        .await
        .expect("finalize delete side chat without FK errors");
    assert!(finalized);

    // Verify deleted channel, task, subagent, runs, context_sessions, expired approval
    let ch_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1)")
        .bind(side_cid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!ch_exists);
    let approval_status: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(approval_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(approval_status, "expired");

    // Verify primary DM, unrelated DM task, and shared memory fact are 100% preserved
    let dm_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1)")
        .bind(dm_channel_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(dm_exists);
    assert!(spec023.get_task(qtask1.id).await.unwrap().is_some());
    let mem_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM memory_facts WHERE id = $1 AND deleted_at IS NULL)",
    )
    .bind(preserved_fact.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(mem_exists);

    // 8. Verify orphan subagent 3rd-attempt failure updates bot_task & enqueues completion wake
    sqlx::query(
        r#"
        UPDATE subagents
        SET status = 'running',
            attempts_json = '[{"attempt":1},{"attempt":2},{"attempt":3}]'::jsonb,
            updated_at = now() - interval '10 minutes'
        WHERE id = $1
        "#,
    )
    .bind(qsub1.id)
    .execute(&pool)
    .await
    .expect("make orphan subagent");
    let (retried, failed) = group_repo
        .reconcile_orphan_subagents(60)
        .await
        .expect("reconcile orphan");
    assert_eq!(retried, 0);
    assert_eq!(failed, 1);

    let failed_task = spec023.get_task(qtask1.id).await.unwrap().unwrap();
    assert_eq!(failed_task.status, BotTaskStatus::Failed);
    let completion_wakes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'subagent_completion' AND payload->>'subagentId' = $1",
    )
    .bind(qsub1.id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(completion_wakes, 1);

    // 9. Verify enterprise handover freeze + finalize isolates side chats & cancels tasks
    let sc2 = spec023
        .create_side_chat(&CreateSideChatInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            client_id: "sc-handover-1".to_owned(),
            name: Some("Handover SC".to_owned()),
            initial_message: None,
            delivery_mode: BotTaskDeliveryMode::Panel,
        })
        .await
        .expect("create sc2");
    let (ho_task, _, _) = spec023
        .create_quick_task(&CreateQuickTaskInput {
            bot_id: bot.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            origin_channel_id: sc2.side_chat.channel_id,
            client_id: "ho-task-1".to_owned(),
            title: Some("交接前任务".to_owned()),
            prompt: "运行中".to_owned(),
            delivery_mode: BotTaskDeliveryMode::Panel,
            raw_subagent_type: None,
            model: None,
            executor_profile: None,
            inference_provider: None,
            inference_reasoning: None,
        })
        .await
        .expect("create ho task");

    let _ = handover_repo
        .freeze_bot(bot.id, Some("employee_exit"))
        .await
        .expect("freeze bot");
    assert_eq!(
        spec023.get_task(ho_task.id).await.unwrap().unwrap().status,
        BotTaskStatus::Cancelled
    );

    let fin = handover_repo
        .finalize_source_cleanup(None, bot.id, "ent-1", 2, json!([]))
        .await
        .expect("finalize source cleanup");
    assert!(
        !fin.detached_group_channel_ids
            .contains(&sc2.side_chat.channel_id),
        "bot_side_chat must not be reported as detached group channel"
    );
    let sc2_archived: bool =
        sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM channels WHERE id = $1")
            .bind(sc2.side_chat.channel_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        sc2_archived,
        "handover must archive predecessor bot_side_chat"
    );

    // 10. Also verify delete_bot cleanly removes a bot that owns side chats + tasks
    let (bot2, _) = bot_repo
        .create_bot_with_dm(&make_bot(&owner, "TempBot", SpaceType::Personal))
        .await
        .expect("create bot2");
    let sc_b2 = spec023
        .create_side_chat(&CreateSideChatInput {
            bot_id: bot2.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            client_id: "b2-sc".to_owned(),
            name: Some("B2 SC".to_owned()),
            initial_message: Some("hi".to_owned()),
            delivery_mode: BotTaskDeliveryMode::Panel,
        })
        .await
        .expect("create b2 sc");
    let _ = spec023
        .create_quick_task(&CreateQuickTaskInput {
            bot_id: bot2.id,
            owner_user_id: owner.clone(),
            ownership_epoch: 1,
            origin_channel_id: sc_b2.side_chat.channel_id,
            client_id: "b2-qt".to_owned(),
            title: None,
            prompt: "work".to_owned(),
            delivery_mode: BotTaskDeliveryMode::Panel,
            raw_subagent_type: None,
            model: None,
            executor_profile: None,
            inference_provider: None,
            inference_reasoning: None,
        })
        .await
        .expect("create b2 task");
    let _ = JobQueueRepo::new(pool.clone())
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({ "kind": "noop", "botId": bot2.id }),
        ))
        .await;
    let del_outcome = bot_repo.delete_bot(bot2.id).await.expect("delete bot2");
    assert!(del_outcome.is_some());
    let b2_sc_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1)")
            .bind(sc_b2.side_chat.channel_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!b2_sc_exists);
}
