//! Dream turn execution (`Spec 005.2`): gathers transcript material, runs the four-phase dream
//! prompt, and applies (auto) or records (review) `memory_write` / `memory_retire` edits under the
//! `MemoryCurationGuardState` guardrails.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{MemoryScope, MemoryTier, MemoryVisibility};
use botseat_core::memory::{
    CurationActionDecision, DreamApplyMode, DreamOperation, DreamRecord, MemoryCurationGuardState,
    build_dream_prompt, build_dream_system_prompt, truncate_chars,
};
use botseat_core::models::Bot;
use botseat_db::{
    AddMemoryInput, DbError, Spec005CalendarRepo, Spec005DreamRepo, Spec005MemoryRepo,
    TaskSettingsRepo,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_loop::{
    AgentTurnConfig, CustomToolHandler, ModelTurnProvider, NativeAgentLoop, ToolDescriptor,
};
use crate::sandbox::{NoneDriver, SandboxExecutionDriver};
use crate::spec005::executor::{BotTurnOutcome, CurationTurnRequest};

const DREAM_SUMMARY_MAX_CHARS: usize = 600;

/// Memory tools available while dreaming. In `Review` mode edits are only recorded as proposals.
pub(crate) struct CurationMemoryToolHandler {
    pub(crate) pool: PgPool,
    pub(crate) bot_id: Uuid,
    pub(crate) run_id: Uuid,
    pub(crate) owner_user_id: String,
    pub(crate) ownership_epoch: i32,
    pub(crate) apply_mode: DreamApplyMode,
    pub(crate) guard: Arc<Mutex<MemoryCurationGuardState>>,
    pub(crate) mutations: Arc<AtomicUsize>,
    pub(crate) hit_budget: Arc<AtomicBool>,
    pub(crate) operations: Arc<Mutex<Vec<DreamOperation>>>,
}

impl CurationMemoryToolHandler {
    fn record(
        &self,
        action: &str,
        logical_id: Option<String>,
        fact: &str,
        tier: Option<&str>,
        reason: Option<&str>,
        status: &str,
    ) -> String {
        let mut ops = self.operations.lock().unwrap_or_else(|e| e.into_inner());
        let id = format!("op-{}", ops.len() + 1);
        ops.push(DreamOperation {
            id: id.clone(),
            action: action.to_owned(),
            logical_id,
            fact: fact.to_owned(),
            tier: tier.map(str::to_owned),
            reason: reason.map(str::to_owned),
            status: status.to_owned(),
        });
        id
    }

    fn already_proposed_retire(&self, logical_id: &str) -> bool {
        self.operations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|op| op.action == "retire" && op.logical_id.as_deref() == Some(logical_id))
    }

    async fn handle_retire(&self, args: &Value) -> Result<String, CoreError> {
        let logical_id = args
            .get("logicalId")
            .or_else(|| args.get("logical_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::validation("invalid_tool_args", "memory_retire requires logicalId")
            })?;
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 200)
            .unwrap_or("dream");

        let repo = Spec005MemoryRepo::new(self.pool.clone());
        let active = repo
            .list_bot_memories(self.bot_id, false, 1_000, 0)
            .await
            .map_err(|e| e.to_core_error())?
            .into_iter()
            .find(|f| f.logical_id == logical_id || f.id.to_string() == logical_id);
        let Some(target) = active else {
            return Ok(json!({ "retired": false, "refused": true, "reason": "Active memory fact not found" })
                .to_string());
        };
        if self.already_proposed_retire(&target.logical_id) {
            return Ok(json!({ "retired": false, "refused": true, "reason": "Already retired in this dream" })
                .to_string());
        }

        let decision = {
            let mut guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
            guard.try_retire(&target.origin)
        };
        if let CurationActionDecision::Refused {
            reason: refuse_reason,
            mark_partial,
        } = decision
        {
            if mark_partial {
                self.hit_budget.store(true, Ordering::SeqCst);
            }
            self.record(
                "retire",
                Some(target.logical_id.clone()),
                &target.fact,
                Some(target.tier.as_str()),
                Some(reason),
                "refused",
            );
            return Ok(json!({
                "retired": false,
                "refused": true,
                "reason": refuse_reason,
                "partial": mark_partial
            })
            .to_string());
        }

        if self.apply_mode == DreamApplyMode::Review {
            self.record(
                "retire",
                Some(target.logical_id.clone()),
                &target.fact,
                Some(target.tier.as_str()),
                Some(reason),
                "proposed",
            );
            return Ok(json!({
                "retired": true,
                "proposed": true,
                "logicalId": target.logical_id,
                "note": "Recorded as a proposal; it takes effect after the owner reviews this dream."
            })
            .to_string());
        }

        let (retired, _) = repo
            .retire_memory_fact(
                self.bot_id,
                &target.logical_id,
                reason,
                "curation",
                Some(self.run_id),
                Some(&self.owner_user_id),
            )
            .await
            .map_err(|e| e.to_core_error())?;
        self.mutations.fetch_add(1, Ordering::SeqCst);
        self.record(
            "retire",
            Some(retired.logical_id.clone()),
            &retired.fact,
            Some(retired.tier.as_str()),
            Some(reason),
            "applied",
        );
        Ok(json!({ "retired": true, "logicalId": retired.logical_id }).to_string())
    }

    async fn handle_write(&self, args: &Value) -> Result<String, CoreError> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("add");
        let logical_id = args
            .get("logicalId")
            .or_else(|| args.get("logical_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let overwrites = logical_id.is_some();
        let fact = args
            .get("fact")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 200);
        let tier = match args.get("tier").and_then(Value::as_str) {
            Some("profile") | Some("permanent") => MemoryTier::Profile,
            Some("log") => MemoryTier::Log,
            _ => MemoryTier::Note,
        };
        if !overwrites && action == "add" && fact.is_none() {
            return Err(CoreError::validation(
                "invalid_tool_args",
                "memory_write requires fact",
            ));
        }

        let decision = {
            let mut guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
            guard.try_update_memory(if overwrites { "replace" } else { action })
        };
        if let CurationActionDecision::Refused {
            reason: refuse_reason,
            mark_partial,
        } = decision
        {
            if mark_partial {
                self.hit_budget.store(true, Ordering::SeqCst);
            }
            self.record(
                "add",
                logical_id.map(str::to_owned),
                fact.unwrap_or(""),
                Some(tier.as_str()),
                reason.or(Some(refuse_reason.as_str())),
                "refused",
            );
            return Ok(json!({
                "written": false,
                "refused": true,
                "reason": refuse_reason,
                "partial": mark_partial
            })
            .to_string());
        }

        let fact = fact.ok_or_else(|| {
            CoreError::validation("invalid_tool_args", "memory_write requires fact")
        })?;

        if self.apply_mode == DreamApplyMode::Review {
            self.record("add", None, fact, Some(tier.as_str()), reason, "proposed");
            return Ok(json!({
                "written": true,
                "proposed": true,
                "note": "Recorded as a proposal; it takes effect after the owner reviews this dream."
            })
            .to_string());
        }

        let repo = Spec005MemoryRepo::new(self.pool.clone());
        let (saved, duplicate, _) = repo
            .add_memory_fact(&AddMemoryInput {
                bot_id: Some(self.bot_id),
                owner_user_id: self.owner_user_id.clone(),
                scope: MemoryScope::Agent,
                tier,
                visibility_class: MemoryVisibility::PersonalPrivate,
                fact: fact.to_owned(),
                logical_id: None,
                importance: 0.5,
                origin: "curation".to_owned(),
                source: "curation".to_owned(),
                run_id: Some(self.run_id),
                actor_user_id: Some(self.owner_user_id.clone()),
                ownership_epoch: self.ownership_epoch,
                reason: reason.map(str::to_owned),
            })
            .await
            .map_err(|e| e.to_core_error())?;
        if !duplicate {
            self.mutations.fetch_add(1, Ordering::SeqCst);
            self.record(
                "add",
                Some(saved.logical_id.clone()),
                &saved.fact,
                Some(tier.as_str()),
                reason,
                "applied",
            );
        }
        Ok(
            json!({ "written": true, "duplicate": duplicate, "logicalId": saved.logical_id })
                .to_string(),
        )
    }
}

