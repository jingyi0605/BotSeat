//! Production `DaemonBotRunExecutor` implementing `spec005::BotRunExecutor`.
//!
//! Wires Spec 005 foreground DM/group turns, subagents, routines, and daily memory curation
//! directly through `NativeAgentLoop` + `RoutedModelRuntime` (Spec 008) + `DbPluginToolBridge`
//! (Spec 010 with unified Spec 011 `EnterprisePluginPolicyHook`), while enforcing Spec 005
//! silent-reply / group-relay / curation-budget guardrails and Spec 009 `apply_voice_digest_isolation`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use botseat_core::enums::{MemoryScope, MemoryTier, MemoryVisibility};
use botseat_core::voice::{VOICE_DIGEST_SILENT_SOURCE, apply_voice_digest_isolation};
use botseat_core::{CoreError, EnterprisePluginPolicyHook};
use botseat_db::{AddMemoryInput, DbError, Spec005BotRepo, Spec005ChatRepo, Spec005MemoryRepo};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_loop::{
    AgentTurnConfig, AgentTurnMessage, CustomToolHandler, NativeAgentLoop, ToolDescriptor,
};
use crate::model_provider::{
    RoutedModelRuntime, TurnModelContext, VoiceSpeechStreamContext, post_group_speech_chunk,
};
use crate::plugins::DbPluginToolBridge;
use crate::runtime::WakeupCallback;
use crate::sandbox::{NoneDriver, SandboxExecutionDriver};
use crate::spec005::executor::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, CurationTurnRequest, RoutineTurnRequest,
    SubagentTurnRequest,
};
use crate::spec005::prompt_context::PromptContextAssembler;

/// Maximum memory writes/retires allowed in a single daily curation pass before returning `partial`.
const DAILY_CURATION_MUTATION_BUDGET: usize = 25;

