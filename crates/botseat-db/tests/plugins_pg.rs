//! Ephemeral PostgreSQL 17 integration tests for Spec 010 Domain 7 repositories (`59..71`).

use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, BotStatus, EnterpriseLifecycle, ExternalOutboundStatus,
    OutboxStatus, PasswordAlgo, PluginConnectionStatus, PluginInstallationStatus,
    PluginInvocationStatus, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    ApprovalRequest, Bot, ExternalMessagingBinding, ExternalOutboundDelivery, PluginConnection,
    PluginDraft, PluginInstallation, PluginInvocation, PluginSource, PluginWorkItem, User,
};
use botseat_db::{
    BotRepo, EventLogRepo, IdentityRepo, InboundReceiptOutcome, PgPoolFactory, Spec010PluginRepo,
    run_migrations, validate_test_database_url,
};
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec010-test-auth-secret-32-bytes!!";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_s10_{}", &suffix[..14]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    let report = run_migrations(&pool).await.unwrap();
    assert_eq!(
        report.table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    pool
}

async fn seed_owner_and_bot(pool: &PgPool) -> (String, Uuid) {
    let now = Utc::now();
    let owner_id = "owner-spec010".to_owned();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("owner".to_owned()),
            display_name: Some("Owner".to_owned()),
            email: Some("owner@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "Spec010 Bot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    (owner_id, bot_id)
}

#[tokio::test]
async fn domain7_sources_installations_drafts_connections_secrets_and_invocations() {
    let pool = isolated_pg_pool().await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    // 59. plugin_sources
    let src_id = new_uuid_v7();
    repo.upsert_source(&PluginSource {
        id: src_id,
        name: "Official".to_owned(),
        kind: "catalog".to_owned(),
        url: "https://plugins.botseat.dev/index.json".to_owned(),
        enabled: true,
        last_synced_at: None,
        catalog_cache: json!([]),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    let synced = repo
        .update_source_catalog(src_id, &json!([{"key": "notion"}]))
        .await
        .unwrap()
        .unwrap();
    assert!(synced.last_synced_at.is_some());

    // 60. plugin_installations (never holds drafts) + 61. plugin_drafts (independent)
    let inst_id = new_uuid_v7();
    repo.upsert_installation(&PluginInstallation {
        id: inst_id,
        plugin_key: "notion".to_owned(),
        version: "1.0.0".to_owned(),
        source_id: Some(src_id),
        status: PluginInstallationStatus::Installed,
        manifest: json!({"schemaVersion": 1, "key": "notion"}),
        install_path: "/plugins/notion".to_owned(),
        sha256: "a".repeat(64),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let draft_id = new_uuid_v7();
    repo.insert_draft(&PluginDraft {
        id: draft_id,
        plugin_key: "notion".to_owned(),
        source_kind: "archive".to_owned(),
        manifest: json!({"schemaVersion": 1, "key": "notion", "version": "1.1.0"}),
        archive_sha256: Some("b".repeat(64)),
        validation_errors: json!([]),
        status: "draft".to_owned(),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    assert_eq!(repo.list_drafts().await.unwrap().len(), 1);
    assert_eq!(
        repo.get_installation("notion")
            .await
            .unwrap()
            .unwrap()
            .version,
        "1.0.0"
    );

    // 62. plugin_connections + AES-256-GCM secrets_enc + poll lease CAS
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "notion".to_owned(),
        account_label: "Work Notion".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({}),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    repo.set_connection_secrets(
        conn_id,
        AUTH_SECRET,
        &json!({"accessToken": "ntn_secret_value_123"}),
    )
    .await
    .unwrap();
    let loaded = repo.get_connection(conn_id).await.unwrap().unwrap();
    let raw_enc = loaded.secrets_enc.as_ref().unwrap();
    assert!(!String::from_utf8_lossy(raw_enc).contains("ntn_secret_value_123"));
    let dec = repo
        .decrypt_connection_secrets(&loaded, AUTH_SECRET)
        .await
        .unwrap();
    assert_eq!(dec["accessToken"], "ntn_secret_value_123");

    // Lease exclusivity
    assert!(
        repo.acquire_connection_poll_lease(conn_id, "worker-a", 60)
            .await
            .unwrap()
    );
    assert!(
        !repo
            .acquire_connection_poll_lease(conn_id, "worker-b", 60)
            .await
            .unwrap()
    );
    assert!(
        repo.advance_connection_event_cursor(conn_id, "worker-a", "cur-1")
            .await
            .unwrap()
    );
    assert!(
        !repo
            .advance_connection_event_cursor(conn_id, "worker-b", "cur-2")
            .await
            .unwrap()
    );

    // 63. plugin_invocations idempotent call_id
    let inv = PluginInvocation {
        id: new_uuid_v7(),
        call_id: "call-idempotent-1".to_owned(),
        connection_id: Some(conn_id),
        bot_id: None,
        run_id: None,
        tool_name: "search".to_owned(),
        status: PluginInvocationStatus::Running,
        duration_ms: None,
        error: None,
        created_at: now,
        completed_at: None,
    };
    let (_, created1) = repo.begin_invocation(&inv).await.unwrap();
    let (_, created2) = repo.begin_invocation(&inv).await.unwrap();
    assert!(created1);
    assert!(!created2);
    let finished = repo
        .finish_invocation(
            "call-idempotent-1",
            PluginInvocationStatus::Completed,
            42,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.status, PluginInvocationStatus::Completed);
    assert_eq!(finished.duration_ms, Some(42));
}

#[tokio::test]
async fn external_messaging_dedup_conflict_uncertain_recovery_work_events_and_approvals() {
    let pool = isolated_pg_pool().await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let now = Utc::now();

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "wechat".to_owned(),
        account_label: "My WeChat".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({}),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // 66. external_messaging_bindings (zero sentinel rows!)
    let binding = repo
        .upsert_messaging_binding(&ExternalMessagingBinding {
            id: new_uuid_v7(),
            platform: "wechat".to_owned(),
            connection_id: conn_id,
            bot_id,
            enabled: true,
            inbound_cursor: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            reply_window_hours: Some(24),
            config: json!({"reminderTime": "09:00"}),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    assert_eq!(binding.bot_id, bot_id);
    assert!(
        repo.acquire_messaging_poll_lease(conn_id, "poller-1", 60)
            .await
            .unwrap()
    );
    assert!(
        !repo
            .acquire_messaging_poll_lease(conn_id, "poller-2", 60)
            .await
            .unwrap()
    );

    // 67 & 68. Inbound atomic dedup + conflict detection
    let first = repo
        .ingest_inbound_message_atomic(
            "wechat",
            conn_id,
            bot_id,
            &owner_id,
            "wx_peer_01",
            "msg-9001",
            "hash-aaa",
            "Hello from WeChat",
            &json!({"platform": "wechat"}),
            now,
            false,
        )
        .await
        .unwrap();
    let mapping_id = match first {
        InboundReceiptOutcome::Accepted { mapping_id, .. } => mapping_id,
        other => panic!("expected Accepted, got {other:?}"),
    };

    // Exact duplicate -> Duplicate
    let dup = repo
        .ingest_inbound_message_atomic(
            "wechat",
            conn_id,
            bot_id,
            &owner_id,
            "wx_peer_01",
            "msg-9001",
            "hash-aaa",
            "Hello from WeChat",
            &json!({"platform": "wechat"}),
            now,
            false,
        )
        .await
        .unwrap();
    assert!(matches!(dup, InboundReceiptOutcome::Duplicate { .. }));

    // Same provider_message_id, different content_hash -> Conflict
    let conflict = repo
        .ingest_inbound_message_atomic(
            "wechat",
            conn_id,
            bot_id,
            &owner_id,
            "wx_peer_01",
            "msg-9001",
            "hash-tampered",
            "Tampered text",
            &json!({"platform": "wechat"}),
            now,
            false,
        )
        .await
        .unwrap();
    assert!(matches!(conflict, InboundReceiptOutcome::Conflict { .. }));

    // 69. Outbound delivery: pending expired -> failed; sending expired -> uncertain (NEVER resends)
    let del_sending = ExternalOutboundDelivery {
        id: new_uuid_v7(),
        connection_id: conn_id,
        mapping_id,
        delivery_key: "call-out-1".to_owned(),
        source_message_id: None,
        status: ExternalOutboundStatus::Pending,
        lease_owner: None,
        lease_expires_at: None,
        provider_message_id: None,
        payload: json!({"text": "reply"}),
        attempts: 0,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    let (created, is_new) = repo
        .create_or_get_outbound_delivery(&del_sending)
        .await
        .unwrap();
    assert!(is_new);
    let claimed = repo
        .claim_outbound_for_sending(created.id, "worker-1", 120)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.status, ExternalOutboundStatus::Sending);

    // Force lease expiration to simulate crash mid-send
    sqlx::query(
        "UPDATE external_outbound_deliveries SET lease_expires_at = now() - interval '10 seconds' WHERE id = $1",
    )
    .bind(created.id)
    .execute(&pool)
    .await
    .unwrap();

    let (abandoned, uncertain) = repo.recover_expired_outbound_deliveries().await.unwrap();
    assert_eq!(abandoned, 0);
    assert_eq!(uncertain, 1);

    let after = repo
        .get_outbound_delivery_by_key("call-out-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, ExternalOutboundStatus::Uncertain);
    // Re-claiming an uncertain delivery MUST return None (never resent)
    assert!(
        repo.claim_outbound_for_sending(after.id, "worker-2", 120)
            .await
            .unwrap()
            .is_none()
    );

    // 64 & 65. Work items + plugin_work.changed public event
    let (wi, changed) = repo
        .upsert_work_item_and_emit_event(
            &PluginWorkItem {
                id: new_uuid_v7(),
                connection_id: conn_id,
                external_id: "sess-1".to_owned(),
                agent_type: Some("codex".to_owned()),
                bot_id: Some(bot_id),
                state: "waiting_owner".to_owned(),
                attention: Some("question".to_owned()),
                summary: json!({"title": "PR Review", "revision": 1}),
                updated_at: now,
                created_at: now,
            },
            "codex-host",
            1,
        )
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(wi.state, "waiting_owner");

    // A poll may arrive after an acknowledgement, including an older revision.
    let mut read = wi.clone();
    read.attention = None;
    read.summary["acknowledgedRevision"] = json!(1);
    repo.upsert_work_item_and_emit_event(&read, "codex-host", 1)
        .await
        .unwrap();
    for version in [1, 0] {
        let mut replay = wi.clone();
        replay.summary["revision"] = json!(version);
        let (saved, changed) = repo
            .upsert_work_item_and_emit_event(&replay, "codex-host", version)
            .await
            .unwrap();
        assert!(!changed);
        assert!(saved.attention.is_none());
        assert_eq!(saved.summary["acknowledgedRevision"], 1);
    }
    let mut next = wi;
    next.summary["revision"] = json!(2);
    let (saved, changed) = repo
        .upsert_work_item_and_emit_event(&next, "codex-host", 2)
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(saved.attention.as_deref(), Some("question"));

    let window = EventLogRepo::new(pool.clone())
        .read_public_after(0, 50)
        .await
        .unwrap();
    let botseat_db::PublicEventWindow::Events { events, .. } = window else {
        panic!("expected PublicEventWindow::Events");
    };
    assert!(
        events
            .iter()
            .any(|e| e.topic == botseat_core::event_topics::PLUGIN_WORK_CHANGED)
    );
    assert!(
        !repo
            .list_activities(Some(conn_id), 10)
            .await
            .unwrap()
            .is_empty()
    );

    // 70. Bitwarden approval lifecycle: approval_pending -> approved -> consumed (single-use)
    let appr_id = new_uuid_v7();
    repo.insert_approval(&ApprovalRequest {
        id: appr_id,
        kind: ApprovalKind::BitwardenRead,
        owner_user_id: owner_id.clone(),
        bot_id: Some(bot_id),
        run_id: None,
        channel_id: None,
        message_id: None,
        source_call_id: Some("bw-req-1".to_owned()),
        status: ApprovalStatus::ApprovalPending,
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "connectionId": conn_id.to_string(),
            "itemId": "login-123",
            "taskScopeId": "task-scope-1",
            "accountLabel": "Vault A",
        }),
        decision_payload: None,
        expires_at: Some(now + Duration::minutes(10)),
        decided_at: None,
        consumed_at: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Unapproved -> cannot consume
    assert!(
        repo.consume_bitwarden_approval(
            &owner_id,
            conn_id,
            "login-123",
            "task-scope-1",
            "lease-digest-1",
            Some(bot_id),
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    // Wrong owner cannot approve
    assert!(
        repo.approve_request(appr_id, "intruder", Some("lease-digest-1"), None)
            .await
            .unwrap()
            .is_none()
    );

    // Owner approves -> empty digest, wrong digest, or wrong bot_id MUST be rejected
    let approved = repo
        .approve_request(appr_id, &owner_id, Some("lease-digest-1"), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(approved.status, ApprovalStatus::Approved);

    assert!(
        repo.consume_bitwarden_approval(
            &owner_id,
            conn_id,
            "login-123",
            "task-scope-1",
            "",
            Some(bot_id),
            None,
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        repo.consume_bitwarden_approval(
            &owner_id,
            conn_id,
            "login-123",
            "task-scope-1",
            "wrong-digest",
            Some(bot_id),
            None,
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        repo.consume_bitwarden_approval(
            &owner_id,
            conn_id,
            "login-123",
            "task-scope-1",
            "lease-digest-1",
            Some(new_uuid_v7()),
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    // Exact match -> consumable once -> second consume fails
    let consumed = repo
        .consume_bitwarden_approval(
            &owner_id,
            conn_id,
            "login-123",
            "task-scope-1",
            "lease-digest-1",
            Some(bot_id),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert!(consumed.consumed_at.is_some());

    assert!(
        repo.consume_bitwarden_approval(
            &owner_id,
            conn_id,
            "login-123",
            "task-scope-1",
            "lease-digest-1",
            Some(bot_id),
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    // 70b. Plugin write approval idempotency (insert_or_get_approval) + atomic single-use consume
    let write_appr = ApprovalRequest {
        id: new_uuid_v7(),
        kind: ApprovalKind::HostAction,
        owner_user_id: owner_id.clone(),
        bot_id: Some(bot_id),
        run_id: None,
        channel_id: None,
        message_id: None,
        source_call_id: Some("write-call-idemp-1".to_owned()),
        status: ApprovalStatus::ApprovalPending,
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "kind": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "toolName": "create_issue",
            "argsHash": "abc123",
        }),
        decision_payload: None,
        expires_at: Some(now + Duration::minutes(10)),
        decided_at: None,
        consumed_at: None,
        created_at: now,
        updated_at: now,
    };
    let (w1, created1) = repo.insert_or_get_approval(&write_appr).await.unwrap();
    let (w2, created2) = repo.insert_or_get_approval(&write_appr).await.unwrap();
    assert!(created1);
    assert!(!created2);
    assert_eq!(w1.id, w2.id);

    // Unapproved -> cannot consume
    assert!(
        repo.consume_plugin_tool_write_approval(
            &owner_id,
            "write-call-idemp-1",
            conn_id,
            "create_issue",
            "abc123",
        )
        .await
        .unwrap()
        .is_none()
    );
    repo.approve_request(w1.id, &owner_id, None, None)
        .await
        .unwrap()
        .unwrap();
    // Tampered args_hash -> rejected
    assert!(
        repo.consume_plugin_tool_write_approval(
            &owner_id,
            "write-call-idemp-1",
            conn_id,
            "create_issue",
            "tampered-hash",
        )
        .await
        .unwrap()
        .is_none()
    );
    // Exact match -> consumed once -> second replay rejected
    let consumed_write = repo
        .consume_plugin_tool_write_approval(
            &owner_id,
            "write-call-idemp-1",
            conn_id,
            "create_issue",
            "abc123",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(consumed_write.status, ApprovalStatus::Consumed);
    assert!(
        repo.consume_plugin_tool_write_approval(
            &owner_id,
            "write-call-idemp-1",
            conn_id,
            "create_issue",
            "abc123",
        )
        .await
        .unwrap()
        .is_none()
    );

    // 70c. Multi-card bot retry consumption (new LLM call_ids), pending card dedupe, and sibling always-allow cascade
    let other_bot_id = new_uuid_v7();
    let multi_1 = ApprovalRequest {
        id: new_uuid_v7(),
        kind: ApprovalKind::HostAction,
        owner_user_id: owner_id.clone(),
        bot_id: Some(bot_id),
        run_id: None,
        channel_id: None,
        message_id: None,
        source_call_id: Some("llm-call-1".to_owned()),
        status: ApprovalStatus::ApprovalPending,
        policy_version: Some(1),
        read_lease_digest: None,
        request_payload: json!({
            "approvalType": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "toolId": "notion:notion-create-pages",
            "toolName": "notion-create-pages",
            "argsHash": "hash-item-a",
        }),
        decision_payload: None,
        expires_at: Some(now + Duration::minutes(10)),
        decided_at: None,
        consumed_at: None,
        created_at: now,
        updated_at: now,
    };
    let multi_2 = ApprovalRequest {
        id: new_uuid_v7(),
        source_call_id: Some("llm-call-2".to_owned()),
        request_payload: json!({
            "approvalType": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "toolId": "notion:notion-create-pages",
            "toolName": "notion-create-pages",
            "argsHash": "hash-item-b",
        }),
        ..multi_1.clone()
    };
    let (m1, _) = repo.insert_or_get_approval(&multi_1).await.unwrap();
    let (m2, _) = repo.insert_or_get_approval(&multi_2).await.unwrap();

    // Pending lookup reuses the existing pending card for identical argsHash
    let found_pending = repo
        .find_pending_plugin_tool_write_approval(
            &owner_id,
            Some(bot_id),
            conn_id,
            "notion-create-pages",
            "hash-item-b",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found_pending.id, m2.id);

    // Approve both cards, then consume via bot retry path (no source_call_id match required)
    repo.approve_request(m1.id, &owner_id, None, None)
        .await
        .unwrap()
        .unwrap();
    repo.approve_request(m2.id, &owner_id, None, None)
        .await
        .unwrap()
        .unwrap();

    // Strict bot isolation: another bot cannot consume this bot's approvals
    assert!(
        repo.consume_approved_plugin_tool_write_for_bot(
            &owner_id,
            Some(other_bot_id),
            conn_id,
            "notion-create-pages",
            "hash-item-a",
        )
        .await
        .unwrap()
        .is_none()
    );

    // Exact argsHash match is preferred first (consumes m2 when retrying item B first)
    let consumed_b = repo
        .consume_approved_plugin_tool_write_for_bot(
            &owner_id,
            Some(bot_id),
            conn_id,
            "notion-create-pages",
            "hash-item-b",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(consumed_b.id, m2.id);

    // Slightly reformatted retry args still consume remaining approved card m1 once
    let consumed_a = repo
        .consume_approved_plugin_tool_write_for_bot(
            &owner_id,
            Some(bot_id),
            conn_id,
            "notion-create-pages",
            "hash-item-a-reformatted",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(consumed_a.id, m1.id);

    // Third call has no remaining approved cards
    assert!(
        repo.consume_approved_plugin_tool_write_for_bot(
            &owner_id,
            Some(bot_id),
            conn_id,
            "notion-create-pages",
            "hash-item-a",
        )
        .await
        .unwrap()
        .is_none()
    );

    // Sibling pending cascade on always-allow only settles matching toolId
    let sib_1 = ApprovalRequest {
        id: new_uuid_v7(),
        source_call_id: Some("llm-call-sib-1".to_owned()),
        request_payload: json!({
            "approvalType": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "pluginKey": "notion",
            "toolId": "notion:notion-create-pages",
            "toolName": "notion-create-pages",
            "argsHash": "hash-item-a",
        }),
        ..multi_1.clone()
    };
    let sib_2 = ApprovalRequest {
        id: new_uuid_v7(),
        source_call_id: Some("llm-call-sib-2".to_owned()),
        request_payload: json!({
            "approvalType": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "pluginKey": "notion",
            "toolId": "notion:notion-create-pages",
            "toolName": "notion-create-pages",
            "argsHash": "hash-sib-2",
        }),
        ..multi_1.clone()
    };
    let other_tool = ApprovalRequest {
        id: new_uuid_v7(),
        source_call_id: Some("llm-call-other-tool".to_owned()),
        request_payload: json!({
            "approvalType": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "pluginKey": "notion",
            "toolId": "notion:notion-delete-page",
            "toolName": "notion-delete-page",
            "argsHash": "hash-other",
        }),
        ..multi_1.clone()
    };
    let other_plugin = ApprovalRequest {
        id: new_uuid_v7(),
        source_call_id: Some("llm-call-other-plugin".to_owned()),
        request_payload: json!({
            "approvalType": "plugin_tool_write",
            "connectionId": conn_id.to_string(),
            "pluginKey": "github",
            "toolId": "github:create_issue",
            "toolName": "create_issue",
            "argsHash": "hash-gh",
        }),
        ..multi_1.clone()
    };
    let (s1, _) = repo.insert_or_get_approval(&sib_1).await.unwrap();
    let (s2, _) = repo.insert_or_get_approval(&sib_2).await.unwrap();
    let (so, _) = repo.insert_or_get_approval(&other_tool).await.unwrap();
    let (sp, _) = repo.insert_or_get_approval(&other_plugin).await.unwrap();
    let settled = repo
        .approve_pending_plugin_tool_writes_for_tool(
            &owner_id,
            "notion:notion-create-pages",
            s1.id,
            Some(&json!({"alwaysAllowTool": true})),
        )
        .await
        .unwrap();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].id, s2.id);
    assert_eq!(settled[0].status, ApprovalStatus::Approved);
    let still_pending = repo
        .get_approval_by_source_call_id("llm-call-other-tool")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(still_pending.id, so.id);
    assert_eq!(still_pending.status, ApprovalStatus::ApprovalPending);

    // Plugin-wide always-allow settles remaining pending tools under the same pluginKey (`notion`)
    // while leaving unrelated plugins (`github`) untouched.
    let settled_plugin = repo
        .approve_pending_plugin_tool_writes_for_plugin(
            &owner_id,
            "notion",
            s1.id,
            Some(&json!({"alwaysAllowTool": true, "alwaysAllowPlugin": true})),
        )
        .await
        .unwrap();
    assert_eq!(settled_plugin.len(), 1);
    assert_eq!(settled_plugin[0].id, so.id);
    assert_eq!(settled_plugin[0].status, ApprovalStatus::Approved);
    let gh_still_pending = repo
        .get_approval_by_source_call_id("llm-call-other-plugin")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gh_still_pending.id, sp.id);
    assert_eq!(gh_still_pending.status, ApprovalStatus::ApprovalPending);

    // Reused 35. outbox_deliveries per-subscription concurrency = 1
    let n1 = repo
        .enqueue_plugin_notification(conn_id, Some("e1"), &json!({"title": "A"}))
        .await
        .unwrap();
    let _n2 = repo
        .enqueue_plugin_notification(conn_id, Some("e2"), &json!({"title": "B"}))
        .await
        .unwrap();
    let c1 = repo
        .claim_next_plugin_notification(conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c1.0, n1);
    // Second claim while first is delivering MUST return None (concurrency = 1)
    assert!(
        repo.claim_next_plugin_notification(conn_id)
            .await
            .unwrap()
            .is_none()
    );
    repo.finish_plugin_notification(n1, OutboxStatus::Delivered, None, None)
        .await
        .unwrap();
    assert!(
        repo.claim_next_plugin_notification(conn_id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn spec017_storage_bot_grants_constraints_crud_cascade_and_bot_bound_approval() {
    use botseat_core::storage::{StorageBotGrant, StoragePermission, StorageScope};

    let pool = isolated_pg_pool().await;
    let (owner_id, bot1) = seed_owner_and_bot(&pool).await;
    let bot_repo = BotRepo::new(pool.clone());
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    let bot2 = new_uuid_v7();
    bot_repo
        .insert_bot(&Bot {
            id: bot2,
            owner_user_id: owner_id.clone(),
            name: "Bot Two".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "webdav-nas".to_owned(),
        account_label: "Home NAS".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({"ownerUserId": owner_id}),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Default deny: no grants initially
    assert!(
        repo.get_storage_bot_grant(conn_id, bot1)
            .await
            .unwrap()
            .is_none()
    );

    // Invalid permission rejected by DB CHECK constraint
    let bad_perm = sqlx::query(
        "INSERT INTO plugin_storage_bot_grants (connection_id, bot_id, owner_user_id, permissions) VALUES ($1, $2, $3, ARRAY['admin'])",
    )
    .bind(conn_id)
    .bind(bot1)
    .bind(&owner_id)
    .execute(&pool)
    .await;
    assert!(bad_perm.is_err());

    // Non-array allowed_scopes rejected by DB CHECK constraint
    let bad_scope = sqlx::query(
        "INSERT INTO plugin_storage_bot_grants (connection_id, bot_id, owner_user_id, permissions, allowed_scopes) VALUES ($1, $2, $3, ARRAY['list'], '{}'::jsonb)",
    )
    .bind(conn_id)
    .bind(bot1)
    .bind(&owner_id)
    .execute(&pool)
    .await;
    assert!(bad_scope.is_err());

    // Upsert with Read implies List and persists structured cross-volume scopes
    let grant1 = StorageBotGrant {
        connection_id: conn_id,
        bot_id: bot1,
        owner_user_id: owner_id.clone(),
        permissions: vec![StoragePermission::Read, StoragePermission::Write],
        allowed_scopes: vec![StorageScope {
            root_id: "vol-a".to_owned(),
            folder_id: None,
            path: Some("/docs/".to_owned()),
            label: Some("Docs".to_owned()),
        }],
        require_write_approval: true,
        created_at: now,
        updated_at: now,
    };
    let saved1 = repo
        .upsert_storage_bot_grant(&grant1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        saved1.permissions,
        vec![
            StoragePermission::List,
            StoragePermission::Read,
            StoragePermission::Write
        ]
    );
    assert_eq!(saved1.allowed_scopes[0].path.as_deref(), Some("/docs"));
    assert!(saved1.require_write_approval);

    // Scoped approval flag toggle
    assert!(
        repo.set_storage_bot_write_approval(conn_id, bot1, false)
            .await
            .unwrap()
    );
    assert!(
        !repo
            .get_storage_bot_grant(conn_id, bot1)
            .await
            .unwrap()
            .unwrap()
            .require_write_approval
    );

    // Bot-bound storage_bot_write approval consumption rejects wrong bot_id
    let appr_id = new_uuid_v7();
    let call_id = format!("st-call-{}", new_uuid_v7());
    let (appr, _) = repo
        .insert_or_get_approval(&ApprovalRequest {
            id: appr_id,
            kind: ApprovalKind::HostAction,
            owner_user_id: owner_id.clone(),
            bot_id: Some(bot1),
            run_id: None,
            channel_id: None,
            message_id: None,
            source_call_id: Some(call_id.clone()),
            status: ApprovalStatus::ApprovalPending,
            policy_version: Some(1),
            read_lease_digest: None,
            request_payload: json!({
                "approvalType": "storage_bot_write",
                "connectionId": conn_id.to_string(),
                "toolName": "storage_write",
                "argsHash": "hash-abc",
            }),
            decision_payload: None,
            expires_at: Some(now + Duration::minutes(10)),
            decided_at: None,
            consumed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    repo.approve_request(appr.id, &owner_id, None, None)
        .await
        .unwrap()
        .unwrap();
    // Wrong bot2 cannot consume bot1's approval
    assert!(
        repo.consume_storage_bot_write_approval(
            &owner_id,
            bot2,
            &call_id,
            conn_id,
            "storage_write",
            "hash-abc",
        )
        .await
        .unwrap()
        .is_none()
    );
    // Matching bot1 consumes once
    assert!(
        repo.consume_storage_bot_write_approval(
            &owner_id,
            bot1,
            &call_id,
            conn_id,
            "storage_write",
            "hash-abc",
        )
        .await
        .unwrap()
        .is_some()
    );

    // Replace grants atomically and verify cascade delete on bot deletion
    let grant2 = StorageBotGrant {
        connection_id: conn_id,
        bot_id: bot2,
        owner_user_id: owner_id.clone(),
        permissions: vec![StoragePermission::List],
        allowed_scopes: vec![],
        require_write_approval: true,
        created_at: now,
        updated_at: now,
    };
    let replaced = repo
        .replace_storage_bot_grants_for_connection(conn_id, &owner_id, &[grant1, grant2])
        .await
        .unwrap();
    assert_eq!(replaced.len(), 2);

    // Deleting bot2 cascades only bot2's grant
    sqlx::query("DELETE FROM bots WHERE id = $1")
        .bind(bot2)
        .execute(&pool)
        .await
        .unwrap();
    let remaining = repo
        .list_storage_bot_grants_for_connection(conn_id)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].bot_id, bot1);

    // Deleting connection cascades remaining grant
    sqlx::query("DELETE FROM plugin_connections WHERE id = $1")
        .bind(conn_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        repo.list_storage_bot_grants_for_bot(bot1)
            .await
            .unwrap()
            .is_empty()
    );
}