#[async_trait]
impl CustomToolHandler for CurationMemoryToolHandler {
    fn extra_tools(&self) -> Vec<ToolDescriptor> {
        vec![
            ToolDescriptor {
                name: "memory_retire".to_owned(),
                namespace: "memory".to_owned(),
                description: "Let an outdated, duplicated or contradicted non-owner memory fact fade (soft retire) by logicalId".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "logicalId": {
                            "type": "string",
                            "description": "Logical ID of the memory fact to retire"
                        },
                        "reason": {
                            "type": "string",
                            "description": "Short reason why this fact fades (1..=200 chars)"
                        }
                    },
                    "required": ["logicalId"]
                }),
                requires_sandbox: false,
                untrusted_output: false,
            },
            ToolDescriptor {
                name: "memory_write".to_owned(),
                namespace: "memory".to_owned(),
                description: "Record one new or merged durable memory fact (cannot overwrite existing facts)".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "fact": {
                            "type": "string",
                            "description": "Self-contained memory fact text with absolute dates"
                        },
                        "tier": {
                            "type": "string",
                            "enum": ["profile", "note", "log"],
                            "description": "profile = lasting facts about the owner; note = working knowledge; log = dated events"
                        },
                        "reason": {
                            "type": "string",
                            "description": "Short reason, e.g. which conversation it came from"
                        }
                    },
                    "required": ["fact"]
                }),
                requires_sandbox: false,
                untrusted_output: false,
            },
        ]
    }

    async fn handle_tool(
        &self,
        _call_id: &str,
        tool_name: &str,
        args: &Value,
        _cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError> {
        match tool_name {
            "memory_retire" => self.handle_retire(args).await.map(Some),
            "memory_write" => self.handle_write(args).await.map(Some),
            _ => Ok(None),
        }
    }
}

