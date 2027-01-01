//! Production worker-side `ModelTurnProvider` bridging `NativeAgentLoop` to Spec 008
//! `RoutedLlmGateway` (`PureRustGateway` + personal-only `PiBridgeGateway` / `PiModelBridgeSupervisor`),
//! PostgreSQL 17 `inference_providers` + `AccountPool` failover, Enterprise Hub Fail-Closed
//! authorization (`POST /api/v1/models/authorize-invocation`), group voice incremental speech
//! streaming (`group-speech-chunk`), and idempotent `UsageReportedEvent` projection.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{AccountingStatus, JobQueueName, SpaceType};
use botseat_core::execution_env::SendToUserSpeechChunker;
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::{
    BOTSEAT_NO_AUTH_KEY, InferenceApiFormat, ModelErrorCategory, OPENCODE_SESSION_HEADER,
    ReasoningLevel, is_opencode_provider, provider_template_id,
};
use botseat_core::models::{EnqueueJob, InferenceProvider};
use botseat_db::{InferenceProviderRepo, JobQueueRepo, ModelSettingsRepo};
use botseat_messaging::{
    AccountHealthState, AccountPool, AccountSlot, ChatMessage, EnterpriseHubLease,
    InferenceRequest, InferenceStreamEvent, MessageToolCall, ModelStreamGateway, PiBridgeGateway,
    PiBridgeLeaseProvider, PromptCacheHints, ProviderAuthMaterial, PureRustGateway,
    ResolvedCredential, RoutedLlmGateway, ToolDefinition, UsageMetrics,
    compute_uncached_input_tokens, default_oauth_provider_config,
    merge_refreshed_oauth_credentials, parse_stored_oauth_credentials, refresh_oauth_token,
    resolve_credential_ref,
};
use chrono::Utc;
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tracing::{info, warn};
use uuid::Uuid;

use crate::agent_loop::{
    AgentTurnMessage, ModelToolCall, ModelTurnInput, ModelTurnOutput, ModelTurnProvider,
    ToolDescriptor,
};
use crate::spec005::PreviewPublisher;
use crate::usage_projection::{UsageProjectionService, UsageReportedEvent};

/// Configuration for building a shared `RoutedModelRuntime` inside `botseat-daemon` / `botseat-worker`.
#[derive(Clone)]
pub struct RoutedModelRuntimeConfig {
    pub is_enterprise: bool,
    pub space_id: String,
    pub enterprise_id: Option<String>,
    pub hub_url: Option<String>,
    pub hub_instance_token: Option<String>,
    pub auth_secret: Vec<u8>,
    pub pi_bridge_socket_path: Option<PathBuf>,
    pub pi_bridge_lease_provider: Option<Arc<dyn PiBridgeLeaseProvider>>,
}

/// Shared production LLM runtime owned by `botseat-daemon` and reused by `DaemonBotRunExecutor`,
/// `DaemonOutcomeTurnExecutor`, and `AgentTurnJobHandler`.
#[derive(Clone)]
pub struct RoutedModelRuntime {
    pool: PgPool,
    auth_secret: Vec<u8>,
    is_enterprise: bool,
    space_id: String,
    enterprise_id: Option<String>,
    instance_id: Option<String>,
    hub_url: Option<String>,
    hub_instance_token: Option<String>,
    routed_gateway: Arc<RoutedLlmGateway>,
    http: reqwest::Client,
    usage_projection: UsageProjectionService,
}

impl RoutedModelRuntime {
    pub fn new(pool: PgPool, cfg: RoutedModelRuntimeConfig) -> Self {
        let pure_rust = Arc::new(PureRustGateway::new());
        let pi_bridge = if cfg.is_enterprise {
            None
        } else {
            cfg.pi_bridge_socket_path.map(|sock| {
                let mut gw = PiBridgeGateway::new(sock, false);
                if let Some(provider) = cfg.pi_bridge_lease_provider {
                    gw = gw.with_lease_provider(provider);
                }
                Arc::new(gw)
            })
        };
        let routed_gateway = Arc::new(RoutedLlmGateway::for_space(
            cfg.is_enterprise,
            pure_rust,
            pi_bridge,
        ));
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let usage_projection = UsageProjectionService::new(pool.clone());
        Self {
            pool,
            auth_secret: cfg.auth_secret,
            is_enterprise: cfg.is_enterprise,
            space_id: cfg.space_id,
            enterprise_id: cfg.enterprise_id,
            instance_id: None,
            hub_url: cfg.hub_url,
            hub_instance_token: cfg.hub_instance_token,
            routed_gateway,
            http,
            usage_projection,
        }
    }

    pub fn with_instance_id(mut self, instance_id: Option<String>) -> Self {
        self.instance_id = instance_id.filter(|s| !s.trim().is_empty());
        self
    }

    pub fn is_enterprise(&self) -> bool {
        self.is_enterprise
    }

    pub fn space_type(&self) -> SpaceType {
        if self.is_enterprise {
            SpaceType::Enterprise
        } else {
            SpaceType::Personal
        }
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub fn enterprise_id(&self) -> Option<&str> {
        self.enterprise_id.as_deref()
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn auth_secret(&self) -> &[u8] {
        &self.auth_secret
    }

    pub fn usage_projection(&self) -> &UsageProjectionService {
        &self.usage_projection
    }

    /// Resolve the active chat model's context window (in tokens) when configured in personal
    /// mode. Returns `None` in enterprise mode or when unknown so callers fall back to defaults.
    pub async fn resolve_context_window_tokens(
        &self,
        provider_override: Option<&str>,
        model_override: Option<&str>,
    ) -> Option<u32> {
        if self.is_enterprise {
            return None;
        }
        let settings_repo = ModelSettingsRepo::new(self.pool.clone());
        let selection_opt = settings_repo.get_inference_selection().await.ok().flatten();
        let provider_id = provider_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| selection_opt.as_ref().map(|s| s.provider_id.clone()))?;
        let provider = InferenceProviderRepo::new(self.pool.clone())
            .get(&provider_id)
            .await
            .ok()
            .flatten()?;
        let model_id = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| selection_opt.as_ref().map(|s| s.model_id.clone()))
            .filter(|s| !s.trim().is_empty())?;
        let model_meta = resolve_provider_model_metadata(&provider.models_json, &model_id);
        selection_opt
            .as_ref()
            .filter(|s| s.provider_id == provider.id && s.model_id == model_id)
            .and_then(|s| s.context_window_limit)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .or(model_meta.context_window)
    }

