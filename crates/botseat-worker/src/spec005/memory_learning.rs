//! Per-turn background automatic memory extraction (`memory-learning`).
//!
//! Runs asynchronously after substantive user-initiated turns when the bot did not already mutate
//! its own memory during the turn, using the `background` model capability slot and enforcing a
//! `memory_revision` fence so stale extractions never overwrite newer tool or owner edits.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use botseat_core::enums::{MemoryScope, MemoryTier, MemoryVisibility};
use botseat_core::memory::{
    ExtractionFact, MEMORY_EXTRACTION_SYSTEM_PROMPT, build_extraction_user_prompt,
    gather_extraction_memories, is_memorable_exchange, normalize_memory_fact_text,
    parse_extracted_memories,
};
use botseat_core::models::MemoryFact;
use botseat_db::{AddMemoryInput, Spec005MemoryRepo};
use botseat_messaging::PromptCacheHints;
use sqlx::PgPool;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::agent_loop::{AgentTurnMessage, ModelTurnInput, ModelTurnProvider};
use crate::model_provider::{RoutedModelRuntime, TurnModelContext};
use crate::runtime::WakeupCallback;
use crate::spec005::dream::owner_today;

const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(30);
const EXTRACTION_MAX_OUTPUT_TOKENS: u32 = 1024;

#[derive(Debug, Clone)]
pub struct TurnMemoryExtractionRequest {
    pub bot_id: Uuid,
    pub run_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub user_message: String,
    pub assistant_message: String,
    pub observed_revision: i64,
}

fn memory_key(text: &str) -> String {
    normalize_memory_fact_text(text).to_lowercase()
}

/// Run background per-turn memory extraction using the shared `RoutedModelRuntime` (`background`
/// slot, falling back to `chat` if `background` returns `capability_disabled` because an
/// enterprise has not configured a dedicated `background` model route).
pub async fn run_turn_memory_extraction(
    pool: PgPool,
    model_runtime: Arc<RoutedModelRuntime>,
    wakeup: Option<WakeupCallback>,
    req: TurnMemoryExtractionRequest,
) {
    let make_ctx = |capability: &str| TurnModelContext {
        owner_user_id: req.owner_user_id.clone(),
        bot_id: Some(req.bot_id),
        run_id: Some(req.run_id),
        subagent_id: None,
        capability: capability.to_owned(),
        run_origin: Some("memory_extract".to_owned()),
        has_routine_origin: false,
        provider_override: None,
        model_override: None,
        reasoning_override: None,
        voice_stream: None,
        preview_publisher: None,
        cache_hints: Some(PromptCacheHints {
            cache_key: Some(format!("botseat:memory-extract:{}", req.bot_id)),
            layer0_system_chars: Some(MEMORY_EXTRACTION_SYSTEM_PROMPT.len()),
            enable_breakpoints: true,
            compaction_epoch: None,
            frozen_prefix_sha: None,
        }),
        project_id: None,
    };
    let primary_provider = model_runtime.provider_for_turn(make_ctx("background"));
    let fallback_provider = model_runtime.provider_for_turn(make_ctx("chat"));
    let _ = run_turn_memory_extraction_with_fallback(
        pool,
        primary_provider,
        Some(fallback_provider),
        wakeup,
        req,
    )
    .await;
}

/// Testable core extraction routine returning the number of persisted memory mutations.
pub async fn run_turn_memory_extraction_with_provider(
    pool: PgPool,
    provider: Arc<dyn ModelTurnProvider>,
    wakeup: Option<WakeupCallback>,
    req: TurnMemoryExtractionRequest,
) -> usize {
    run_turn_memory_extraction_with_fallback(pool, provider, None, wakeup, req).await
}