pub(crate) async fn owner_today(pool: &PgPool, user_id: &str) -> String {
    let cal = Spec005CalendarRepo::new(pool.clone());
    let now = Utc::now();
    match cal.effective_owner_time_zone(user_id).await {
        Ok(tz) => match cal.utc_to_local_naive(now, &tz).await {
            Ok(local) => format!("{} ({tz})", local.format("%Y-%m-%d %A")),
            Err(_) => now.format("%Y-%m-%d").to_string(),
        },
        Err(_) => now.format("%Y-%m-%d").to_string(),
    }
}

/// Run one dream for `bot` with `model` and return its journal in `result_summary.dream`.
pub(crate) async fn run_dream_turn(
    pool: &PgPool,
    bot: &Bot,
    model: Arc<dyn ModelTurnProvider>,
    req: CurationTurnRequest,
) -> Result<BotTurnOutcome, DbError> {
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let facts = mem_repo
        .list_bot_memories(req.bot_id, false, 200, 0)
        .await?;
    let facts_summary: Vec<Value> = facts
        .iter()
        .map(|f| {
            json!({
                "logicalId": f.logical_id,
                "tier": f.tier.as_str(),
                "origin": f.origin,
                "fact": f.fact,
            })
        })
        .collect();
    let material = Spec005DreamRepo::new(pool.clone())
        .load_dream_material(req.bot_id, req.message_cursor)
        .await?;

    let guard = Arc::new(Mutex::new(MemoryCurationGuardState::new(
        req.active_fact_count.max(0) as u32,
    )));
    let (write_budget, retire_budget) = {
        let g = guard.lock().unwrap_or_else(|e| e.into_inner());
        (g.max_write_budget, g.max_retire_budget)
    };
    let mutations = Arc::new(AtomicUsize::new(0));
    let hit_budget = Arc::new(AtomicBool::new(false));
    let operations = Arc::new(Mutex::new(Vec::new()));
    let tools = Arc::new(CurationMemoryToolHandler {
        pool: pool.clone(),
        bot_id: req.bot_id,
        run_id: req.run_id,
        owner_user_id: bot.owner_user_id.clone(),
        ownership_epoch: bot.ownership_epoch,
        apply_mode: req.apply_mode,
        guard,
        mutations: Arc::clone(&mutations),
        hit_budget: Arc::clone(&hit_budget),
        operations: Arc::clone(&operations),
    });

    let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
    let disabled_tools = TaskSettingsRepo::new(pool.clone())
        .get_task_configuration()
        .await
        .unwrap_or_default()
        .disabled_tool_set();
    let mut agent_loop = NativeAgentLoop::new(model, sandbox)
        .with_pg_pool(pool.clone())
        .with_custom_tool_handler(tools);
    let cfg = AgentTurnConfig {
        run_id: req.run_id,
        bot_id: req.bot_id.to_string(),
        system_prompt: Some(build_dream_system_prompt(
            &owner_today(pool, &bot.owner_user_id).await,
            write_budget,
            retire_budget,
        )),
        allowed_tools: Some(vec!["memory_retire".to_owned(), "memory_write".to_owned()]),
        disabled_tools,
        ..AgentTurnConfig::default()
    };
    let prompt = build_dream_prompt(&bot.name, &facts_summary, &material);
    let outcome = agent_loop
        .run_turn(&cfg, &prompt, None, None, CancellationToken::new())
        .await
        .map_err(DbError::Core)?;

    let summary = Some(truncate_chars(&outcome.final_text, DREAM_SUMMARY_MAX_CHARS))
        .filter(|s| !s.is_empty());
    let mut record = DreamRecord::new(&req.trigger, req.apply_mode, req.active_fact_count);
    record.sessions_reviewed = material.sessions.len() as i64;
    record.messages_reviewed = material.message_count;
    record.message_cursor = material.max_sequence;
    record.summary = summary.clone();
    record.operations = operations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    record.partial = hit_budget.load(Ordering::SeqCst);
    if record.apply_mode == DreamApplyMode::Review && record.has_proposals() {
        record.review = Some("pending".to_owned());
    }

    Ok(BotTurnOutcome {
        result_summary: Some(json!({
            "activeFactCount": req.active_fact_count,
            "mutationsApplied": mutations.load(Ordering::SeqCst),
            "summary": summary,
            "dream": record,
        })),
        partial: record.partial,
    })
}

