//! Ephemeral PostgreSQL 17 integration tests for Spec 008 `botseat-db` repositories.

use std::collections::HashMap;
use std::sync::Arc;

use botseat_core::enums::{AccountingStatus, BotStatus, EnterpriseLifecycle, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::model_governance::{
    PersonalUsageSummaryStatus, UsagePeriod, UsageTaskType, verify_four_dimension_conservation,
};
use botseat_core::models::{Bot, InferenceProvider, ModelUsageRecord, User};
use botseat_core::transcription::TranscriptionProviderKind;
use botseat_core::web_tools::{WebScheduleStrategy, WebToolKind, WebToolSchedule};
use botseat_db::{
    BotRepo, IdentityRepo, InferenceProviderRepo, InferenceSelectionSettings, ModelSettingsRepo,
    ModelUsageRepo, PgPoolFactory, TranscriptionSettingsUpdate, WebProviderCheckRecord,
    WebProviderSecretMutation, run_migrations, validate_test_database_url,
};
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec008-test-auth-secret-32-bytes!!";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_s8_{}", &suffix[..14]);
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

#[tokio::test]
async fn inference_provider_crud_encrypted_creds_and_active_delete_guard() {
    let pool = isolated_pg_pool().await;
    let providers = InferenceProviderRepo::new(pool.clone());
    let settings = ModelSettingsRepo::new(pool.clone());
    let now = Utc::now();

    let custom = InferenceProvider {
        id: "deepseek-api".to_owned(),
        display_name: "DeepSeek".to_owned(),
        api_format: "openai-completions".to_owned(),
        base_url: "https://api.deepseek.com/v1".to_owned(),
        auth_kind: "api_key".to_owned(),
        credentials_enc: None,
        models_json: json!([]),
        is_custom: true,
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    providers.upsert(&custom).await.unwrap();
    let updated = providers
        .save_credentials_json(
            "deepseek-api",
            AUTH_SECRET,
            &json!({ "apiKey": "sk-ds-live" }),
        )
        .await
        .unwrap();
    let dec = InferenceProviderRepo::decrypt_credentials_json(AUTH_SECRET, &updated)
        .unwrap()
        .unwrap();
    assert_eq!(dec["apiKey"], "sk-ds-live");

    // Mark as active default provider -> delete & disconnect must fail with 409 provider_in_use
    settings
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "deepseek-api".to_owned(),
            model_id: "deepseek-chat".to_owned(),
            reasoning: "medium".to_owned(),
            context_window_limit: Some(64_000),
            compaction_threshold_percent: Some(90),
        })
        .await
        .unwrap();

    let del_err = providers.delete_custom("deepseek-api").await.unwrap_err();
    assert_eq!(del_err.to_core_error().http_status(), 409);
    assert_eq!(del_err.to_core_error().code(), "provider_in_use");

    let disc_err = providers.disconnect("deepseek-api").await.unwrap_err();
    assert_eq!(disc_err.to_core_error().http_status(), 409);

    // Switch default provider away -> deletion succeeds cleanly
    settings
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "openai".to_owned(),
            model_id: "gpt-5".to_owned(),
            reasoning: "medium".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: Some(90),
        })
        .await
        .unwrap();

    assert!(providers.delete_custom("deepseek-api").await.unwrap());
    assert!(providers.get("deepseek-api").await.unwrap().is_none());
}