async fn infer_extraction_with_fallback(
    primary: &Arc<dyn ModelTurnProvider>,
    fallback: Option<&Arc<dyn ModelTurnProvider>>,
    model_input: &ModelTurnInput,
    bot_id: Uuid,
    run_id: Uuid,
) -> Option<String> {
    match tokio::time::timeout(EXTRACTION_TIMEOUT, primary.next_turn(model_input)).await {
        Ok(Ok(out)) => Some(out.assistant_text.unwrap_or_default()),
        Ok(Err(err)) if err.code() == "capability_disabled" && fallback.is_some() => {
            let fb = fallback.expect("checked is_some");
            debug!(
                bot_id = %bot_id,
                run_id = %run_id,
                error = %err,
                "Background memory extraction slot disabled; falling back to chat slot"
            );
            match tokio::time::timeout(EXTRACTION_TIMEOUT, fb.next_turn(model_input)).await {
                Ok(Ok(out)) => Some(out.assistant_text.unwrap_or_default()),
                Ok(Err(fb_err)) => {
                    warn!(
                        bot_id = %bot_id,
                        run_id = %run_id,
                        error = %fb_err,
                        "Per-turn memory extraction fallback inference failed"
                    );
                    None
                }
                Err(_) => {
                    warn!(
                        bot_id = %bot_id,
                        run_id = %run_id,
                        "Per-turn memory extraction fallback timed out"
                    );
                    None
                }
            }
        }
        Ok(Err(err)) => {
            warn!(bot_id = %bot_id, run_id = %run_id, error = %err, "Per-turn memory extraction inference failed");
            None
        }
        Err(_) => {
            warn!(bot_id = %bot_id, run_id = %run_id, "Per-turn memory extraction timed out");
            None
        }
    }
}