/// Distinct logical IDs touched by applied operations (used by tests and diagnostics).
pub fn applied_logical_ids(ops: &[DreamOperation]) -> HashSet<String> {
    ops.iter()
        .filter(|op| op.status == "applied")
        .filter_map(|op| op.logical_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_db::Spec005BotRepo;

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
        let owner = format!(
            "dream-{}",
            &botseat_core::ids::new_uuid_v7().simple().to_string()[..8]
        );
        let bot_id = botseat_core::ids::new_uuid_v7();
        let bot = Bot {
            id: bot_id,
            owner_user_id: owner.clone(),
            name: name.to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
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

    async fn add_fact(pool: &PgPool, bot_id: Uuid, owner: &str, lid: &str, origin: &str) -> String {
        let (f, _, _) = Spec005MemoryRepo::new(pool.clone())
            .add_memory_fact(&AddMemoryInput {
                bot_id: Some(bot_id),
                owner_user_id: owner.to_owned(),
                scope: MemoryScope::Agent,
                tier: MemoryTier::Log,
                visibility_class: MemoryVisibility::PersonalPrivate,
                fact: format!("Fact {lid}"),
                logical_id: Some(lid.to_owned()),
                importance: 0.5,
                origin: origin.to_owned(),
                source: origin.to_owned(),
                run_id: None,
                actor_user_id: Some(owner.to_owned()),
                ownership_epoch: 1,
                reason: None,
            })
            .await
            .unwrap();
        f.logical_id
    }

    fn handler(
        pool: &PgPool,
        bot_id: Uuid,
        owner: &str,
        mode: DreamApplyMode,
        active: u32,
    ) -> CurationMemoryToolHandler {
        CurationMemoryToolHandler {
            pool: pool.clone(),
            bot_id,
            run_id: botseat_core::ids::new_uuid_v7(),
            owner_user_id: owner.to_owned(),
            ownership_epoch: 1,
            apply_mode: mode,
            guard: Arc::new(Mutex::new(MemoryCurationGuardState::new(active))),
            mutations: Arc::new(AtomicUsize::new(0)),
            hit_budget: Arc::new(AtomicBool::new(false)),
            operations: Arc::new(Mutex::new(Vec::new())),
        }
    }

    async fn call(h: &CurationMemoryToolHandler, tool: &str, args: Value) -> Value {
        serde_json::from_str(
            &h.handle_tool("c", tool, &args, &AgentTurnConfig::default())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn curation_tool_handler_enforces_owner_protection_and_retire_budget() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (bot_id, owner) = seed_bot(&pool, "CurationGuardBot").await;
        let owner_lid = add_fact(&pool, bot_id, &owner, "owner-rule-1", "owner").await;
        let mut bot_lids = Vec::new();
        for idx in 0..4 {
            bot_lids.push(add_fact(&pool, bot_id, &owner, &format!("bot-fact-{idx}"), "bot").await);
        }
        // Active count = 5 => retire budget clamp(5/5=1, 3, 30) = 3
        let h = handler(&pool, bot_id, &owner, DreamApplyMode::Auto, 5);

        let out = call(
            &h,
            "memory_retire",
            json!({ "logicalId": owner_lid, "reason": "t" }),
        )
        .await;
        assert_eq!(out["refused"], true);
        let out = call(
            &h,
            "memory_write",
            json!({ "action": "replace", "logicalId": owner_lid, "fact": "overwrite" }),
        )
        .await;
        assert_eq!(out["refused"], true);

        for lid in &bot_lids[..3] {
            let out = call(
                &h,
                "memory_retire",
                json!({ "logicalId": lid, "reason": "stale" }),
            )
            .await;
            assert_eq!(out["retired"], true);
        }
        assert!(!h.hit_budget.load(Ordering::SeqCst));
        let out = call(&h, "memory_retire", json!({ "logicalId": bot_lids[3] })).await;
        assert_eq!(out["partial"], true);
        assert!(h.hit_budget.load(Ordering::SeqCst));

        let remaining = Spec005MemoryRepo::new(pool.clone())
            .list_bot_memories(bot_id, false, 100, 0)
            .await
            .unwrap();
        assert!(remaining.iter().any(|m| m.logical_id == owner_lid));
        let ops = h.operations.lock().unwrap().clone();
        assert_eq!(applied_logical_ids(&ops).len(), 3);
        assert!(ops.iter().any(|op| op.status == "refused"));
    }

    #[tokio::test]
    async fn review_mode_records_proposals_without_touching_memory() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (bot_id, owner) = seed_bot(&pool, "ReviewDreamBot").await;
        let lid = add_fact(&pool, bot_id, &owner, "stale-1", "bot").await;
        let h = handler(&pool, bot_id, &owner, DreamApplyMode::Review, 1);

        let out = call(
            &h,
            "memory_write",
            json!({ "fact": "Owner lives in Hangzhou since 2026-12-01", "tier": "profile" }),
        )
        .await;
        assert_eq!(out["proposed"], true);
        let out = call(
            &h,
            "memory_retire",
            json!({ "logicalId": lid, "reason": "moved" }),
        )
        .await;
        assert_eq!(out["proposed"], true);
        let dup = call(&h, "memory_retire", json!({ "logicalId": lid })).await;
        assert_eq!(dup["refused"], true);

        let active = Spec005MemoryRepo::new(pool.clone())
            .list_bot_memories(bot_id, false, 100, 0)
            .await
            .unwrap();
        assert_eq!(active.len(), 1, "review mode must not mutate memory");
        assert_eq!(h.mutations.load(Ordering::SeqCst), 0);
        let ops = h.operations.lock().unwrap().clone();
        assert_eq!(ops.len(), 2);
        assert!(ops.iter().all(|op| op.status == "proposed"));
        assert_eq!(ops[1].fact, "Fact stale-1");
    }

    #[tokio::test]
    async fn write_budget_records_refused_operation_and_empty_fact_does_not_spend_budget() {
        let Some(pool) = test_pool().await else {
            return;
        };
        let (bot_id, owner) = seed_bot(&pool, "WriteBudgetBot").await;
        let h = handler(&pool, bot_id, &owner, DreamApplyMode::Review, 0);

        let err = h
            .handle_tool(
                "c",
                "memory_write",
                &json!({ "fact": "   " }),
                &AgentTurnConfig::default(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Validation { .. }));

        for idx in 0..10 {
            let out = call(
                &h,
                "memory_write",
                json!({ "fact": format!("Learned preference #{idx}"), "tier": "note" }),
            )
            .await;
            assert_eq!(out["proposed"], true);
        }
        assert!(!h.hit_budget.load(Ordering::SeqCst));

        let out = call(
            &h,
            "memory_write",
            json!({ "fact": "11th fact over budget", "tier": "note" }),
        )
        .await;
        assert_eq!(out["refused"], true);
        assert_eq!(out["partial"], true);
        assert!(h.hit_budget.load(Ordering::SeqCst));

        let ops = h.operations.lock().unwrap().clone();
        assert_eq!(ops.len(), 11);
        assert_eq!(ops[10].action, "add");
        assert_eq!(ops[10].status, "refused");
        assert_eq!(ops[10].fact, "11th fact over budget");
    }
}