    /// Create a per-turn `ModelTurnProvider` bound to exact attribution, usage accounting, and
    /// optional real-time group voice streaming context.
    pub fn provider_for_turn(
        self: &Arc<Self>,
        ctx: TurnModelContext,
    ) -> Arc<dyn ModelTurnProvider> {
        Arc::new(RoutedModelTurnProvider {
            runtime: Arc::clone(self),
            ctx,
            step_counter: AtomicUsize::new(0),
        })
    }

    async fn authorize_enterprise_invocation(
        &self,
        capability_slot: &str,
        member_id: &str,
        invocation_id: &str,
        bot_id: Option<Uuid>,
        project_id: Option<&str>,
    ) -> Result<EnterpriseHubLease, CoreError> {
        let Some(hub_url) = self.hub_url.as_deref().filter(|s| !s.trim().is_empty()) else {
            return Err(CoreError::unavailable(
                "policy_unconfirmed",
                "Enterprise Hub URL is not configured",
            ));
        };
        let enterprise_id = self
            .enterprise_id
            .clone()
            .unwrap_or_else(|| self.space_id.clone());

        let url = format!(
            "{}/api/v1/models/authorize-invocation",
            hub_url.trim_end_matches('/')
        );
        let mut payload = json!({
            "capabilitySlot": capability_slot,
            "enterpriseId": enterprise_id,
            "memberId": member_id,
            "invocationId": invocation_id,
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(ref inst) = self.instance_id {
                obj.insert("instanceId".to_owned(), json!(inst));
            }
            if let Some(bid) = bot_id {
                obj.insert("botId".to_owned(), json!(bid.to_string()));
            }
            if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert("projectId".to_owned(), json!(pid));
            }
        }
        let mut req = self
            .http
            .post(&url)
            .timeout(Duration::from_secs(10))
            .json(&payload);
        if let Some(tok) = self.hub_instance_token.as_deref() {
            req = req.bearer_auth(tok);
        }
        if let Some(ref inst) = self.instance_id {
            req = req.header("x-botseat-instance-id", inst);
        }
        if let Some(bid) = bot_id {
            req = req.header("x-botseat-bot-id", bid.to_string());
        }
        if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("x-botseat-project-id", pid);
        }

        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "hub_unreachable",
                format!("Enterprise Hub authorization unreachable: {e}"),
            )
        })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let code = match status.as_u16() {
                402 => "budget_exhausted",
                403 => "capability_disabled",
                412 => "policy_unconfirmed",
                _ => "hub_unreachable",
            };
            return Err(CoreError::unavailable(
                code,
                format!(
                    "Enterprise Hub authorization failed with HTTP {}",
                    status.as_u16()
                ),
            ));
        }

        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "policy_unconfirmed",
                "Invalid JSON response from Enterprise Hub authorization",
            )
        })?;
        let gateway_url = val
            .get("gatewayUrl")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}/api/v1/models/gateway", hub_url.trim_end_matches('/')));
        let execution_lease = val
            .get("executionLease")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                CoreError::unavailable(
                    "policy_unconfirmed",
                    "Enterprise Hub authorization missing executionLease",
                )
            })?
            .to_owned();
        let invocation_token = val
            .get("invocationToken")
            .and_then(Value::as_str)
            .map(str::to_owned);

        Ok(EnterpriseHubLease {
            gateway_url,
            execution_lease,
            invocation_token,
            invocation_id: invocation_id.to_owned(),
            capability_slot: capability_slot.to_owned(),
            enterprise_id,
            member_id: member_id.to_owned(),
        })
    }

    async fn emit_usage_reported(&self, ev: UsageReportedEvent) {
        // 1. Project idempotently immediately so post-turn queries observe exact usage with zero lag.
        if let Err(err) = self.usage_projection.project_usage_event(&ev).await {
            warn!(
                invocation_id = %ev.invocation_id,
                error = %err,
                "Immediate usage.reported projection failed; enqueuing durable retry"
            );
        }
        // 2. Also enqueue idempotent `usage.reported` job onto `transcript_project` for worker audit/retry.
        let mut job = EnqueueJob::new(
            JobQueueName::TranscriptProject,
            json!({
                "event": "usage.reported",
                "payload": ev,
            }),
        );
        job.dedupe_key = Some(format!("usage:{}", ev.invocation_id));
        if let Err(err) = JobQueueRepo::new(self.pool.clone())
            .enqueue_deduped(&job)
            .await
        {
            warn!(
                invocation_id = %ev.invocation_id,
                error = %err,
                "Failed enqueueing usage.reported onto transcript_project queue"
            );
        }
    }
}

/// Optional real-time group voice speech streaming target attached to a model turn (`Spec 009`).
#[derive(Debug, Clone)]
pub struct VoiceSpeechStreamContext {
    pub session_id: Uuid,
    pub turn_id: String,
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub call_id: String,
    pub callback_url: String,
    pub callback_token: Option<String>,
    /// Counts non-empty spoken characters already streamed via `group-speech-chunk` during this
    /// turn so `ChannelSendToUserHandler` shares the same `call_id` and avoids double-speaking.
    pub streamed_chars: Arc<AtomicUsize>,
}