async fn run_turn_memory_extraction_with_fallback(
    pool: PgPool,
    provider: Arc<dyn ModelTurnProvider>,
    fallback_provider: Option<Arc<dyn ModelTurnProvider>>,
    wakeup: Option<WakeupCallback>,
    req: TurnMemoryExtractionRequest,
) -> usize {
    if !is_memorable_exchange(&req.user_message) {
        return 0;
    }

    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let scope_key = format!("agent:{}", req.bot_id);

    // Fast fence: if memory already changed during the turn (e.g. bot called UpdateMemory), skip.
    match mem_repo.get_memory_revision(&scope_key).await {
        Ok(rev) if rev != req.observed_revision => {
            debug!(
                bot_id = %req.bot_id,
                run_id = %req.run_id,
                observed = req.observed_revision,
                current = rev,
                "Skipping per-turn memory extraction because memory changed during the turn"
            );
            return 0;
        }
        Err(err) => {
            warn!(bot_id = %req.bot_id, error = %err, "Failed to read memory revision before extraction");
            return 0;
        }
        Ok(_) => {}
    }

    let active_facts = match mem_repo.list_bot_memories(req.bot_id, false, 500, 0).await {
        Ok(f) => f,
        Err(err) => {
            warn!(bot_id = %req.bot_id, error = %err, "Failed to load bot memories for extraction");
            return 0;
        }
    };

    let extraction_facts: Vec<ExtractionFact> = active_facts
        .iter()
        .map(|f| ExtractionFact {
            id: f.id,
            logical_id: f.logical_id.clone(),
            content: f.fact.clone(),
            tier: f.tier.as_str().to_owned(),
            created_at_ms: f.created_at.timestamp_millis(),
            importance: f64::from(f.importance),
        })
        .collect();
    let exchange_text = format!("{}\n{}", req.user_message, req.assistant_message);
    let existing = gather_extraction_memories(&extraction_facts, &exchange_text);
    let today = owner_today(&pool, &req.owner_user_id).await;
    let user_prompt = build_extraction_user_prompt(
        &req.user_message,
        &req.assistant_message,
        &existing,
        Some(&today),
    );

    let model_input = ModelTurnInput {
        messages: vec![
            AgentTurnMessage::new("system", MEMORY_EXTRACTION_SYSTEM_PROMPT),
            AgentTurnMessage::new("user", user_prompt),
        ],
        available_tools: Vec::new(),
        max_output_tokens: Some(EXTRACTION_MAX_OUTPUT_TOKENS),
    };

    let Some(raw_output) = infer_extraction_with_fallback(
        &provider,
        fallback_provider.as_ref(),
        &model_input,
        req.bot_id,
        req.run_id,
    )
    .await
    else {
        return 0;
    };

    let extracted = parse_extracted_memories(&raw_output, &existing);
    if extracted.is_empty() {
        return 0;
    }

    // Re-check stale revision fence before persisting anything.
    match mem_repo.get_memory_revision(&scope_key).await {
        Ok(rev) if rev != req.observed_revision => {
            debug!(
                bot_id = %req.bot_id,
                run_id = %req.run_id,
                observed = req.observed_revision,
                current = rev,
                "Discarding stale per-turn memory extraction after concurrent memory update"
            );
            return 0;
        }
        Err(err) => {
            warn!(bot_id = %req.bot_id, error = %err, "Failed to re-check memory revision");
            return 0;
        }
        Ok(_) => {}
    }

    let by_key: HashMap<String, &MemoryFact> = active_facts
        .iter()
        .map(|f| (memory_key(&f.fact), f))
        .collect();

    let mut applied = 0usize;

    for rep in &extracted.replacements {
        let Some(target) = by_key.get(&memory_key(&rep.old)) else {
            continue;
        };
        if target.origin.eq_ignore_ascii_case("owner") {
            continue;
        }
        match mem_repo
            .update_memory_fact(
                req.bot_id,
                target.id,
                &rep.fact,
                Some(MemoryTier::Profile),
                Some(&target.fact_hash),
                "extract",
                Some(req.run_id),
                None,
                rep.reason.as_deref(),
            )
            .await
        {
            Ok(_) => applied += 1,
            Err(err) => {
                warn!(bot_id = %req.bot_id, error = %err, "Failed to apply extracted memory replacement");
            }
        }
    }

    for rem in &extracted.removals {
        let Some(target) = by_key.get(&memory_key(&rem.fact)) else {
            continue;
        };
        if target.origin.eq_ignore_ascii_case("owner") {
            continue;
        }
        let reason = rem
            .reason
            .as_deref()
            .unwrap_or("Removed during background extraction");
        match mem_repo
            .retire_memory_fact(
                req.bot_id,
                &target.logical_id,
                reason,
                "extract",
                Some(req.run_id),
                None,
            )
            .await
        {
            Ok(_) => applied += 1,
            Err(err) => {
                warn!(bot_id = %req.bot_id, error = %err, "Failed to apply extracted memory retirement");
            }
        }
    }

    for add in &extracted.additions {
        let tier = match add.tier.as_str() {
            "profile" => MemoryTier::Profile,
            "note" => MemoryTier::Note,
            _ => MemoryTier::Log,
        };
        let reason = add
            .reason
            .clone()
            .unwrap_or_else(|| "Learned from conversation".to_owned());
        match mem_repo
            .add_memory_fact(&AddMemoryInput {
                bot_id: Some(req.bot_id),
                owner_user_id: req.owner_user_id.clone(),
                scope: MemoryScope::Agent,
                tier,
                visibility_class: MemoryVisibility::PersonalPrivate,
                fact: add.content.clone(),
                logical_id: None,
                importance: 0.5,
                origin: "extract".to_owned(),
                source: "extract".to_owned(),
                run_id: Some(req.run_id),
                actor_user_id: None,
                ownership_epoch: req.ownership_epoch,
                reason: Some(reason),
            })
            .await
        {
            Ok((_, duplicate, _)) => {
                if !duplicate {
                    applied += 1;
                }
            }
            Err(err) => {
                warn!(bot_id = %req.bot_id, error = %err, "Failed to persist extracted memory addition");
            }
        }
    }

    if applied > 0 {
        if let Some(w) = wakeup {
            w();
        }
        debug!(
            bot_id = %req.bot_id,
            run_id = %req.run_id,
            applied,
            "Persisted per-turn extracted memories"
        );
    }

    applied
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use botseat_core::CoreError;
    use botseat_core::ids::new_uuid_v7;
    use botseat_core::models::Bot;
    use botseat_db::Spec005BotRepo;
    use chrono::Utc;
    use serde_json::json;

    use super::*;
    use crate::agent_loop::ModelTurnOutput;

    async fn test_pool() -> Option<PgPool> {
        let base_url = std::env::var("TEST_DATABASE_URL").ok()?;
        botseat_db::validate_test_database_url(&base_url).unwrap();
        let pool = botseat_db::PgPoolFactory::connect_test(&base_url)
            .await
            .unwrap();
        botseat_db::run_migrations(&pool).await.unwrap();
        Some(pool)
    }

    async fn seed_bot(pool: &PgPool, name: &str) -> (Uuid, String) {
        let owner = format!("learn-owner-{}", &new_uuid_v7().simple().to_string()[..8]);
        let bot_id = new_uuid_v7();
        let bot = Bot {
            id: bot_id,
            owner_user_id: owner.clone(),
            name: name.to_owned(),
            title: None,
            description: None,
            instructions: "Helpful gardening assistant".to_owned(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: botseat_core::BotStatus::Active,
            onboarding_status: "ready".to_owned(),
            space_type: botseat_core::SpaceType::Personal,
            enterprise_lifecycle: botseat_core::EnterpriseLifecycle::Active,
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
            created_at: Utc::now(),
            updated_at: Utc::now(),
            archived_at: None,
        };
        Spec005BotRepo::new(pool.clone())
            .create_bot_with_dm(&bot)
            .await
            .unwrap();
        (bot_id, owner)
    }

    struct StaticExtractorProvider {
        reply: String,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ModelTurnProvider for StaticExtractorProvider {
        async fn next_turn(&self, _input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ModelTurnOutput {
                assistant_text: Some(self.reply.clone()),
                ..ModelTurnOutput::default()
            })
        }
    }

    #[tokio::test]
    async fn extracts_replaces_and_respects_revision_fence_against_pg17() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (bot_id, owner) = seed_bot(&pool, "Qingpu").await;
        let mem_repo = Spec005MemoryRepo::new(pool.clone());
        let scope_key = format!("agent:{bot_id}");

        // 1. Trivial chitchat skips without invoking the model.
        let calls = Arc::new(AtomicUsize::new(0));
        let provider: Arc<dyn ModelTurnProvider> = Arc::new(StaticExtractorProvider {
            reply: r#"profile: {"fact":"Should never run","reason":"test"}"#.to_owned(),
            calls: Arc::clone(&calls),
        });
        let rev0 = mem_repo.get_memory_revision(&scope_key).await.unwrap();
        let applied = run_turn_memory_extraction_with_provider(
            pool.clone(),
            provider,
            None,
            TurnMemoryExtractionRequest {
                bot_id,
                run_id: new_uuid_v7(),
                owner_user_id: owner.clone(),
                ownership_epoch: 1,
                user_message: "谢谢！".to_owned(),
                assistant_message: "不客气".to_owned(),
                observed_revision: rev0,
            },
        )
        .await;
        assert_eq!(applied, 0);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // 2. Substantive orchid preference turn extracts & saves a profile fact with origin="extract".
        let provider: Arc<dyn ModelTurnProvider> = Arc::new(StaticExtractorProvider {
            reply: r#"profile: {"fact":"主人喜欢养蝴蝶兰","reason":"用户在养花对话中提到"}"#
                .to_owned(),
            calls: Arc::clone(&calls),
        });
        let applied = run_turn_memory_extraction_with_provider(
            pool.clone(),
            provider,
            None,
            TurnMemoryExtractionRequest {
                bot_id,
                run_id: new_uuid_v7(),
                owner_user_id: owner.clone(),
                ownership_epoch: 1,
                user_message: "我平时特别喜欢养蝴蝶兰，冬天怎么浇水？".to_owned(),
                assistant_message: "记下了：你喜欢蝴蝶兰。冬天控制浇水……".to_owned(),
                observed_revision: rev0,
            },
        )
        .await;
        assert_eq!(applied, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let facts = mem_repo
            .list_bot_memories(bot_id, false, 50, 0)
            .await
            .unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].fact, "主人喜欢养蝴蝶兰");
        assert_eq!(facts[0].origin, "extract");

        // 3. Stale revision fence (simulating bot already updated memory during the turn) skips model.
        let provider: Arc<dyn ModelTurnProvider> = Arc::new(StaticExtractorProvider {
            reply: r#"profile: {"fact":"Stale fact","reason":"stale"}"#.to_owned(),
            calls: Arc::clone(&calls),
        });
        let applied = run_turn_memory_extraction_with_provider(
            pool.clone(),
            provider,
            None,
            TurnMemoryExtractionRequest {
                bot_id,
                run_id: new_uuid_v7(),
                owner_user_id: owner.clone(),
                ownership_epoch: 1,
                user_message: "我也喜欢喝龙井茶".to_owned(),
                assistant_message: "已保存".to_owned(),
                observed_revision: rev0, // stale! revision advanced in step 2
            },
        )
        .await;
        assert_eq!(applied, 0);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "model must not be called when revision already moved"
        );

        // 4. Replacement turn atomically supersedes the old fact.
        let rev1 = mem_repo.get_memory_revision(&scope_key).await.unwrap();
        let provider: Arc<dyn ModelTurnProvider> = Arc::new(StaticExtractorProvider {
            reply: r#"replace: {"old":"主人喜欢养蝴蝶兰","fact":"主人现在改养春兰","reason":"用户说换品种了"}"#.to_owned(),
            calls: Arc::clone(&calls),
        });
        let applied = run_turn_memory_extraction_with_provider(
            pool.clone(),
            provider,
            None,
            TurnMemoryExtractionRequest {
                bot_id,
                run_id: new_uuid_v7(),
                owner_user_id: owner.clone(),
                ownership_epoch: 1,
                user_message: "我最近把蝴蝶兰送人了，现在改养春兰".to_owned(),
                assistant_message: "春兰很雅致！".to_owned(),
                observed_revision: rev1,
            },
        )
        .await;
        assert_eq!(applied, 1);

        let facts = mem_repo
            .list_bot_memories(bot_id, false, 50, 0)
            .await
            .unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].fact, "主人现在改养春兰");
    }

    struct FailingProvider {
        code: &'static str,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl ModelTurnProvider for FailingProvider {
        async fn next_turn(
            &self,
            _input: &ModelTurnInput,
        ) -> Result<ModelTurnOutput, botseat_core::CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(botseat_core::CoreError::unavailable(
                self.code,
                "slot disabled",
            ))
        }
    }

    #[tokio::test]
    async fn extraction_falls_back_to_chat_only_on_capability_disabled() {
        let primary_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let primary: Arc<dyn ModelTurnProvider> = Arc::new(FailingProvider {
            code: "capability_disabled",
            calls: Arc::clone(&primary_calls),
        });
        let fallback: Arc<dyn ModelTurnProvider> = Arc::new(StaticExtractorProvider {
            reply: "add: 元素硅中试进度65%".to_owned(),
            calls: Arc::clone(&fallback_calls),
        });
        let input = ModelTurnInput {
            messages: vec![AgentTurnMessage::new("user", "test")],
            available_tools: Vec::new(),
            max_output_tokens: Some(128),
        };
        let out = infer_extraction_with_fallback(
            &primary,
            Some(&fallback),
            &input,
            new_uuid_v7(),
            new_uuid_v7(),
        )
        .await;
        assert_eq!(out.as_deref(), Some("add: 元素硅中试进度65%"));
        assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);

        // Non-capability_disabled errors must NOT silently fall back.
        let other_err_calls = Arc::new(AtomicUsize::new(0));
        let other_fb_calls = Arc::new(AtomicUsize::new(0));
        let budget_primary: Arc<dyn ModelTurnProvider> = Arc::new(FailingProvider {
            code: "budget_exhausted",
            calls: Arc::clone(&other_err_calls),
        });
        let other_fb: Arc<dyn ModelTurnProvider> = Arc::new(StaticExtractorProvider {
            reply: "should not run".to_owned(),
            calls: Arc::clone(&other_fb_calls),
        });
        let out2 = infer_extraction_with_fallback(
            &budget_primary,
            Some(&other_fb),
            &input,
            new_uuid_v7(),
            new_uuid_v7(),
        )
        .await;
        assert_eq!(out2, None);
        assert_eq!(other_err_calls.load(Ordering::SeqCst), 1);
        assert_eq!(other_fb_calls.load(Ordering::SeqCst), 0);
    }
}