#[tokio::test]
async fn web_providers_concurrent_round_robin_and_stale_check_discard() {
    let pool = isolated_pg_pool().await;
    let settings = Arc::new(ModelSettingsRepo::new(pool));

    // Configure 2 search providers in round_robin mode
    let view = settings
        .patch_web_providers_atomic(
            AUTH_SECRET,
            Some((
                WebToolSchedule {
                    strategy: WebScheduleStrategy::RoundRobin,
                    providers: vec!["exa".to_owned(), "brave".to_owned()],
                    cursor: 0,
                },
                Some(Some("exa".to_owned())),
            )),
            None,
            &[
                WebProviderSecretMutation {
                    tool: WebToolKind::Search,
                    provider: "exa".to_owned(),
                    api_key: Some("exa-secret-1".to_owned()),
                },
                WebProviderSecretMutation {
                    tool: WebToolKind::Search,
                    provider: "brave".to_owned(),
                    api_key: Some("brave-secret-1".to_owned()),
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(view.search.providers, vec!["exa", "brave"]);
    assert_eq!(view.fetch.providers, vec!["builtin"]);

    // 16 concurrent round_robin acquisitions -> exactly 8 exa + 8 brave, zero lost cursor updates!
    let mut handles = Vec::new();
    for _ in 0..16 {
        let s = Arc::clone(&settings);
        handles.push(tokio::spawn(async move {
            let plan = s
                .acquire_web_runtime_plan(WebToolKind::Search, AUTH_SECRET)
                .await
                .unwrap();
            assert_eq!(plan.providers.len(), 1);
            plan.providers[0].provider.clone()
        }));
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for h in handles {
        *counts.entry(h.await.unwrap()).or_default() += 1;
    }
    assert_eq!(counts.get("exa"), Some(&8));
    assert_eq!(counts.get("brave"), Some(&8));

    // Stale check discard when API key rotates concurrently
    let (_key, fp_old) = settings
        .get_web_provider_credential(WebToolKind::Search, "exa", AUTH_SECRET)
        .await
        .unwrap();
    assert!(fp_old.is_some());

    // Record check matching fp_old -> succeeds
    let ok = settings
        .record_web_provider_check_if_fresh(
            WebToolKind::Search,
            "exa",
            fp_old.as_deref(),
            WebProviderCheckRecord {
                status: "passed".to_owned(),
                message: "ok".to_owned(),
                checked_at: Utc::now(),
            },
        )
        .await
        .unwrap();
    assert!(ok);

    // Rotate API key -> clears check AND causes stale check writeback with fp_old to be discarded
    let after_rotate = settings
        .patch_web_providers_atomic(
            AUTH_SECRET,
            None,
            None,
            &[WebProviderSecretMutation {
                tool: WebToolKind::Search,
                provider: "exa".to_owned(),
                api_key: Some("exa-secret-2".to_owned()),
            }],
        )
        .await
        .unwrap();
    let exa_state = after_rotate
        .search_providers
        .iter()
        .find(|p| p.provider == "exa")
        .unwrap();
    assert!(exa_state.check.is_none());

    let stale_written = settings
        .record_web_provider_check_if_fresh(
            WebToolKind::Search,
            "exa",
            fp_old.as_deref(),
            WebProviderCheckRecord {
                status: "failed".to_owned(),
                message: "stale".to_owned(),
                checked_at: Utc::now(),
            },
        )
        .await
        .unwrap();
    assert!(!stale_written);
}

#[tokio::test]
async fn transcription_settings_enforce_endpoint_secret_isolation() {
    let pool = isolated_pg_pool().await;
    let settings = ModelSettingsRepo::new(pool);

    let saved = settings
        .save_transcription_settings(
            AUTH_SECRET,
            &TranscriptionSettingsUpdate {
                enabled: true,
                provider: TranscriptionProviderKind::OpenaiCompatible,
                base_url: Some("https://stt-a.example/v1".to_owned()),
                model: "whisper-1".to_owned(),
                language: "zh".to_owned(),
                api_key: Some("sk-transcribe-9988".to_owned()),
                clear_api_key: false,
            },
        )
        .await
        .unwrap();
    assert!(saved.has_api_key);
    assert_eq!(saved.api_key_suffix.as_deref(), Some("9988"));

    // Changing baseUrl without replacing or clearing secret MUST fail
    let err = settings
        .save_transcription_settings(
            AUTH_SECRET,
            &TranscriptionSettingsUpdate {
                enabled: true,
                provider: TranscriptionProviderKind::OpenaiCompatible,
                base_url: Some("https://stt-b.example/v1".to_owned()),
                model: "whisper-1".to_owned(),
                language: "zh".to_owned(),
                api_key: None,
                clear_api_key: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_core_error().code(),
        "transcription_secret_endpoint_mismatch"
    );

    // Explicitly clearing key allows endpoint switch
    let cleared = settings
        .save_transcription_settings(
            AUTH_SECRET,
            &TranscriptionSettingsUpdate {
                enabled: true,
                provider: TranscriptionProviderKind::OpenaiCompatible,
                base_url: Some("https://stt-b.example/v1".to_owned()),
                model: "whisper-1".to_owned(),
                language: "zh".to_owned(),
                api_key: None,
                clear_api_key: true,
            },
        )
        .await
        .unwrap();
    assert!(!cleared.has_api_key);
    assert_eq!(cleared.api_key_suffix, None);
}

#[tokio::test]
async fn model_usage_idempotency_unknown_upgrade_and_four_dim_conservation() {
    let pool = isolated_pg_pool().await;
    let identity = IdentityRepo::new(pool.clone());
    let bots = BotRepo::new(pool.clone());
    let usage = ModelUsageRepo::new(pool.clone());
    let now = Utc::now();

    let user = User {
        id: "owner-1".to_owned(),
        username: Some("owner".to_owned()),
        display_name: Some("Owner".to_owned()),
        email: None,
        account_source: "local".to_owned(),
        password_hash: None,
        password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
        is_shadow: false,
        created_at: now,
        updated_at: now,
    };
    identity.upsert_user(&user).await.unwrap();

    let bot_id = new_uuid_v7();
    let deleted_bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: user.id.clone(),
        name: "Alpha Bot".to_owned(),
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
        environment_mode: "default".to_owned(),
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
    };
    bots.insert_bot(&bot).await.unwrap();

    // Insert a subagent under Alpha Bot
    let subagent_id = new_uuid_v7();
    let parent_run_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO subagents (id, parent_bot_id, parent_run_id, launch_call_id, subagent_type, prompt, status)
        VALUES ($1, $2, $3, 'call-1', 'executor', 'do work', 'completed')
        "#,
    )
    .bind(subagent_id)
    .bind(bot_id)
    .bind(parent_run_id)
    .execute(&pool)
    .await
    .unwrap();

    // 1. Unknown record -> tokens forced to NULL even if caller passed Some(0)
    let inv_upgrade = format!("inv-{}", new_uuid_v7());
    let rec_unknown = ModelUsageRecord {
        id: new_uuid_v7(),
        invocation_id: inv_upgrade.clone(),
        space_mode: SpaceType::Personal,
        space_id: "personal".to_owned(),
        owner_user_id: user.id.clone(),
        bot_id: Some(bot_id),
        ownership_epoch: 1,
        run_id: None,
        subagent_id: None,
        capability: "chat".to_owned(),
        task_kind: "chat".to_owned(),
        runtime_engine: "native".to_owned(),
        adapter_id: None,
        provider_id: "openai".to_owned(),
        model_id: "gpt-5".to_owned(),
        accounting_status: AccountingStatus::Unknown,
        input_tokens: Some(0),
        output_tokens: Some(0),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        cost_micros: None,
        reported_to_hub_at: Some(now),
        created_at: now - Duration::minutes(10),
    };
    usage.record_usage_idempotent(&rec_unknown).await.unwrap();
    let stored_u = usage
        .get_by_invocation_id(&inv_upgrade)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored_u.accounting_status, AccountingStatus::Unknown);
    assert_eq!(stored_u.input_tokens, None);
    assert_eq!(stored_u.output_tokens, None);

    // 2. Delayed known report upgrades unknown -> known and resets reported_to_hub_at = NULL
    let mut rec_known = rec_unknown.clone();
    rec_known.id = new_uuid_v7();
    rec_known.accounting_status = AccountingStatus::Known;
    rec_known.input_tokens = Some(100);
    rec_known.output_tokens = Some(50);
    assert!(usage.record_usage_idempotent(&rec_known).await.unwrap());
    let upgraded = usage
        .get_by_invocation_id(&inv_upgrade)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(upgraded.accounting_status, AccountingStatus::Known);
    assert_eq!(upgraded.input_tokens, Some(100));
    assert_eq!(upgraded.output_tokens, Some(50));
    assert_eq!(upgraded.reported_to_hub_at, None);

    // Replay same invocation_id does NOT double count
    assert!(!usage.record_usage_idempotent(&rec_known).await.unwrap());

    // 3. Subagent call merges into Alpha Bot; deleted bot call marked deleted=true; unknown call makes summary Partial; system call -> __system__
    let subagent_rec = ModelUsageRecord {
        id: new_uuid_v7(),
        invocation_id: format!("inv-{}", new_uuid_v7()),
        space_mode: SpaceType::Personal,
        space_id: "personal".to_owned(),
        owner_user_id: user.id.clone(),
        bot_id: None,
        ownership_epoch: 1,
        run_id: None,
        subagent_id: Some(subagent_id),
        capability: "automation".to_owned(),
        task_kind: "routine".to_owned(),
        runtime_engine: "native".to_owned(),
        adapter_id: None,
        provider_id: "anthropic".to_owned(),
        model_id: "claude-sonnet-4-5".to_owned(),
        accounting_status: AccountingStatus::Known,
        input_tokens: Some(300),
        output_tokens: Some(200),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        cost_micros: None,
        reported_to_hub_at: None,
        created_at: now - Duration::minutes(5),
    };
    usage.record_usage_idempotent(&subagent_rec).await.unwrap();

    let deleted_bot_rec = ModelUsageRecord {
        id: new_uuid_v7(),
        invocation_id: format!("inv-{}", new_uuid_v7()),
        space_mode: SpaceType::Personal,
        space_id: "personal".to_owned(),
        owner_user_id: user.id.clone(),
        bot_id: Some(deleted_bot_id),
        ownership_epoch: 1,
        run_id: None,
        subagent_id: None,
        capability: "acp".to_owned(),
        task_kind: "cloud_computer".to_owned(),
        runtime_engine: "acp".to_owned(),
        adapter_id: None,
        provider_id: "openai".to_owned(),
        model_id: "gpt-5".to_owned(),
        accounting_status: AccountingStatus::Unknown,
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        cost_micros: None,
        reported_to_hub_at: None,
        created_at: now - Duration::minutes(2),
    };
    usage
        .record_usage_idempotent(&deleted_bot_rec)
        .await
        .unwrap();

    let system_rec = ModelUsageRecord {
        id: new_uuid_v7(),
        invocation_id: format!("inv-{}", new_uuid_v7()),
        space_mode: SpaceType::Personal,
        space_id: "personal".to_owned(),
        owner_user_id: user.id.clone(),
        bot_id: None,
        ownership_epoch: 1,
        run_id: None,
        subagent_id: None,
        capability: "background".to_owned(),
        task_kind: "other".to_owned(),
        runtime_engine: "native".to_owned(),
        adapter_id: None,
        provider_id: "deepseek-api".to_owned(),
        model_id: "deepseek-chat".to_owned(),
        accounting_status: AccountingStatus::Known,
        input_tokens: Some(40),
        output_tokens: Some(10),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        cost_micros: None,
        reported_to_hub_at: None,
        created_at: now - Duration::minutes(1),
    };
    usage.record_usage_idempotent(&system_rec).await.unwrap();

    let details = usage
        .query_personal_usage_details("personal", UsagePeriod::Today, 480, now)
        .await
        .unwrap();

    assert_eq!(details.summary.status, PersonalUsageSummaryStatus::Partial);
    assert_eq!(details.summary.invocation_count, 4);
    assert_eq!(details.summary.known_invocation_count, 3);
    assert_eq!(details.summary.unknown_invocation_count, 1);
    assert_eq!(details.summary.total_tokens, Some(150 + 500 + 50));
    assert!(verify_four_dimension_conservation(&details));
    assert_eq!(details.by_period.len(), 24);
    assert_eq!(
        details
            .by_task_type
            .iter()
            .map(|r| r.task_type)
            .collect::<Vec<_>>(),
        UsageTaskType::FIXED_ORDER
    );

    // Alpha Bot merged its own call (150) + subagent call (500) = 650
    let alpha = details
        .by_bot
        .iter()
        .find(|b| b.bot_id == bot_id.to_string())
        .unwrap();
    assert_eq!(alpha.bot_name, "Alpha Bot");
    assert!(!alpha.deleted);
    assert_eq!(alpha.total_tokens, Some(650));

    // Deleted bot flagged deleted = true with total_tokens = None (unknown)
    let del = details
        .by_bot
        .iter()
        .find(|b| b.bot_id == deleted_bot_id.to_string())
        .unwrap();
    assert!(del.deleted);
    assert_eq!(del.total_tokens, None);

    // System bucket present
    let sys = details
        .by_bot
        .iter()
        .find(|b| b.bot_id == "__system__")
        .unwrap();
    assert_eq!(sys.total_tokens, Some(50));
}

#[tokio::test]
async fn model_usage_100k_rows_four_dim_query_p95_under_150ms_with_index_scan() {
    let pool = isolated_pg_pool().await;
    let usage = ModelUsageRepo::new(pool.clone());
    let now = Utc::now();

    // Bulk-insert 100,000 realistic rows over the past 29 days inside `model_usage_records`
    sqlx::query(
        r#"
        INSERT INTO model_usage_records (
            id, invocation_id, space_mode, space_id, owner_user_id,
            bot_id, ownership_epoch, run_id, subagent_id,
            capability, task_kind, runtime_engine, adapter_id,
            provider_id, model_id, accounting_status,
            input_tokens, output_tokens, created_at
        )
        SELECT
            gen_random_uuid(),
            'perf-inv-' || g::text,
            'personal',
            'personal',
            'owner-perf',
            NULL,
            1,
            NULL,
            NULL,
            CASE (g % 4)
                WHEN 0 THEN 'chat'
                WHEN 1 THEN 'automation'
                WHEN 2 THEN 'acp'
                ELSE 'background'
            END,
            CASE (g % 4)
                WHEN 0 THEN 'chat'
                WHEN 1 THEN 'routine'
                WHEN 2 THEN 'cloud_computer'
                ELSE 'other'
            END,
            CASE WHEN (g % 4) = 2 THEN 'acp' ELSE 'native' END,
            NULL,
            CASE (g % 3)
                WHEN 0 THEN 'openai'
                WHEN 1 THEN 'anthropic'
                ELSE 'deepseek'
            END,
            CASE (g % 3)
                WHEN 0 THEN 'gpt-5'
                WHEN 1 THEN 'claude-sonnet-4-5'
                ELSE 'deepseek-chat'
            END,
            CASE WHEN (g % 20) = 0 THEN 'unknown' ELSE 'known' END,
            CASE WHEN (g % 20) = 0 THEN NULL ELSE 120 END,
            CASE WHEN (g % 20) = 0 THEN NULL ELSE 30 END,
            $1 - (((g::bigint * 25) % 2500000) * interval '1 second')
        FROM generate_series(1, 100000) AS g
        "#,
    )
    .bind(now - Duration::seconds(10))
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("ANALYZE model_usage_records")
        .execute(&pool)
        .await
        .unwrap();

    // Verify EXPLAIN hits BOTH composite indexes defined in `0001_init.sql`:
    // 1. `idx_model_usage_owner_created (owner_user_id, created_at DESC)`
    // 2. `idx_model_usage_unreported (space_mode, created_at) WHERE reported_to_hub_at IS NULL`
    let explain_owner: serde_json::Value = sqlx::query_scalar(
        r#"
        EXPLAIN (FORMAT JSON)
        SELECT id, input_tokens, output_tokens
        FROM model_usage_records
        WHERE owner_user_id = 'owner-perf'
          AND created_at >= $1
          AND created_at < $2
        "#,
    )
    .bind(now - Duration::hours(6))
    .bind(now)
    .fetch_one(&pool)
    .await
    .unwrap();
    let explain_owner_text = explain_owner.to_string();
    assert!(
        explain_owner_text.contains("idx_model_usage_owner_created"),
        "expected PG17 planner to hit idx_model_usage_owner_created, got: {explain_owner_text}"
    );

    let explain_unreported: serde_json::Value = sqlx::query_scalar(
        r#"
        EXPLAIN (FORMAT JSON)
        SELECT id
        FROM model_usage_records
        WHERE space_mode = 'personal'
          AND reported_to_hub_at IS NULL
          AND created_at >= $1
          AND created_at < $2
        "#,
    )
    .bind(now - Duration::hours(6))
    .bind(now)
    .fetch_one(&pool)
    .await
    .unwrap();
    let explain_unreported_text = explain_unreported.to_string();
    assert!(
        explain_unreported_text.contains("idx_model_usage_unreported"),
        "expected PG17 planner to hit idx_model_usage_unreported, got: {explain_unreported_text}"
    );

    // Warm up query cache once, then measure 20 runs of 30d 4-dimension aggregation
    let warmup = usage
        .query_personal_usage_details("personal", UsagePeriod::Last30Days, 0, now)
        .await
        .unwrap();
    assert_eq!(warmup.summary.invocation_count, 100_000);
    assert_eq!(warmup.summary.known_invocation_count, 95_000);
    assert_eq!(warmup.summary.unknown_invocation_count, 5_000);
    assert_eq!(warmup.summary.total_tokens, Some(95_000 * 150));
    assert!(verify_four_dimension_conservation(&warmup));

    let mut samples_ms = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = std::time::Instant::now();
        let d = usage
            .query_personal_usage_details("personal", UsagePeriod::Last30Days, 0, now)
            .await
            .unwrap();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(d.summary.invocation_count, 100_000);
        assert!(verify_four_dimension_conservation(&d));
        samples_ms.push(elapsed_ms);
    }
    samples_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95_ms = samples_ms[18]; // 19th of 20 sorted samples (strict P95)
    eprintln!(
        "100k model_usage_records 4-dim aggregation latencies (20 runs, ms): {:?}, p95={:.2}ms",
        samples_ms
            .iter()
            .map(|v| format!("{v:.1}"))
            .collect::<Vec<_>>(),
        p95_ms
    );
    let budget_ms = if std::env::var("CI").is_ok() {
        300.0
    } else {
        150.0
    };
    assert!(
        p95_ms < budget_ms,
        "100k-row 4-dim aggregation P95 exceeded {budget_ms:.0}ms budget: {p95_ms:.2}ms"
    );
}