impl VoiceSpeechStreamContext {
    pub fn new(
        session_id: Uuid,
        turn_id: String,
        run_id: Uuid,
        bot_id: Uuid,
        call_id: String,
        callback_url: String,
        callback_token: Option<String>,
    ) -> Self {
        Self {
            session_id,
            turn_id,
            run_id,
            bot_id,
            call_id,
            callback_url,
            callback_token,
            streamed_chars: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn has_streamed_speech(&self) -> bool {
        self.streamed_chars.load(Ordering::SeqCst) > 0
    }
}

/// Prefix-guard filter for incremental group voice streaming that withholds leading tokens while
/// they could still form the silent `(pass)` sentinel, guaranteeing `(pass)` is NEVER spoken.
#[derive(Debug, Default)]
struct SilentPassStreamFilter {
    pending: String,
    released: bool,
}

impl SilentPassStreamFilter {
    fn push(&mut self, delta: &str) -> Option<String> {
        if self.released {
            return if delta.is_empty() {
                None
            } else {
                Some(delta.to_owned())
            };
        }
        self.pending.push_str(delta);
        let trimmed = self.pending.trim_start();
        if trimmed.is_empty() {
            return None;
        }
        // Still a prefix of "(pass)" (or exact "(pass)" with trailing whitespace) — wait for more or EOF.
        if "(pass)".starts_with(trimmed) || trimmed.trim_end() == "(pass)" {
            return None;
        }
        self.released = true;
        Some(std::mem::take(&mut self.pending))
    }

    fn finish(&mut self) -> Option<String> {
        if self.released {
            return None;
        }
        let buf = std::mem::take(&mut self.pending);
        if is_silent_pass_text(&buf) {
            None
        } else {
            Some(buf)
        }
    }
}

fn is_silent_pass_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty() || trimmed == "(pass)"
}

/// Per-turn attribution & routing context for `RoutedModelTurnProvider`.
#[derive(Debug, Clone)]
pub struct TurnModelContext {
    pub owner_user_id: String,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub subagent_id: Option<Uuid>,
    pub capability: String,
    pub run_origin: Option<String>,
    pub has_routine_origin: bool,
    pub provider_override: Option<String>,
    pub model_override: Option<String>,
    pub reasoning_override: Option<ReasoningLevel>,
    pub voice_stream: Option<VoiceSpeechStreamContext>,
    pub preview_publisher: Option<PreviewPublisher>,
    pub cache_hints: Option<PromptCacheHints>,
    pub project_id: Option<String>,
}

struct RoutedModelTurnProvider {
    runtime: Arc<RoutedModelRuntime>,
    ctx: TurnModelContext,
    step_counter: AtomicUsize,
}

#[async_trait]
impl ModelTurnProvider for RoutedModelTurnProvider {
    async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
        let step = self.step_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let invocation_id = match self.ctx.run_id {
            Some(rid) => format!("turn-{rid}-s{step}-{}", new_uuid_v7().simple()),
            None => format!("inv-{}", new_uuid_v7()),
        };

        let messages = convert_turn_messages(&input.messages);
        let tools = convert_tool_descriptors(&input.available_tools);

        let (mut stream, resolved_provider_id, resolved_model_id, resolved_api_format) = if self
            .runtime
            .is_enterprise
        {
            let lease = self
                .runtime
                .authorize_enterprise_invocation(
                    &self.ctx.capability,
                    &self.ctx.owner_user_id,
                    &invocation_id,
                    self.ctx.bot_id,
                    self.ctx.project_id.as_deref(),
                )
                .await?;
            let mut extra_headers = BTreeMap::new();
            extra_headers.insert(
                "x-hub-execution-lease".to_owned(),
                lease.execution_lease.clone(),
            );
            extra_headers.insert(
                "x-botseat-capability-slot".to_owned(),
                lease.capability_slot.clone(),
            );
            extra_headers.insert(
                "x-botseat-invocation-id".to_owned(),
                lease.invocation_id.clone(),
            );
            extra_headers.insert(
                "x-botseat-enterprise-id".to_owned(),
                lease.enterprise_id.clone(),
            );
            extra_headers.insert("x-botseat-member-id".to_owned(), lease.member_id.clone());
            if let Some(ref inst) = self.runtime.instance_id {
                extra_headers.insert("x-botseat-instance-id".to_owned(), inst.clone());
            }
            if let Some(bid) = self.ctx.bot_id {
                extra_headers.insert("x-botseat-bot-id".to_owned(), bid.to_string());
            }
            if let Some(pid) = self
                .ctx
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                extra_headers.insert("x-botseat-project-id".to_owned(), pid.to_owned());
            }