fn extract_bot_model_override(bot: &botseat_core::models::Bot) -> Option<String> {
    bot.inference_config
        .as_ref()
        .and_then(|v| v.get("modelId").or_else(|| v.get("model")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Production `BotRunExecutor` mounted on `botseat-daemon`.
pub struct DaemonBotRunExecutor {
    pool: PgPool,
    model_runtime: Arc<RoutedModelRuntime>,
    plugin_policy_hook: Option<Arc<dyn EnterprisePluginPolicyHook>>,
    internal_server_url: Option<String>,
    control_token: Option<String>,
    wakeup: Option<WakeupCallback>,
}

impl DaemonBotRunExecutor {
    pub fn new(pool: PgPool, model_runtime: Arc<RoutedModelRuntime>) -> Self {
        Self {
            pool,
            model_runtime,
            plugin_policy_hook: None,
            internal_server_url: None,
            control_token: None,
            wakeup: None,
        }
    }

    pub fn with_plugin_policy_hook(mut self, hook: Arc<dyn EnterprisePluginPolicyHook>) -> Self {
        self.plugin_policy_hook = Some(hook);
        self
    }

    pub fn with_internal_voice_callback(
        mut self,
        server_base_url: String,
        control_token: Option<String>,
    ) -> Self {
        self.internal_server_url = Some(server_base_url);
        self.control_token = control_token;
        self
    }

    pub fn with_wakeup(mut self, wakeup: WakeupCallback) -> Self {
        self.wakeup = Some(wakeup);
        self
    }

    fn notify_wakeup(&self) {
        if let Some(cb) = &self.wakeup {
            cb();
        }
    }

    fn build_plugin_bridge(&self, owner_user_id: &str) -> Arc<DbPluginToolBridge> {
        let mut bridge = DbPluginToolBridge::new(
            self.pool.clone(),
            self.model_runtime.auth_secret().to_vec(),
            owner_user_id.to_owned(),
            self.model_runtime.space_type(),
            self.model_runtime.enterprise_id().map(str::to_owned),
        );
        if let Some(hook) = &self.plugin_policy_hook {
            bridge = bridge.with_policy_hook(Arc::clone(hook));
        }
        Arc::new(bridge)
    }

    async fn load_recent_channel_history(
        &self,
        channel_id: Uuid,
        limit: i64,
    ) -> Result<(Vec<AgentTurnMessage>, String), DbError> {
        let rows = sqlx::query(
            r#"
            SELECT sender_kind, content
            FROM (
                SELECT sequence, sender_kind, content
                FROM channel_messages
                WHERE channel_id = $1
                ORDER BY sequence DESC
                LIMIT $2
            ) recent
            ORDER BY sequence ASC
            "#,
        )
        .bind(channel_id)
        .bind(limit.clamp(1, 50))
        .fetch_all(&self.pool)
        .await?;

        let mut msgs = Vec::with_capacity(rows.len());
        for row in rows {
            let sender: String = row.try_get("sender_kind")?;
            let content: String = row.try_get("content")?;
            let role = match sender.as_str() {
                "agent" => "assistant",
                "system" => "system",
                _ => "user",
            };
            msgs.push(AgentTurnMessage::new(role, content));
        }

        let last_user_prompt = if msgs.last().is_some_and(|m| m.role == "user") {
            msgs.pop().map(|m| m.content).unwrap_or_default()
        } else {
            String::new()
        };
        Ok((msgs, last_user_prompt))
    }
}

struct ChannelSendToUserHandler {
    pool: PgPool,
    channel_id: Uuid,
    bot_id: Uuid,
    run_id: Uuid,
    is_silent_digest: bool,
    voice_stream: Option<VoiceSpeechStreamContext>,
    voice_meta: Option<Value>,
    wakeup: Option<WakeupCallback>,
    sent_flag: Arc<AtomicBool>,
    http: reqwest::Client,
}

#[async_trait]
impl CustomToolHandler for ChannelSendToUserHandler {
    async fn handle_tool(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        _cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError> {
        if tool_name != "SendToUser" {
            return Ok(None);
        }
        if self.is_silent_digest {
            return Err(CoreError::forbidden(
                "voice_digest_silent_send_forbidden",
                "SendToUser is strictly forbidden during voice_digest_silent turns",
            ));
        }
        let text = args
            .get("text")
            .or_else(|| args.get("message"))
            .or_else(|| args.get("content"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if text.is_empty() || text == "(pass)" {
            return Ok(Some("Skipped empty or silent reply".to_owned()));
        }

        // Avoid double-speaking when incremental text deltas already streamed speech for this turn,
        // and unify `call_id` with `vctx.call_id` so settlement computes exact unspoken remainder (`P1-2`).
        let persisted_call_id: &str = if let Some(ref vctx) = self.voice_stream {
            if !vctx.has_streamed_speech() {
                post_group_speech_chunk(&self.http, vctx, text).await;
            }
            &vctx.call_id
        } else {
            call_id
        };

        let meta = self.voice_meta.clone().unwrap_or_else(|| json!({}));
        let chat_repo = Spec005ChatRepo::new(self.pool.clone());
        let (msg, _) = chat_repo
            .append_agent_message(
                self.channel_id,
                Some(self.bot_id),
                Some(self.run_id),
                text,
                Some(persisted_call_id),
                meta,
            )
            .await
            .map_err(|e| e.to_core_error())?;

        self.sent_flag.store(true, Ordering::SeqCst);
        if let Some(cb) = &self.wakeup {
            cb();
        }
        Ok(Some(
            json!({ "delivered": true, "messageId": msg.id }).to_string(),
        ))
    }
}

struct CurationMemoryToolHandler {
    pool: PgPool,
    bot_id: Uuid,
    run_id: Uuid,
    owner_user_id: String,
    ownership_epoch: i32,
    mutations: Arc<AtomicUsize>,
    hit_budget: Arc<AtomicBool>,
}

#[async_trait]
impl CustomToolHandler for CurationMemoryToolHandler {
    fn extra_tools(&self) -> Vec<ToolDescriptor> {
        vec![
            ToolDescriptor {
                name: "memory_retire".to_owned(),
                namespace: "memory".to_owned(),
                description: "Retire an outdated memory fact by logicalId".to_owned(),
                requires_sandbox: false,
                untrusted_output: false,
            },
            ToolDescriptor {
                name: "memory_write".to_owned(),
                namespace: "memory".to_owned(),
                description: "Write or refine a curated memory fact".to_owned(),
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
            "memory_retire" => {
                if self.mutations.fetch_add(1, Ordering::SeqCst) >= DAILY_CURATION_MUTATION_BUDGET {
                    self.hit_budget.store(true, Ordering::SeqCst);
                    return Err(CoreError::conflict(
                        "curation_budget_exceeded",
                        "Daily curation write/retire guardrail reached",
                    ));
                }
                let logical_id = args
                    .get("logicalId")
                    .or_else(|| args.get("logical_id"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_tool_args",
                            "memory_retire requires logicalId",
                        )
                    })?;
                let repo = Spec005MemoryRepo::new(self.pool.clone());
                let (retired, _) = repo
                    .retire_memory_fact(
                        self.bot_id,
                        logical_id,
                        "curated",
                        "curation",
                        Some(self.run_id),
                        Some(&self.owner_user_id),
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                Ok(Some(
                    json!({ "retired": true, "logicalId": retired.logical_id }).to_string(),
                ))
            }
            "memory_write" => {
                if self.mutations.fetch_add(1, Ordering::SeqCst) >= DAILY_CURATION_MUTATION_BUDGET {
                    self.hit_budget.store(true, Ordering::SeqCst);
                    return Err(CoreError::conflict(
                        "curation_budget_exceeded",
                        "Daily curation write/retire guardrail reached",
                    ));
                }
                let fact = args
                    .get("fact")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation("invalid_tool_args", "memory_write requires fact")
                    })?;
                let tier = match args.get("tier").and_then(Value::as_str) {
                    Some("profile") | Some("permanent") => MemoryTier::Profile,
                    Some("log") => MemoryTier::Log,
                    _ => MemoryTier::Note,
                };
                let repo = Spec005MemoryRepo::new(self.pool.clone());
                let (saved, _, _) = repo
                    .add_memory_fact(&AddMemoryInput {
                        bot_id: Some(self.bot_id),
                        owner_user_id: self.owner_user_id.clone(),
                        scope: MemoryScope::Agent,
                        tier,
                        visibility_class: MemoryVisibility::PersonalPrivate,
                        fact: fact.to_owned(),
                        logical_id: args
                            .get("logicalId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        importance: 0.5,
                        origin: "curation".to_owned(),
                        source: "curation".to_owned(),
                        run_id: Some(self.run_id),
                        actor_user_id: Some(self.owner_user_id.clone()),
                        ownership_epoch: self.ownership_epoch,
                    })
                    .await
                    .map_err(|e| e.to_core_error())?;
                Ok(Some(
                    json!({ "written": true, "logicalId": saved.logical_id }).to_string(),
                ))
            }
            _ => Ok(None),
        }
    }
}

#[async_trait]
impl BotRunExecutor for DaemonBotRunExecutor {
    async fn execute_bot_turn(&self, req: BotTurnRequest) -> Result<BotTurnOutcome, DbError> {
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let bot = bot_repo.get_bot(req.bot_id).await?.ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "bot_not_found",
                format!("Bot '{}' not found", req.bot_id),
            ))
        })?;

        let request_source = req
            .payload
            .get("requestSource")
            .and_then(Value::as_str)
            .or_else(|| {
                if req.origin == VOICE_DIGEST_SILENT_SOURCE {
                    Some(VOICE_DIGEST_SILENT_SOURCE)
                } else {
                    None
                }
            });

        let payload_allowed: Option<Vec<String>> = req
            .payload
            .get("allowedTools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });

        let candidate_tools = payload_allowed.clone().unwrap_or_else(|| {
            vec![
                "SendToUser".to_owned(),
                "WebFetch".to_owned(),
                "WebSearch".to_owned(),
                "host_screen".to_owned(),
                "enable_screen_control".to_owned(),
                "memory_write".to_owned(),
                "memory_search".to_owned(),
            ]
        });
        let digest_policy = apply_voice_digest_isolation(request_source, &candidate_tools);
        let is_silent_digest = digest_policy.is_silent_digest;
        let effective_allowed_tools = if is_silent_digest {
            Some(digest_policy.allowed_tools.clone())
        } else {
            payload_allowed
        };

        // Voice streaming setup for group rooms (`voiceSpeech = true`)
        let voice_speech = !is_silent_digest
            && req
                .payload
                .get("voiceSpeech")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let voice_session_id = req
            .payload
            .get("voiceSessionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let voice_turn_id = req
            .payload
            .get("voiceTurnId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| req.run_id.to_string());
        let voice_callback_url = req
            .payload
            .get("voiceCallbackUrl")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.internal_server_url.clone());
        let voice_callback_token = req
            .payload
            .get("voiceCallbackToken")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.control_token.clone());

        let voice_stream = if voice_speech
            && let (Some(sid), Some(cb_url)) = (voice_session_id, voice_callback_url)
        {
            Some(VoiceSpeechStreamContext::new(
                sid,
                voice_turn_id.clone(),
                req.run_id,
                req.bot_id,
                format!("fallback:{}", req.run_id),
                cb_url,
                voice_callback_token,
            ))
        } else {
            None
        };

        let voice_meta = voice_session_id.map(|sid| {
            json!({
                "voice": {
                    "sessionId": sid,
                    "turnId": voice_turn_id,
                }
            })
        });

        // Assemble Spec 005 ambient prompt blocks + bot instructions + optional voice hint
        let ambient = PromptContextAssembler::new(self.pool.clone())
            .assemble(req.bot_id, Some(req.channel_id))
            .await?;
        let mut system_parts = Vec::new();
        if !bot.instructions.trim().is_empty() {
            system_parts.push(bot.instructions.clone());
        }
        let ambient_text = ambient.render_combined_sections();
        if !ambient_text.is_empty() {
            system_parts.push(ambient_text);
        }
        if let Some(hint) = req
            .payload
            .get("voicePromptHint")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            system_parts.push(hint.to_owned());
        }
        if is_silent_digest {
            system_parts.push(
                "This is a silent background voice memory digest. Do NOT address or message the user."
                    .to_owned(),
            );
        }
        let system_prompt = if system_parts.is_empty() {
            None
        } else {
            Some(system_parts.join("\n\n"))
        };

        let (history, latest_user_msg) =
            self.load_recent_channel_history(req.channel_id, 20).await?;
        let user_prompt = if !latest_user_msg.is_empty() {
            latest_user_msg
        } else if let Some(p) = req
            .payload
            .get("prompt")
            .or_else(|| req.payload.get("transcript"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            p.to_owned()
        } else {
            "Continue the conversation.".to_owned()
        };

        let model_override = if self.model_runtime.is_enterprise() {
            None
        } else {
            extract_bot_model_override(&bot)
        };
        let model_provider = self.model_runtime.provider_for_turn(TurnModelContext {
            owner_user_id: bot.owner_user_id.clone(),
            bot_id: Some(req.bot_id),
            run_id: Some(req.run_id),
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some(req.origin.clone()),
            has_routine_origin: false,
            model_override,
            voice_stream: voice_stream.clone(),
        });

        let sent_flag = Arc::new(AtomicBool::new(false));
        let send_handler = Arc::new(ChannelSendToUserHandler {
            pool: self.pool.clone(),
            channel_id: req.channel_id,
            bot_id: req.bot_id,
            run_id: req.run_id,
            is_silent_digest,
            voice_stream: voice_stream.clone(),
            voice_meta: voice_meta.clone(),
            wakeup: self.wakeup.clone(),
            sent_flag: Arc::clone(&sent_flag),
            http: reqwest::Client::new(),
        });

        let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
        let plugin_bridge = self.build_plugin_bridge(&bot.owner_user_id);
        let mut agent_loop = NativeAgentLoop::new(model_provider, sandbox)
            .with_pg_pool(self.pool.clone())
            .with_plugin_tool_bridge(plugin_bridge)
            .with_custom_tool_handler(send_handler);

        let cfg = AgentTurnConfig {
            run_id: req.run_id,
            bot_id: req.bot_id.to_string(),
            system_prompt,
            initial_messages: history,
            allowed_tools: effective_allowed_tools,
            ..AgentTurnConfig::default()
        };

        let outcome = agent_loop
            .run_turn(&cfg, &user_prompt, None, None, CancellationToken::new())
            .await
            .map_err(DbError::Core)?;

        let trimmed = outcome.final_text.trim();
        let is_silent_pass = trimmed.is_empty() || trimmed == "(pass)";

        // Persist final assistant text as channel message when NOT silent digest, NOT `(pass)`,
        // and NOT already sent via `SendToUser` (for group voice turns without `SendToUser`,
        // `BotWakeQueueHandler::process_channel_round` handles `stage_addressed_fallback` via
        // `result_summary.lastAgentMessage` so we avoid double-persisting).
        let defer_to_group_voice_fallback = req.origin == "group" && voice_speech;
        if !is_silent_digest
            && !is_silent_pass
            && !sent_flag.load(Ordering::SeqCst)
            && !defer_to_group_voice_fallback
        {
            let chat_repo = Spec005ChatRepo::new(self.pool.clone());
            let _ = chat_repo
                .append_agent_message(
                    req.channel_id,
                    Some(req.bot_id),
                    Some(req.run_id),
                    trimmed,
                    Some(&format!("run:{}", req.run_id)),
                    voice_meta.unwrap_or_else(|| json!({})),
                )
                .await?;
            self.notify_wakeup();
        }

        let summary = if is_silent_digest {
            json!({
                "silentDigest": true,
                "stepsExecuted": outcome.steps_executed,
                "summary": trimmed,
            })
        } else {
            json!({
                "lastAgentMessage": trimmed,
                "text": trimmed,
                "stepsExecuted": outcome.steps_executed,
                "sendToUserCalled": sent_flag.load(Ordering::SeqCst),
            })
        };

        Ok(BotTurnOutcome {
            result_summary: Some(summary),
            partial: false,
        })
    }

    async fn execute_subagent_turn(
        &self,
        req: SubagentTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let parent_bot = bot_repo.get_bot(req.parent_bot_id).await?.ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "bot_not_found",
                format!("Parent bot '{}' not found", req.parent_bot_id),
            ))
        })?;

        let model_override = if self.model_runtime.is_enterprise() {
            None
        } else {
            req.model
                .clone()
                .or_else(|| extract_bot_model_override(&parent_bot))
        };
        let model_provider = self.model_runtime.provider_for_turn(TurnModelContext {
            owner_user_id: parent_bot.owner_user_id.clone(),
            bot_id: Some(req.parent_bot_id),
            run_id: Some(req.run_id),
            subagent_id: Some(req.subagent_id),
            capability: "chat".to_owned(),
            run_origin: Some("subagent".to_owned()),
            has_routine_origin: false,
            model_override,
            voice_stream: None,
        });

        let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
        let plugin_bridge = self.build_plugin_bridge(&parent_bot.owner_user_id);
        let mut agent_loop = NativeAgentLoop::new(model_provider, sandbox)
            .with_pg_pool(self.pool.clone())
            .with_plugin_tool_bridge(plugin_bridge);

        let cfg = AgentTurnConfig {
            run_id: req.run_id,
            bot_id: req.parent_bot_id.to_string(),
            system_prompt: Some(format!(
                "You are an isolated '{}' subagent assisting bot '{}'. Complete the delegated task concisely.",
                req.subagent_type, parent_bot.name
            )),
            ..AgentTurnConfig::default()
        };

        let outcome = agent_loop
            .run_turn(&cfg, &req.prompt, None, None, CancellationToken::new())
            .await
            .map_err(DbError::Core)?;

        Ok(BotTurnOutcome {
            result_summary: Some(json!({
                "subagentType": req.subagent_type,
                "text": outcome.final_text,
                "stepsExecuted": outcome.steps_executed,
            })),
            partial: false,
        })
    }

    async fn execute_routine_turn(
        &self,
        req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let mut resolved_bot_id = req.bot_id;
        if resolved_bot_id.is_none() {
            resolved_bot_id = sqlx::query_scalar::<_, Option<Uuid>>(
                "SELECT COALESCE(bot_id, executor_bot_id) FROM routines WHERE id = $1",
            )
            .bind(req.routine_id)
            .fetch_optional(&self.pool)
            .await?
            .flatten();
        }
        if resolved_bot_id.is_none()
            && let Some(cid) = req.channel_id
        {
            resolved_bot_id = sqlx::query_scalar::<_, Uuid>(
                "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
            )
            .bind(cid)
            .fetch_optional(&self.pool)
            .await?;
        }

        let resolved_bot = if let Some(bid) = resolved_bot_id {
            bot_repo.get_bot(bid).await?
        } else {
            None
        };

        let (owner_user_id, bot_instructions, bot_model) = match resolved_bot {
            Some(b) => {
                let m = extract_bot_model_override(&b);
                (b.owner_user_id, b.instructions, m)
            }
            None => {
                // P2-5: Never fall back to `"local-owner"` in enterprise space; resolve real owner from DB.
                let fallback_owner = if self.model_runtime.is_enterprise() {
                    sqlx::query_scalar::<_, String>(
                        "SELECT owner_user_id FROM bots WHERE space_type = 'enterprise' AND archived_at IS NULL ORDER BY created_at ASC LIMIT 1",
                    )
                    .fetch_optional(&self.pool)
                    .await?
                    .ok_or_else(|| {
                        DbError::Core(CoreError::not_found(
                            "routine_owner_not_found",
                            "Could not resolve enterprise owner_user_id for routine execution",
                        ))
                    })?
                } else {
                    sqlx::query_scalar::<_, String>(
                        "SELECT owner_user_id FROM bots WHERE archived_at IS NULL ORDER BY created_at ASC LIMIT 1",
                    )
                    .fetch_optional(&self.pool)
                    .await?
                    .unwrap_or_else(|| "local-owner".to_owned())
                };
                (fallback_owner, String::new(), None)
            }
        };

        let model_override = if self.model_runtime.is_enterprise() {
            None
        } else {
            bot_model
        };
        let model_provider = self.model_runtime.provider_for_turn(TurnModelContext {
            owner_user_id: owner_user_id.clone(),
            bot_id: resolved_bot_id,
            run_id: Some(req.run_id),
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some("routine".to_owned()),
            has_routine_origin: true,
            model_override,
            voice_stream: None,
        });

        let prompt = if let Some(ref ev) = req.event_payload {
            format!("{}\n\nEvent payload:\n{}", req.prompt, ev)
        } else {
            req.prompt.clone()
        };

        let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
        let plugin_bridge = self.build_plugin_bridge(&owner_user_id);
        let sent_flag = Arc::new(AtomicBool::new(false));
        let mut agent_loop = NativeAgentLoop::new(model_provider, sandbox)
            .with_pg_pool(self.pool.clone())
            .with_plugin_tool_bridge(plugin_bridge);
        if let (Some(cid), Some(bid)) = (req.channel_id, resolved_bot_id) {
            let send_handler = Arc::new(ChannelSendToUserHandler {
                pool: self.pool.clone(),
                channel_id: cid,
                bot_id: bid,
                run_id: req.run_id,
                is_silent_digest: false,
                voice_stream: None,
                voice_meta: Some(json!({
                    "routineId": req.routine_id,
                    "executionId": req.execution_id,
                })),
                wakeup: self.wakeup.clone(),
                sent_flag: Arc::clone(&sent_flag),
                http: reqwest::Client::new(),
            });
            agent_loop = agent_loop.with_custom_tool_handler(send_handler);
        }

        let cfg = AgentTurnConfig {
            run_id: req.run_id,
            bot_id: resolved_bot_id
                .map(|u| u.to_string())
                .unwrap_or_else(|| "routine".to_owned()),
            system_prompt: if bot_instructions.trim().is_empty() {
                None
            } else {
                Some(bot_instructions)
            },
            ..AgentTurnConfig::default()
        };

        let outcome = agent_loop
            .run_turn(&cfg, &prompt, None, None, CancellationToken::new())
            .await
            .map_err(DbError::Core)?;

        let trimmed = outcome.final_text.trim();
        if let Some(cid) = req.channel_id
            && !sent_flag.load(Ordering::SeqCst)
            && !trimmed.is_empty()
            && trimmed != "(pass)"
        {
            let chat_repo = Spec005ChatRepo::new(self.pool.clone());
            let _ = chat_repo
                .append_agent_message(
                    cid,
                    resolved_bot_id,
                    Some(req.run_id),
                    trimmed,
                    Some(&format!("routine:{}", req.execution_id)),
                    json!({ "routineId": req.routine_id, "executionId": req.execution_id }),
                )
                .await?;
            self.notify_wakeup();
        }

        Ok(BotTurnOutcome {
            result_summary: Some(json!({
                "routineId": req.routine_id,
                "executionId": req.execution_id,
                "text": trimmed,
                "stepsExecuted": outcome.steps_executed,
            })),
            partial: false,
        })
    }

    async fn execute_curation_turn(
        &self,
        req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        let bot = Spec005BotRepo::new(self.pool.clone())
            .get_bot(req.bot_id)
            .await?
            .ok_or_else(|| {
                DbError::Core(CoreError::not_found(
                    "bot_not_found",
                    format!("Bot '{}' not found for curation", req.bot_id),
                ))
            })?;

        let mem_repo = Spec005MemoryRepo::new(self.pool.clone());
        let facts = mem_repo
            .list_bot_memories(req.bot_id, false, 200, 0)
            .await?;
        let facts_summary: Vec<Value> = facts
            .iter()
            .map(|f| {
                json!({
                    "logicalId": f.logical_id,
                    "tier": f.tier.as_str(),
                    "fact": f.fact,
                })
            })
            .collect();

        let model_override = if self.model_runtime.is_enterprise() {
            None
        } else {
            extract_bot_model_override(&bot)
        };
        let model_provider = self.model_runtime.provider_for_turn(TurnModelContext {
            owner_user_id: bot.owner_user_id.clone(),
            bot_id: Some(req.bot_id),
            run_id: Some(req.run_id),
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some("curation".to_owned()),
            has_routine_origin: false,
            model_override,
            voice_stream: None,
        });

        let mutations = Arc::new(AtomicUsize::new(0));
        let hit_budget = Arc::new(AtomicBool::new(false));
        let curation_tools = Arc::new(CurationMemoryToolHandler {
            pool: self.pool.clone(),
            bot_id: req.bot_id,
            run_id: req.run_id,
            owner_user_id: bot.owner_user_id.clone(),
            ownership_epoch: bot.ownership_epoch,
            mutations: Arc::clone(&mutations),
            hit_budget: Arc::clone(&hit_budget),
        });

        let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
        let mut agent_loop = NativeAgentLoop::new(model_provider, sandbox)
            .with_pg_pool(self.pool.clone())
            .with_custom_tool_handler(curation_tools);

        let cfg = AgentTurnConfig {
            run_id: req.run_id,
            bot_id: req.bot_id.to_string(),
            system_prompt: Some(
                "You are performing daily memory curation. Deduplicate or retire stale facts using memory_retire/memory_write. Never message the user."
                    .to_owned(),
            ),
            allowed_tools: Some(vec!["memory_retire".to_owned(), "memory_write".to_owned()]),
            ..AgentTurnConfig::default()
        };

        let prompt = format!(
            "Review {} active memory facts for bot '{}' and consolidate if needed:\n{}",
            req.active_fact_count,
            bot.name,
            serde_json::to_string(&facts_summary).unwrap_or_else(|_| "[]".to_owned())
        );

        let outcome = agent_loop
            .run_turn(&cfg, &prompt, None, None, CancellationToken::new())
            .await
            .map_err(DbError::Core)?;

        Ok(BotTurnOutcome {
            result_summary: Some(json!({
                "activeFactCount": req.active_fact_count,
                "mutationsApplied": mutations.load(Ordering::SeqCst),
                "summary": outcome.final_text,
            })),
            partial: hit_budget.load(Ordering::SeqCst),
        })
    }
}