            let has_images = messages.iter().any(|m| !m.images.is_empty());
            let req = InferenceRequest {
                invocation_id: invocation_id.clone(),
                provider_id: "hub-managed".to_owned(),
                api_format: InferenceApiFormat::OpenaiCompletions,
                base_url: format!("{}/v1", lease.gateway_url.trim_end_matches('/')),
                model_id: self
                    .ctx
                    .model_override
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "hub-managed".to_owned()),
                reasoning: None,
                max_tokens: input.max_output_tokens,
                messages: messages.clone(),
                tools: tools.clone(),
                auth: ProviderAuthMaterial {
                    oauth_access_token: lease.invocation_token.clone(),
                    ..ProviderAuthMaterial::default()
                },
                extra_headers: extra_headers.clone(),
                fallback_record: None,
                cache_hints: self.ctx.cache_hints.clone(),
            };
            let s = match self.runtime.routed_gateway.stream_turn(req.clone()).await {
                Ok(stream) => stream,
                Err(err)
                    if has_images
                        && is_image_unsupported_error(
                            &err.message,
                            err.classification.category,
                        ) =>
                {
                    warn!(
                        invocation_id = %invocation_id,
                        error = %err.message,
                        "Enterprise model rejected inline image input; retrying turn without tool images"
                    );
                    let mut text_only_req = req;
                    text_only_req.messages = strip_message_images(&messages);
                    self.runtime
                        .routed_gateway
                        .stream_turn(text_only_req)
                        .await
                        .map_err(|e| {
                            CoreError::unavailable(e.classification.contract_code, e.message)
                        })?
                }
                Err(e) => {
                    return Err(CoreError::unavailable(
                        e.classification.contract_code,
                        e.message,
                    ));
                }
            };
            (
                s,
                "hub-managed".to_owned(),
                String::new(),
                InferenceApiFormat::OpenaiCompletions,
            )
        } else {
            self.open_personal_stream(&invocation_id, messages, tools, input.max_output_tokens)
                .await?
        };

        let mut assistant_text = String::new();
        let mut preview_text = String::new();
        let mut saw_tool_call = false;
        let mut tool_calls_order: Vec<String> = Vec::new();
        let mut tool_calls_map: HashMap<String, (Option<String>, String)> = HashMap::new();
        let mut usage_metrics: Option<UsageMetrics> = None;
        let mut finish_reason: Option<String> = None;

        let mut speech_chunker = self.ctx.voice_stream.as_ref().map(|_| {
            (
                SilentPassStreamFilter::default(),
                SendToUserSpeechChunker::default(),
            )
        });

        while let Some(item) = stream.next().await {
            match item {
                Ok(InferenceStreamEvent::TextDelta { delta }) => {
                    assistant_text.push_str(&delta);
                    if !saw_tool_call {
                        preview_text.push_str(&delta);
                        if let Some(publisher) = &self.ctx.preview_publisher {
                            publisher.update(&preview_text);
                        }
                    }
                    if let (Some(vctx), Some((pass_filter, chunker))) =
                        (self.ctx.voice_stream.as_ref(), speech_chunker.as_mut())
                        && let Some(safe_delta) = pass_filter.push(&delta)
                    {
                        for chunk in chunker.push_delta(&safe_delta) {
                            post_group_speech_chunk(&self.runtime.http, vctx, &chunk).await;
                        }
                    }
                }
                Ok(InferenceStreamEvent::ThinkingDelta { .. }) => {}
                Ok(InferenceStreamEvent::ToolCallDelta {
                    id,
                    name,
                    arguments_delta,
                }) => {
                    if !saw_tool_call {
                        saw_tool_call = true;
                        preview_text.clear();
                        if let Some(publisher) = &self.ctx.preview_publisher {
                            publisher.retract_for_tool();
                        }
                    }
                    let key = if id.is_empty() {
                        tool_calls_order
                            .last()
                            .cloned()
                            .unwrap_or_else(|| format!("call_{}", tool_calls_order.len()))
                    } else {
                        id
                    };
                    if !tool_calls_map.contains_key(&key) {
                        tool_calls_order.push(key.clone());
                        tool_calls_map.insert(key.clone(), (None, String::new()));
                    }
                    if let Some(entry) = tool_calls_map.get_mut(&key) {
                        if let Some(n) = name.filter(|s| !s.trim().is_empty()) {
                            entry.0 = Some(n);
                        }
                        entry.1.push_str(&arguments_delta);
                    }
                }
                Ok(InferenceStreamEvent::Done {
                    usage,
                    finish_reason: done_reason,
                    ..
                }) => {
                    usage_metrics = usage;
                    if done_reason.is_some() {
                        finish_reason = done_reason;
                    }
                }
                Err(err) => {
                    if let Some(publisher) = &self.ctx.preview_publisher {
                        publisher.retract_async("error");
                    }
                    // Honest partial/unknown usage accounting even when an upstream stream fails mid-turn (`P2-2`).
                    self.emit_turn_usage(
                        invocation_id,
                        resolved_provider_id,
                        resolved_model_id,
                        resolved_api_format,
                        usage_metrics.as_ref(),
                    )
                    .await;
                    return Err(CoreError::unavailable(
                        err.classification.contract_code,
                        err.message,
                    ));
                }
            }
        }

        // Flush any remaining non-(pass) spoken text for group voice streaming
        if let (Some(vctx), Some((pass_filter, chunker))) =
            (self.ctx.voice_stream.as_ref(), speech_chunker.as_mut())
        {
            if let Some(tail) = pass_filter.finish() {
                for chunk in chunker.push_delta(&tail) {
                    post_group_speech_chunk(&self.runtime.http, vctx, &chunk).await;
                }
            }
            if let Some(rem) = chunker.flush() {
                post_group_speech_chunk(&self.runtime.http, vctx, &rem).await;
            }
        }

        let mut parsed_calls = Vec::with_capacity(tool_calls_order.len());
        for id in tool_calls_order {
            if let Some((name_opt, raw_args)) = tool_calls_map.remove(&id)
                && let Some(tool_name) = name_opt
            {
                let args_val = if raw_args.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str::<Value>(&raw_args)
                        .unwrap_or_else(|_| json!({ "raw": raw_args }))
                };
                parsed_calls.push(ModelToolCall {
                    call_id: id,
                    tool_name,
                    arguments: args_val,
                });
            }
        }

        let (in_tok, out_tok) = self
            .emit_turn_usage(
                invocation_id,
                resolved_provider_id,
                resolved_model_id,
                resolved_api_format,
                usage_metrics.as_ref(),
            )
            .await;

        let estimated = in_tok.unwrap_or(0).saturating_add(out_tok.unwrap_or(0));
        let estimated_u32 = u32::try_from(estimated.max(0)).unwrap_or(u32::MAX);

        Ok(ModelTurnOutput {
            assistant_text: if assistant_text.is_empty() {
                None
            } else {
                Some(assistant_text)
            },
            tool_calls: parsed_calls,
            waiting_for_user_input: false,
            estimated_tokens_used: estimated_u32,
            finish_reason,
        })
    }
}

impl RoutedModelTurnProvider {
    async fn emit_turn_usage(
        &self,
        invocation_id: String,
        provider_id: String,
        model_id: String,
        api_format: InferenceApiFormat,
        usage_metrics: Option<&UsageMetrics>,
    ) -> (Option<i64>, Option<i64>) {
        let usage_unknown = !usage_metrics.is_some_and(UsageMetrics::is_known);
        let accounting_status = if usage_unknown {
            AccountingStatus::Unknown
        } else {
            AccountingStatus::Known
        };
        let (in_tok, out_tok, cache_read, cache_write, reasoning_tok, uncached_input) =
            match usage_metrics {
                Some(u) if u.is_known() => (
                    u.input_tokens,
                    u.output_tokens,
                    u.cache_read_tokens,
                    u.cache_write_tokens,
                    u.reasoning_tokens,
                    compute_uncached_input_tokens(api_format, u),
                ),
                _ => (None, None, None, None, None, None),
            };
        info!(
            invocation_id = %invocation_id,
            provider_id = %provider_id,
            model_id = %model_id,
            api_format = %api_format.as_str(),
            compaction_epoch = self
                .ctx
                .cache_hints
                .as_ref()
                .and_then(|h| h.compaction_epoch)
                .unwrap_or(0),
            frozen_prefix_sha = self
                .ctx
                .cache_hints
                .as_ref()
                .and_then(|h| h.frozen_prefix_sha.as_deref())
                .unwrap_or(""),
            input_tokens = in_tok,
            output_tokens = out_tok,
            cache_read_tokens = cache_read,
            cache_write_tokens = cache_write,
            uncached_input_tokens = uncached_input,
            usage_unknown = usage_unknown,
            "llm_turn_prompt_cache_usage"
        );

        self.runtime
            .emit_usage_reported(UsageReportedEvent {
                invocation_id,
                space_mode: self.runtime.space_type(),
                space_id: self.runtime.space_id.clone(),
                owner_user_id: self.ctx.owner_user_id.clone(),
                bot_id: self.ctx.bot_id,
                run_id: self.ctx.run_id,
                subagent_id: self.ctx.subagent_id,
                capability: self.ctx.capability.clone(),
                run_origin: self.ctx.run_origin.clone(),
                has_routine_origin: self.ctx.has_routine_origin,
                used_cloud_computer_tool: false,
                runtime_engine: "native".to_owned(),
                adapter_id: Some("native-agent-loop".to_owned()),
                provider_id,
                model_id,
                accounting_status,
                input_tokens: in_tok,
                output_tokens: out_tok,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                reasoning_tokens: reasoning_tok,
                cost_micros: None,
                created_at: Some(Utc::now()),
            })
            .await;

        (in_tok, out_tok)
    }
    async fn open_personal_stream(
        &self,
        invocation_id: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        max_output_tokens: Option<u32>,
    ) -> Result<
        (
            botseat_messaging::InferenceEventStream,
            String,
            String,
            InferenceApiFormat,
        ),
        CoreError,
    > {
        let settings_repo = ModelSettingsRepo::new(self.runtime.pool.clone());
        let provider_repo = InferenceProviderRepo::new(self.runtime.pool.clone());

        let selection_opt = settings_repo
            .get_inference_selection()
            .await
            .map_err(|e| e.to_core_error())?;

        let provider_id = self
            .ctx
            .provider_override
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| selection_opt.as_ref().map(|s| s.provider_id.clone()))
            .ok_or_else(|| {
                CoreError::unavailable(
                    "inference_not_configured",
                    "No active personal inference provider/model configured",
                )
            })?;

        let mut provider = provider_repo
            .get(&provider_id)
            .await
            .map_err(|e| e.to_core_error())?
            .ok_or_else(|| {
                CoreError::unavailable(
                    "provider_not_connected",
                    format!("Inference provider '{provider_id}' not found"),
                )
            })?;

        let api_format = InferenceApiFormat::parse(&provider.api_format)?;
        let model_id = self
            .ctx
            .model_override
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| selection_opt.as_ref().map(|s| s.model_id.clone()))
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                CoreError::unavailable(
                    "inference_not_configured",
                    "No active personal inference model configured",
                )
            })?;
        let reasoning = self.ctx.reasoning_override.or_else(|| {
            selection_opt
                .as_ref()
                .and_then(|s| ReasoningLevel::parse(&s.reasoning).ok())
        });
        let model_meta = resolve_provider_model_metadata(&provider.models_json, &model_id);
        let model_disables_images = model_meta.supports_image_input == Some(false);
        let effective_messages = if model_disables_images {
            strip_message_images(&messages)
        } else {
            messages
        };
        let has_images = effective_messages.iter().any(|m| !m.images.is_empty());
        let effective_context_window = selection_opt
            .as_ref()
            .filter(|s| s.provider_id == provider.id && s.model_id == model_id)
            .and_then(|s| s.context_window_limit)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .or(model_meta.context_window);
        let estimated_prompt_tokens = estimate_request_prompt_tokens(&effective_messages, &tools);
        let effective_max_tokens = resolve_effective_max_output_tokens(
            max_output_tokens,
            model_meta.max_tokens,
            effective_context_window,
            estimated_prompt_tokens,
        );

        let mut refreshed_oauth = false;
        let proactive_auth = maybe_refresh_worker_provider_oauth(
            &self.runtime.http,
            self.runtime.routed_gateway.pi_bridge(),
            &provider_repo,
            &self.runtime.auth_secret,
            &mut provider,
            false,
        )
        .await;
        let (mut account_pool, mut base_auth) =
            load_provider_account_pool(&self.runtime.auth_secret, &provider)?;
        if let Some(fresh_auth) = proactive_auth {
            refreshed_oauth = true;
            base_auth = fresh_auth;
            recover_worker_default_slots_after_oauth_refresh(
                &provider_repo,
                &provider.id,
                &self.runtime.auth_secret,
                &mut account_pool,
            )
            .await;
        }
        let mut tried = HashSet::new();
        let mut last_err: Option<CoreError> = None;

        while let Some(slot) = account_pool.select_slot(
            &provider.id,
            Some(&self.ctx.capability),
            false,
            &tried,
            Utc::now(),
        ) {
            tried.insert(slot.profile_id.clone());
            let is_default_slot =
                slot.credential_ref.trim().is_empty() || slot.credential_ref.trim() == "default";
            let auth = match resolve_slot_auth_material(&base_auth, &slot) {
                Ok(a) => a,
                Err(e) => {
                    last_err = Some(CoreError::unavailable("auth_resolution_failed", e));
                    continue;
                }
            };

            let mut extra_headers = BTreeMap::new();
            if is_opencode_provider(&provider.id, &provider.base_url) {
                let session_id = if let Some(sub_id) = self.ctx.subagent_id {
                    format!("botseat-sub-{sub_id}")
                } else if let Some(bot_id) = self.ctx.bot_id {
                    format!("botseat-bot-{bot_id}")
                } else if let Some(run_id) = self.ctx.run_id {
                    format!("botseat-run-{run_id}")
                } else {
                    format!("botseat-user-{}", self.ctx.owner_user_id)
                };
                extra_headers.insert(OPENCODE_SESSION_HEADER.to_owned(), session_id);
            }

            let req = InferenceRequest {
                invocation_id: invocation_id.to_owned(),
                provider_id: provider.id.clone(),
                api_format,
                base_url: provider.base_url.clone(),
                model_id: model_id.clone(),
                reasoning,
                max_tokens: effective_max_tokens,
                messages: effective_messages.clone(),
                tools: tools.clone(),
                auth,
                extra_headers,
                fallback_record: None,
                cache_hints: self.ctx.cache_hints.clone(),
            };

            match self.runtime.routed_gateway.stream_turn(req.clone()).await {
                Ok(stream) => return Ok((stream, provider.id, model_id, api_format)),
                Err(err) => {
                    if has_images
                        && is_image_unsupported_error(&err.message, err.classification.category)
                    {
                        warn!(
                            provider_id = %provider.id,
                            model_id = %model_id,
                            error = %err.message,
                            "Model rejected inline image input; retrying turn without tool images"
                        );
                        let mut text_only_req = req;
                        text_only_req.messages = strip_message_images(&effective_messages);
                        if let Ok(stream) =
                            self.runtime.routed_gateway.stream_turn(text_only_req).await
                        {
                            return Ok((stream, provider.id, model_id, api_format));
                        }
                    }
                    if err.classification.category == ModelErrorCategory::AuthInvalid
                        && is_default_slot
                        && !refreshed_oauth
                    {
                        refreshed_oauth = true;
                        if let Some(fresh_auth) = maybe_refresh_worker_provider_oauth(
                            &self.runtime.http,
                            self.runtime.routed_gateway.pi_bridge(),
                            &provider_repo,
                            &self.runtime.auth_secret,
                            &mut provider,
                            true,
                        )
                        .await
                        {
                            base_auth = fresh_auth;
                            tried.remove(&slot.profile_id);
                            continue;
                        }
                    }
                    if matches!(
                        err.classification.category,
                        ModelErrorCategory::RateLimited
                            | ModelErrorCategory::AccountQuotaExhausted
                            | ModelErrorCategory::AuthInvalid
                    ) {
                        account_pool.record_failure(
                            &provider.id,
                            &slot.profile_id,
                            err.classification.category,
                            err.classification.retry_after_secs,
                            &err.message,
                            Utc::now(),
                        );
                        if let Ok(slots_val) = serde_json::to_value(account_pool.slots()) {
                            let _ = provider_repo
                                .save_account_slots_json(
                                    &provider.id,
                                    &self.runtime.auth_secret,
                                    slots_val,
                                )
                                .await;
                        }
                        last_err = Some(CoreError::unavailable(
                            err.classification.contract_code,
                            err.message,
                        ));
                        continue;
                    }
                    return Err(CoreError::unavailable(
                        err.classification.contract_code,
                        err.message,
                    ));
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            CoreError::unavailable(
                "no_healthy_account_slot",
                format!(
                    "No healthy account slot available for provider '{}'",
                    provider.id
                ),
            )
        }))
    }
}

pub(crate) async fn post_group_speech_chunk(
    http: &reqwest::Client,
    vctx: &VoiceSpeechStreamContext,
    chunk: &str,
) {
    let clean = chunk.trim();
    if is_silent_pass_text(clean) {
        return;
    }
    vctx.streamed_chars.fetch_add(clean.len(), Ordering::SeqCst);
    let url = format!(
        "{}/api/internal/voice/group-speech-chunk",
        vctx.callback_url.trim_end_matches('/')
    );
    let mut req = http
        .post(&url)
        .timeout(Duration::from_secs(5))
        .json(&json!({
            "sessionId": vctx.session_id,
            "turnId": vctx.turn_id,
            "runId": vctx.run_id.to_string(),
            "callId": vctx.call_id,
            "speakerBotId": vctx.bot_id,
            "chunk": clean,
        }));
    if let Some(tok) = vctx.callback_token.as_deref() {
        req = req.bearer_auth(tok);
    }
    if let Err(err) = req.send().await {
        warn!(
            session_id = %vctx.session_id,
            error = %err,
            "Failed posting group-speech-chunk callback"
        );
    }
}

fn strip_message_images(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    messages
        .iter()
        .map(|m| {
            let mut copy = m.clone();
            copy.images.clear();
            copy
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProviderModelMetadata {
    context_window: Option<u32>,
    max_tokens: Option<u32>,
    supports_image_input: Option<bool>,
}

fn first_positive_u32(candidates: &[Option<&Value>]) -> Option<u32> {
    candidates
        .iter()
        .flatten()
        .find_map(|v| {
            v.as_u64()
                .and_then(|u| u32::try_from(u).ok())
                .or_else(|| v.as_i64().and_then(|i| u32::try_from(i).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u32>().ok()))
        })
        .filter(|&n| n > 0)
}

fn resolve_provider_model_metadata(models_json: &Value, model_id: &str) -> ProviderModelMetadata {
    let Some(list) = models_json.as_array() else {
        return ProviderModelMetadata::default();
    };
    for entry in list {
        let id = entry
            .get("id")
            .or_else(|| entry.get("modelId"))
            .and_then(Value::as_str);
        if id == Some(model_id) {
            let context_window = first_positive_u32(&[
                entry.get("contextWindow"),
                entry.get("context_window"),
                entry.get("context_length"),
                entry.get("input_token_limit"),
            ]);
            let max_tokens = first_positive_u32(&[
                entry.get("maxTokens"),
                entry.get("max_tokens"),
                entry.get("maxOutputTokens"),
                entry.get("max_output_tokens"),
                entry.get("maxCompletionTokens"),
                entry.get("max_completion_tokens"),
                entry.get("output_token_limit"),
            ]);
            let supports_image_input = entry
                .get("supportsImageInput")
                .or_else(|| entry.get("supports_image_input"))
                .and_then(Value::as_bool);
            return ProviderModelMetadata {
                context_window,
                max_tokens,
                supports_image_input,
            };
        }
    }
    ProviderModelMetadata::default()
}

fn estimate_request_prompt_tokens(messages: &[ChatMessage], tools: &[ToolDefinition]) -> u32 {
    let mut total_bytes: usize = 0;
    for msg in messages {
        total_bytes = total_bytes.saturating_add(msg.content.len());
        for tc in &msg.tool_calls {
            total_bytes = total_bytes
                .saturating_add(tc.name.len())
                .saturating_add(tc.arguments.len());
        }
        // Reserve a conservative estimate per inline image.
        total_bytes = total_bytes.saturating_add(msg.images.len().saturating_mul(4_096));
    }
    for tool in tools {
        total_bytes = total_bytes
            .saturating_add(tool.name.len())
            .saturating_add(tool.description.len())
            .saturating_add(tool.parameters.to_string().len());
    }
    u32::try_from(total_bytes / 3).unwrap_or(u32::MAX)
}

fn resolve_effective_max_output_tokens(
    requested: Option<u32>,
    upstream_max_tokens: Option<u32>,
    effective_context_window: Option<u32>,
    estimated_prompt_tokens: u32,
) -> Option<u32> {
    let base = match (requested, upstream_max_tokens) {
        (Some(req), Some(upstream)) => Some(req.min(upstream)),
        (Some(req), None) => Some(req),
        (None, Some(upstream)) => Some(upstream),
        (None, None) => None,
    }?;

    if let Some(ctx_win) = effective_context_window {
        let remaining = ctx_win.saturating_sub(estimated_prompt_tokens);
        if remaining == 0 {
            return None;
        }
        if base > remaining {
            return Some(remaining);
        }
    }
    Some(base)
}

fn is_image_unsupported_error(message: &str, category: ModelErrorCategory) -> bool {
    if matches!(
        category,
        ModelErrorCategory::RateLimited
            | ModelErrorCategory::AccountQuotaExhausted
            | ModelErrorCategory::AuthInvalid
    ) {
        return false;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("image")
        || lower.contains("vision")
        || lower.contains("multimodal")
        || lower.contains("input_image")
        || lower.contains("image_url")
}

fn convert_turn_messages(messages: &[AgentTurnMessage]) -> Vec<ChatMessage> {
    messages
        .iter()
        .map(|m| ChatMessage {
            role: m.role.clone(),
            content: m.content.clone(),
            thinking: None,
            thinking_signature: None,
            source_provider: None,
            tool_call_id: m.tool_call_id.clone(),
            tool_name: m.tool_name.clone(),
            tool_calls: m
                .tool_calls
                .iter()
                .map(|tc| MessageToolCall {
                    id: tc.call_id.clone(),
                    name: tc.tool_name.clone(),
                    arguments: tc.arguments.to_string(),
                })
                .collect(),
            images: m.images.clone(),
        })
        .collect()
}

fn convert_tool_descriptors(tools: &[ToolDescriptor]) -> Vec<ToolDefinition> {
    tools
        .iter()
        .map(|t| {
            let parameters = if t.parameters.is_object() {
                t.parameters.clone()
            } else {
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": true
                })
            };
            ToolDefinition {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters,
            }
        })
        .collect()
}

fn extract_provider_auth(
    auth_secret: &[u8],
    provider: &InferenceProvider,
) -> Result<ProviderAuthMaterial, CoreError> {
    let creds = InferenceProviderRepo::decrypt_credentials_json(auth_secret, provider)
        .map_err(|e| e.to_core_error())?;
    let mut mat = ProviderAuthMaterial::default();
    if let Some(val) = creds {
        mat.api_key = val.get("apiKey").and_then(Value::as_str).map(str::to_owned);
        mat.oauth_access_token = val
            .get("access")
            .or_else(|| val.get("accessToken"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        mat.chatgpt_account_id = val
            .get("chatgptAccountId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(dpop_val) = val.get("dpopKey") {
            mat.dpop_key = serde_json::from_value(dpop_val.clone()).ok();
        }
        mat.dpop_nonce = val
            .get("dpopNonce")
            .and_then(Value::as_str)
            .map(str::to_owned);
    } else if provider.auth_kind == "none" {
        mat.api_key = Some(BOTSEAT_NO_AUTH_KEY.to_owned());
    }
    Ok(mat)
}

fn load_provider_account_pool(
    auth_secret: &[u8],
    provider: &InferenceProvider,
) -> Result<(AccountPool, ProviderAuthMaterial), CoreError> {
    let base_auth = extract_provider_auth(auth_secret, provider)?;
    if let Some(slots_val) =
        InferenceProviderRepo::decrypt_account_slots_json(auth_secret, provider)
            .map_err(|e| e.to_core_error())?
        && let Ok(mut slots) = serde_json::from_value::<Vec<AccountSlot>>(slots_val)
        && !slots.is_empty()
    {
        for s in &mut slots {
            if s.provider_id.is_empty() {
                s.provider_id = provider.id.clone();
            }
        }
        return Ok((AccountPool::new(slots), base_auth));
    }

    let default_ref = if base_auth.oauth_access_token.is_some() || base_auth.api_key.is_some() {
        "default".to_owned()
    } else {
        format!("api_key:{BOTSEAT_NO_AUTH_KEY}")
    };
    Ok((
        AccountPool::from_legacy_single(provider.id.clone(), default_ref),
        base_auth,
    ))
}

fn resolve_slot_auth_material(
    base_auth: &ProviderAuthMaterial,
    slot: &AccountSlot,
) -> Result<ProviderAuthMaterial, String> {
    if slot.credential_ref.trim().is_empty() || slot.credential_ref.trim() == "default" {
        return Ok(base_auth.clone());
    }
    let default_secret = base_auth
        .oauth_access_token
        .as_deref()
        .or(base_auth.api_key.as_deref());
    let auth_store = HashMap::new();
    let resolved = resolve_credential_ref(&slot.credential_ref, default_secret, &auth_store)?;
    let mut out = base_auth.clone();
    match resolved {
        ResolvedCredential::ApiKey(k) => {
            out.api_key = Some(k);
            out.oauth_access_token = None;
        }
        ResolvedCredential::OAuthToken(tok) => {
            out.oauth_access_token = Some(tok);
        }
    }
    Ok(out)
}

async fn maybe_refresh_worker_provider_oauth(
    http: &reqwest::Client,
    pi_bridge: Option<&PiBridgeGateway>,
    provider_repo: &InferenceProviderRepo,
    auth_secret: &[u8],
    provider: &mut InferenceProvider,
    force_refresh: bool,
) -> Option<ProviderAuthMaterial> {
    let creds = InferenceProviderRepo::decrypt_credentials_json(auth_secret, provider)
        .ok()
        .flatten()?;
    let stored = parse_stored_oauth_credentials(&creds)?;
    if !force_refresh && !stored.needs_proactive_refresh(Utc::now()) {
        return None;
    }
    if provider_template_id(&provider.id) == "google-ai-ultra"
        && let Some(bridge) = pi_bridge
    {
        match bridge
            .oauth_refresh(&json!({
                "providerId": "google-ai-ultra",
                "credentials": creds,
            }))
            .await
        {
            Ok(resp) => {
                let refreshed = resp.get("credentials").unwrap_or(&resp);
                let mut merged_map = creds.as_object().cloned().unwrap_or_default();
                if let Some(obj) = refreshed.as_object() {
                    for (k, v) in obj {
                        merged_map.insert(k.clone(), v.clone());
                    }
                    merged_map.remove("expiresAt");
                }
                let merged = Value::Object(merged_map);
                if let Ok(updated) = provider_repo
                    .save_credentials_json(&provider.id, auth_secret, &merged)
                    .await
                {
                    *provider = updated;
                }
                return extract_provider_auth(auth_secret, provider).ok();
            }
            Err(err) => {
                warn!(
                    provider_id = %provider.id,
                    force_refresh,
                    error = %err.message,
                    "Pi bridge worker OAuth token refresh failed"
                );
                return None;
            }
        }
    }
    let cfg = match default_oauth_provider_config(&provider.id) {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(
                provider_id = %provider.id,
                error = %err,
                "Skipping automatic OAuth refresh for unsupported provider"
            );
            return None;
        }
    };
    match refresh_oauth_token(http, &cfg, &stored.bundle).await {
        Ok(refreshed) => {
            let merged = merge_refreshed_oauth_credentials(&creds, &refreshed);
            match provider_repo
                .save_credentials_json(&provider.id, auth_secret, &merged)
                .await
            {
                Ok(updated) => {
                    *provider = updated;
                }
                Err(err) => {
                    warn!(
                        provider_id = %provider.id,
                        error = %err,
                        "Refreshed worker OAuth token but failed persisting updated credentials"
                    );
                }
            }
            let mut mat = extract_provider_auth(auth_secret, provider).unwrap_or_default();
            mat.oauth_access_token = Some(refreshed.access);
            if refreshed.chatgpt_account_id.is_some() {
                mat.chatgpt_account_id = refreshed.chatgpt_account_id;
            }
            if refreshed.dpop_key.is_some() {
                mat.dpop_key = refreshed.dpop_key;
            }
            if refreshed.dpop_nonce.is_some() {
                mat.dpop_nonce = refreshed.dpop_nonce;
            }
            Some(mat)
        }
        Err(err) => {
            warn!(
                provider_id = %provider.id,
                force_refresh,
                error = %err,
                "Automatic worker OAuth token refresh failed"
            );
            None
        }
    }
}

async fn recover_worker_default_slots_after_oauth_refresh(
    repo: &InferenceProviderRepo,
    provider_id: &str,
    auth_secret: &[u8],
    pool: &mut AccountPool,
) {
    let mut updated_slots = pool.slots().to_vec();
    let mut changed = false;
    for slot in &mut updated_slots {
        let is_default =
            slot.credential_ref.trim().is_empty() || slot.credential_ref.trim() == "default";
        if is_default && slot.health_state != AccountHealthState::Healthy {
            slot.health_state = AccountHealthState::Healthy;
            slot.cooldown_until = None;
            slot.last_error = None;
            changed = true;
        }
    }
    if changed {
        *pool = AccountPool::new(updated_slots.clone());
        if let Ok(slots_val) = serde_json::to_value(&updated_slots) {
            let _ = repo
                .save_account_slots_json(provider_id, auth_secret, slots_val)
                .await;
        }
    }
}

#[cfg(test)]
mod model_metadata_tests {
    use super::*;

    #[test]
    fn resolves_upstream_max_tokens_and_context_without_hardcoded_8192() {
        let models_json = json!([
            {
                "id": "auto/deepseek-v4.1-flash",
                "maxTokens": 384000,
                "contextWindow": 1048576,
                "supportsImageInput": false
            },
            {
                "id": "opencode/unknown-limits",
                "supportsImageInput": true
            },
            {
                "id": "equal-limit/model",
                "maxTokens": 128000,
                "contextWindow": 128000
            }
        ]);

        let ds = resolve_provider_model_metadata(&models_json, "auto/deepseek-v4.1-flash");
        assert_eq!(ds.max_tokens, Some(384_000));
        assert_eq!(ds.context_window, Some(1_048_576));
        assert_eq!(ds.supports_image_input, Some(false));
        assert_eq!(
            resolve_effective_max_output_tokens(None, ds.max_tokens, ds.context_window, 45_000),
            Some(384_000)
        );

        let unknown = resolve_provider_model_metadata(&models_json, "opencode/unknown-limits");
        assert_eq!(unknown.max_tokens, None);
        assert_eq!(unknown.context_window, None);
        assert_eq!(unknown.supports_image_input, Some(true));
        assert_eq!(
            resolve_effective_max_output_tokens(
                None,
                unknown.max_tokens,
                unknown.context_window,
                10_000
            ),
            None
        );

        let eq = resolve_provider_model_metadata(&models_json, "equal-limit/model");
        assert_eq!(
            resolve_effective_max_output_tokens(None, eq.max_tokens, eq.context_window, 20_000),
            Some(108_000)
        );
    }
}
