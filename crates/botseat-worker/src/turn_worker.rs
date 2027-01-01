//! Production worker-side turn job handler (`JobQueueName::BotWake`) and background metered
//! sandbox billing/idle watchdog (`P0-3`, `FP-048`, `FP-056-BYO`, `FP-057`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_core::enums::{RunStatus, SideEffectState};
use botseat_core::execution_env::{BotEnvironmentMode, RouteExecutionDecision, RuntimeEngineKind};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::JobRecord;
use botseat_core::sandbox::SandboxCapabilitiesMetadata;
use botseat_core::space_env::SandboxProviderKind;
use botseat_core::voice::apply_voice_digest_isolation;
use botseat_core::{CoreError, EnterprisePluginPolicyHook};
use botseat_db::{ComputersRepo, DbError, RuntimeRepo, TaskSettingsRepo};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use crate::acp_projection::{AcpEventProjector, AcpProjectionContext, ProjectedAcpEvent};
use crate::agent_loop::{AgentTurnConfig, ModelTurnProvider, NativeAgentLoop, WebSearchProvider};
use crate::dispatch_router::DispatchRouter;
use crate::model_provider::{RoutedModelRuntime, TurnModelContext, VoiceSpeechStreamContext};
use crate::plugins::DbPluginToolBridge;
use crate::runtime::JobHandler;
use crate::sandbox::{
    AgentHomeStore, BillingGuardrailAction, SandboxDriverRegistry, SandboxExecutionDriver,
    SandboxInstanceHandle, build_driver_from_computer, evaluate_billing_guardrails,
};
use crate::spec005::relay::BotWakeQueueHandler;
use crate::voice::{
    GroupVoiceSettlementNotifier, HttpGroupVoiceSettlementNotifier, HttpVoiceReplyReadyNotifier,
    VoiceReplyReadyNotifier,
};

#[derive(Clone)]
struct TrackedSandbox {
    driver: Arc<dyn SandboxExecutionDriver>,
    handle: SandboxInstanceHandle,
    last_activity_at: Instant,
    active_view_started_at: Option<Instant>,
    idle_timeout_ms: u64,
    max_active_ms: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WatchdogSweepReport {
    pub inspected: usize,
    pub suspended_idle: Vec<String>,
    pub closed_passive_views: Vec<String>,
    pub errors: Vec<String>,
}

/// Tracks active metered cloud sandboxes and periodically invokes `evaluate_billing_guardrails`
/// to auto-suspend idle instances via real `driver.suspend(&handle)` (`P0-3`).
#[derive(Default)]
pub struct SandboxBillingWatchdog {
    tracked: Mutex<HashMap<String, TrackedSandbox>>,
}

impl SandboxBillingWatchdog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn track_active(
        &self,
        key: impl Into<String>,
        driver: Arc<dyn SandboxExecutionDriver>,
        handle: SandboxInstanceHandle,
        idle_timeout_ms: u64,
        max_active_ms: u64,
    ) {
        let now = Instant::now();
        self.tracked.lock().expect("watchdog mutex").insert(
            key.into(),
            TrackedSandbox {
                driver,
                handle,
                last_activity_at: now,
                active_view_started_at: None,
                idle_timeout_ms,
                max_active_ms,
            },
        );
    }

    pub fn touch_activity(&self, key: &str) {
        if let Some(entry) = self.tracked.lock().expect("watchdog mutex").get_mut(key) {
            entry.last_activity_at = Instant::now();
        }
    }

    pub fn set_last_activity_for_test(&self, key: &str, at: Instant) {
        if let Some(entry) = self.tracked.lock().expect("watchdog mutex").get_mut(key) {
            entry.last_activity_at = at;
        }
    }

    pub fn set_passive_view_started(&self, key: &str, at: Option<Instant>) {
        if let Some(entry) = self.tracked.lock().expect("watchdog mutex").get_mut(key) {
            entry.active_view_started_at = at;
        }
    }

    pub fn untrack(&self, key: &str) {
        self.tracked.lock().expect("watchdog mutex").remove(key);
    }

    /// Evaluate every tracked sandbox against `evaluate_billing_guardrails` and genuinely call
    /// `driver.suspend(&handle)` on idle metered instances.
    pub async fn sweep_once(&self, now: Instant) -> WatchdogSweepReport {
        let snapshot: Vec<(String, TrackedSandbox)> = self
            .tracked
            .lock()
            .expect("watchdog mutex")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let mut report = WatchdogSweepReport {
            inspected: snapshot.len(),
            ..WatchdogSweepReport::default()
        };

        for (key, entry) in snapshot {
            let idle_dur = now.saturating_duration_since(entry.last_activity_at);
            let view_dur = entry
                .active_view_started_at
                .map(|t| now.saturating_duration_since(t))
                .unwrap_or(Duration::ZERO);
            let action = evaluate_billing_guardrails(
                entry.handle.provider_kind,
                idle_dur,
                view_dur,
                entry.idle_timeout_ms,
                entry.max_active_ms,
            );
            match action {
                BillingGuardrailAction::Continue => {}
                BillingGuardrailAction::AutoSuspendIdle => {
                    info!(
                        sandbox_key = %key,
                        provider = entry.handle.provider_kind.as_str(),
                        idle_secs = idle_dur.as_secs(),
                        "Billing watchdog suspending idle cloud sandbox"
                    );
                    match entry.driver.suspend(&entry.handle).await {
                        Ok(()) => {
                            self.tracked.lock().expect("watchdog mutex").remove(&key);
                            report.suspended_idle.push(key);
                        }
                        Err(e) => {
                            warn!(sandbox_key = %key, error = %e, "Failed to suspend idle sandbox");
                            report.errors.push(format!("{key}: {e}"));
                        }
                    }
                }
                BillingGuardrailAction::AutoClosePassiveView => {
                    info!(
                        sandbox_key = %key,
                        provider = entry.handle.provider_kind.as_str(),
                        view_secs = view_dur.as_secs(),
                        "Billing watchdog closing passive view beyond COMPUTER_MAX_ACTIVE_MS"
                    );
                    if let Some(live) = self.tracked.lock().expect("watchdog mutex").get_mut(&key) {
                        live.active_view_started_at = None;
                    }
                    report.closed_passive_views.push(key);
                }
            }
        }

        report
    }

    /// Spawn periodic background billing & idle watchdog loop bound to `cancel`.
    pub fn spawn(
        self: Arc<Self>,
        interval: Duration,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let _ = self.sweep_once(Instant::now()).await;
                    }
                }
            }
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotWakePayload {
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub enterprise_id: Option<String>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub runtime_engine: RuntimeEngineKind,
    #[serde(default)]
    pub bot_environment_mode: Option<String>,
    #[serde(default)]
    pub bot_target_computer_id: Option<Uuid>,
    #[serde(default)]
    pub task_target_computer_id: Option<Uuid>,
    #[serde(default)]
    pub bot_required_isolation_rank: i32,
    #[serde(default)]
    pub task_required_isolation_rank: i32,
    #[serde(default)]
    pub desktop_required: bool,
    #[serde(default)]
    pub expected_policy_revision: Option<i64>,
    #[serde(default = "default_true")]
    pub enterprise_hub_reachable: bool,
    #[serde(default)]
    pub adapter_id: Option<String>,
    #[serde(default)]
    pub ownership_epoch: i32,
    #[serde(default)]
    pub acp_model_proxy_url: Option<String>,
    #[serde(default)]
    pub acp_turn_token: Option<String>,
    #[serde(default)]
    pub invocation_id: Option<String>,
    #[serde(default)]
    pub channel_id: Option<Uuid>,
    #[serde(default)]
    pub voice_speech: bool,
    #[serde(default)]
    pub voice_session_id: Option<Uuid>,
    #[serde(default)]
    pub voice_turn_id: Option<String>,
    #[serde(default)]
    pub voice_callback_url: Option<String>,
    #[serde(default)]
    pub voice_callback_token: Option<String>,
    #[serde(default)]
    pub request_source: Option<String>,
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
}

fn default_true() -> bool {
    true
}

/// Registered `JobHandler` for `JobQueueName::BotWake` wiring `DispatchRouter`,
/// `SandboxDriverRegistry` + dynamic DB driver instantiation, `AgentHomeStore`,
/// `NativeAgentLoop`, `AcpEventProjector`, and `SandboxBillingWatchdog` into `WorkerRuntime`.
pub struct AgentTurnJobHandler {
    pool: PgPool,
    auth_secret: Vec<u8>,
    default_provider: SandboxProviderKind,
    registry: Arc<SandboxDriverRegistry>,
    home_store: Arc<AgentHomeStore>,
    workspace_staging_dir: PathBuf,
    watchdog: Arc<SandboxBillingWatchdog>,
    model_provider: Option<Arc<dyn ModelTurnProvider>>,
    model_runtime: Option<Arc<RoutedModelRuntime>>,
    web_search: Option<Arc<dyn WebSearchProvider>>,
    plugin_policy_hook: Option<Arc<dyn EnterprisePluginPolicyHook>>,
    internal_server_url: Option<String>,
    control_token: Option<String>,
    wakeup: Option<crate::runtime::WakeupCallback>,
    http: reqwest::Client,
}

impl AgentTurnJobHandler {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        auth_secret: Vec<u8>,
        default_provider: SandboxProviderKind,
        registry: Arc<SandboxDriverRegistry>,
        home_store: Arc<AgentHomeStore>,
        workspace_staging_dir: PathBuf,
        watchdog: Arc<SandboxBillingWatchdog>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            pool,
            auth_secret,
            default_provider,
            registry,
            home_store,
            workspace_staging_dir,
            watchdog,
            model_provider: None,
            model_runtime: None,
            web_search: None,
            plugin_policy_hook: None,
            internal_server_url: None,
            control_token: None,
            wakeup: None,
            http,
        }
    }

    pub fn with_wakeup(mut self, wakeup: crate::runtime::WakeupCallback) -> Self {
        self.wakeup = Some(wakeup);
        self
    }

    pub fn with_model_provider(mut self, provider: Arc<dyn ModelTurnProvider>) -> Self {
        self.model_provider = Some(provider);
        self
    }

    pub fn with_model_runtime(mut self, runtime: Arc<RoutedModelRuntime>) -> Self {
        self.model_runtime = Some(runtime);
        self
    }

    pub fn with_web_search_provider(mut self, provider: Arc<dyn WebSearchProvider>) -> Self {
        self.web_search = Some(provider);
        self
    }

    pub fn with_plugin_policy_hook(mut self, hook: Arc<dyn EnterprisePluginPolicyHook>) -> Self {
        self.plugin_policy_hook = Some(hook);
        self
    }

    pub fn with_voice_callback_target(
        mut self,
        internal_server_url: String,
        control_token: Option<String>,
    ) -> Self {
        self.internal_server_url = Some(internal_server_url);
        self.control_token = control_token;
        self
    }

    async fn resolve_driver_and_computer(
        &self,
        decision: &RouteExecutionDecision,
    ) -> Result<
        (
            Arc<dyn SandboxExecutionDriver>,
            Option<botseat_core::models::Computer>,
        ),
        DbError,
    > {
        match decision {
            RouteExecutionDecision::HeadlessNoDesktop => {
                let drv = self
                    .registry
                    .get(SandboxProviderKind::None)
                    .unwrap_or_else(|| Arc::new(crate::sandbox::NoneDriver));
                Ok((drv, None))
            }
            RouteExecutionDecision::Computer { computer_id, .. } => {
                let repo = ComputersRepo::new(self.pool.clone());
                let comp = repo.get_by_id(*computer_id).await?.ok_or_else(|| {
                    DbError::Core(CoreError::not_found(
                        "computer_not_found",
                        format!("computer '{computer_id}' disappeared before dispatch"),
                    ))
                })?;
                let drv =
                    build_driver_from_computer(&comp, &self.auth_secret).map_err(DbError::Core)?;
                Ok((drv, Some(comp)))
            }
        }
    }
}

#[async_trait]
impl JobHandler for AgentTurnJobHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let _ = self.default_provider;
        let payload: BotWakePayload = match serde_json::from_value(job.payload.clone()) {
            Ok(p) => p,
            Err(err) => {
                info!(
                    job_id = %job.id,
                    parse_error = %err,
                    "Passing through non-turn BotWake job payload without dead-lettering"
                );
                return Ok(());
            }
        };

        let (Some(run_id), Some(bot_id), Some(owner_user_id)) = (
            payload.run_id,
            payload
                .bot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            payload
                .owner_user_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        ) else {
            info!(
                job_id = %job.id,
                kind = ?payload.kind,
                reason = ?payload.reason,
                bot_id = ?payload.bot_id,
                "Acknowledged non-turn BotWake notification without dead-lettering"
            );
            return Ok(());
        };

        let env_mode = match payload.bot_environment_mode.as_deref() {
            Some("dedicated_isolated") => BotEnvironmentMode::DedicatedIsolated,
            Some("ephemeral_per_task") => BotEnvironmentMode::EphemeralPerTask,
            Some("headless_only") => BotEnvironmentMode::HeadlessOnly,
            _ => BotEnvironmentMode::DefaultShared,
        };

        let router = DispatchRouter::new(self.pool.clone());
        let decision = router
            .route_run(
                run_id,
                &owner_user_id,
                payload.enterprise_id.as_deref(),
                env_mode,
                payload.bot_target_computer_id,
                payload.task_target_computer_id,
                payload.bot_required_isolation_rank,
                payload.task_required_isolation_rank,
                payload.desktop_required,
                payload.expected_policy_revision,
                payload.enterprise_hub_reachable,
            )
            .await
            .map_err(DbError::Core)?;

        let (driver, computer_opt) = self.resolve_driver_and_computer(&decision).await?;

        // Enforce Spec 009 `apply_voice_digest_isolation` uniformly across BOTH ACP & Native paths.
        let candidate_tools = payload.allowed_tools.clone().unwrap_or_default();
        let digest_policy =
            apply_voice_digest_isolation(payload.request_source.as_deref(), &candidate_tools);
        let is_silent_digest = digest_policy.is_silent_digest;
        let effective_voice_speech = !is_silent_digest && payload.voice_speech;
        let effective_allowed_tools = if is_silent_digest {
            Some(digest_policy.allowed_tools.clone())
        } else {
            payload.allowed_tools.clone()
        };
        let effective_voice_callback_url = payload
            .voice_callback_url
            .clone()
            .or_else(|| self.internal_server_url.clone());
        let effective_voice_callback_token = payload
            .voice_callback_token
            .clone()
            .or_else(|| self.control_token.clone());

        // ACP runtime dispatches directly to `:8790/v1/turns` and projects NDJSON via `AcpEventProjector`.
        if payload.runtime_engine == RuntimeEngineKind::Acp {
            let Some(comp) = computer_opt else {
                return Err(DbError::Core(CoreError::validation(
                    "acp_requires_computer",
                    "ACP runtime cannot run in headless_only mode",
                )));
            };
            let token = comp
                .control_token_enc
                .as_deref()
                .filter(|b| !b.is_empty())
                .and_then(|enc| botseat_db::decrypt_secret(&self.auth_secret, enc).ok())
                .and_then(|raw| String::from_utf8(raw).ok())
                .unwrap_or_default();
            let acp_invocation_id = payload
                .invocation_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("acp-{run_id}"));
            let turn_url = format!("{}/v1/turns", comp.base_url.trim_end_matches('/'));
            let mut req = self
                .http
                .post(&turn_url)
                .header("x-botseat-invocation-id", &acp_invocation_id)
                .header("x-botseat-bot-id", &bot_id)
                .header("x-botseat-run-id", run_id.to_string())
                .json(&json!({
                    "runId": run_id.to_string(),
                    "botId": bot_id,
                    "invocationId": acp_invocation_id,
                    "computerId": comp.id.to_string(),
                    "runtimeEngine": "acp",
                    "adapterId": payload.adapter_id,
                    "prompt": payload.prompt,
                    "ownershipEpoch": payload.ownership_epoch.max(1),
                    "acpModelProxyUrl": payload.acp_model_proxy_url,
                    "acpTurnToken": payload.acp_turn_token,
                    "voiceSpeech": effective_voice_speech,
                    "voiceSessionId": payload.voice_session_id.map(|u| u.to_string()),
                    "voiceTurnId": payload.voice_turn_id,
                    "voiceChannelId": payload.channel_id.map(|u| u.to_string()),
                    "voiceCallbackUrl": effective_voice_callback_url,
                    "voiceCallbackToken": effective_voice_callback_token,
                    "requestSource": payload.request_source,
                    "allowedTools": effective_allowed_tools,
                }));
            if !token.is_empty() {
                req = req.bearer_auth(&token);
            }
            let resp = req.send().await.map_err(|e| {
                DbError::Core(CoreError::unavailable(
                    "acp_turn_dispatch_failed",
                    format!("ACP turn dispatch failed: {e}"),
                ))
            })?;
            if !resp.status().is_success() {
                return Err(DbError::Core(CoreError::unavailable(
                    "acp_turn_http_error",
                    format!("ACP turn endpoint returned HTTP {}", resp.status()),
                )));
            }
            let body = resp.text().await.map_err(|e| {
                DbError::Core(CoreError::unavailable(
                    "acp_turn_read_failed",
                    format!("Failed reading ACP NDJSON: {e}"),
                ))
            })?;
            let mut projected = Vec::new();
            for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    let ev_type = val
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("agent_message")
                        .to_owned();
                    let mut ev_payload = val.get("payload").cloned().unwrap_or(val);
                    // Align fallback ACP usage event `invocationId` with proxy header to prevent double-accounting (`P1-4`).
                    if ev_type == "usage.reported"
                        && let Some(obj) = ev_payload.as_object_mut()
                        && obj
                            .get("invocationId")
                            .and_then(Value::as_str)
                            .is_none_or(|s| s.trim().is_empty())
                    {
                        obj.insert("invocationId".to_owned(), json!(acp_invocation_id));
                    }
                    projected.push(ProjectedAcpEvent {
                        event_type: ev_type,
                        payload: ev_payload,
                    });
                }
            }
            let bot_uuid = Uuid::parse_str(&bot_id).map_err(|_| {
                DbError::Core(CoreError::validation(
                    "invalid_bot_id",
                    "ACP botId must be a valid UUID",
                ))
            })?;
            let space_type = if payload.enterprise_id.is_some() {
                botseat_core::enums::SpaceType::Enterprise
            } else {
                botseat_core::enums::SpaceType::Personal
            };
            let projector = AcpEventProjector::new(self.pool.clone());
            let ctx = AcpProjectionContext {
                run_id,
                bot_id: bot_uuid,
                owner_user_id: owner_user_id.clone(),
                ownership_epoch: payload.ownership_epoch.max(1),
                space_type,
                space_id: payload
                    .enterprise_id
                    .clone()
                    .unwrap_or_else(|| "personal".to_owned()),
                computer_id: Some(comp.id),
                adapter_id: payload.adapter_id.unwrap_or_else(|| "acp".to_owned()),
                provider_id: "worker_proxy".to_owned(),
                model_id: "acp".to_owned(),
            };
            projector.project_events(&ctx, &projected).await?;
            return Ok(());
        }

        // Native runtime runs strictly inside `botseat-worker`!
        let bot_uuid = Uuid::parse_str(&bot_id).ok();
        let voice_turn_id_eff = payload
            .voice_turn_id
            .clone()
            .unwrap_or_else(|| run_id.to_string());
        let voice_stream = if effective_voice_speech
            && let (Some(sid), Some(bid), Some(cb_url)) = (
                payload.voice_session_id,
                bot_uuid,
                effective_voice_callback_url.clone(),
            ) {
            Some(VoiceSpeechStreamContext::new(
                sid,
                voice_turn_id_eff.clone(),
                run_id,
                bid,
                format!("fallback:{run_id}"),
                cb_url,
                effective_voice_callback_token.clone(),
            ))
        } else {
            None
        };

        let model: Arc<dyn ModelTurnProvider> = if let Some(explicit) = &self.model_provider {
            Arc::clone(explicit)
        } else if let Some(runtime) = &self.model_runtime {
            runtime.provider_for_turn(TurnModelContext {
                owner_user_id: owner_user_id.clone(),
                bot_id: bot_uuid,
                run_id: Some(run_id),
                subagent_id: None,
                capability: "chat".to_owned(),
                run_origin: payload.kind.clone().or_else(|| Some("user".to_owned())),
                has_routine_origin: false,
                provider_override: None,
                model_override: None,
                reasoning_override: None,
                voice_stream,
                preview_publisher: None,
                cache_hints: None,
                project_id: None,
            })
        } else {
            // Honest retryable error until Spec 008 `LlmGateway` is mounted on the daemon.
            return Err(DbError::Core(CoreError::unavailable(
                "llm_gateway_not_configured",
                "Spec 008 LlmGateway is not mounted on this worker",
            )));
        };

        let meta: SandboxCapabilitiesMetadata = computer_opt
            .as_ref()
            .and_then(|c| serde_json::from_value(c.capabilities.clone()).ok())
            .unwrap_or_default();
        let initial_rev = meta.workspace_revision;

        let handle_opt = if driver.exposes_sandbox_tools() {
            let handle = driver
                .provision(&bot_id, initial_rev)
                .await
                .map_err(DbError::Core)?;
            let staging = self.workspace_staging_dir.join(&bot_id);
            let _ = driver
                .import_workspace(&handle, &staging, &self.home_store)
                .await
                .map_err(DbError::Core)?;

            let watchdog_key = format!("{}:{}", bot_id, handle.provider_ref);
            self.watchdog.track_active(
                watchdog_key,
                Arc::clone(&driver),
                handle.clone(),
                meta.idle_timeout_ms,
                meta.max_active_ms,
            );
            Some(handle)
        } else {
            None
        };

        let space_type = if payload.enterprise_id.is_some() {
            botseat_core::enums::SpaceType::Enterprise
        } else {
            botseat_core::enums::SpaceType::Personal
        };
        let parsed_bot_id = Uuid::parse_str(&bot_id).ok();
        let mut plugin_bridge_inner = DbPluginToolBridge::new(
            self.pool.clone(),
            self.auth_secret.clone(),
            owner_user_id.clone(),
            space_type,
            payload.enterprise_id.clone(),
        )
        .with_bot_id(parsed_bot_id)
        .with_internal_server(self.internal_server_url.clone(), self.control_token.clone())
        .with_wakeup(self.wakeup.clone());
        if let Some(hook) = &self.plugin_policy_hook {
            plugin_bridge_inner = plugin_bridge_inner.with_policy_hook(Arc::clone(hook));
        }
        let plugin_bridge = Arc::new(plugin_bridge_inner);
        let mut agent_loop = NativeAgentLoop::new(model, Arc::clone(&driver))
            .with_pg_pool(self.pool.clone())
            .with_plugin_tool_bridge(plugin_bridge);
        if let Some(ws) = &self.web_search {
            agent_loop = agent_loop.with_web_search_provider(Arc::clone(ws));
        }

        if let Some(ref comp) = computer_opt {
            let _ = sqlx::query(
                "UPDATE runs SET target_computer_id = $2, updated_at = now() WHERE id = $1 AND target_computer_id IS NULL",
            )
            .bind(run_id)
            .bind(comp.id)
            .execute(&self.pool)
            .await;
        }

        let task_cfg = TaskSettingsRepo::new(self.pool.clone())
            .get_task_configuration()
            .await
            .unwrap_or_default();
        if !task_cfg.is_graphical_available() {
            agent_loop.catalog_mut().remove_lazy_category("browser");
            agent_loop.catalog_mut().remove_lazy_category("desktop");
        }
        let disabled_tools = task_cfg.disabled_tool_set();
        let staging = self.workspace_staging_dir.join(&bot_id);
        let cfg = AgentTurnConfig {
            run_id,
            bot_id: bot_id.clone(),
            channel_id: payload.channel_id.map(|u| u.to_string()),
            computer_id: computer_opt.as_ref().map(|c| c.id.to_string()),
            allowed_tools: effective_allowed_tools,
            disabled_tools,
            ..AgentTurnConfig::default()
        };
        let outcome = agent_loop
            .run_turn(
                &cfg,
                &payload.prompt,
                handle_opt.as_ref(),
                Some((&self.home_store, staging.as_path())),
                CancellationToken::new(),
            )
            .await
            .map_err(DbError::Core)?;

        let rt_repo = RuntimeRepo::new(self.pool.clone());
        let final_status = if outcome.interrupted {
            RunStatus::Interrupted
        } else {
            RunStatus::Completed
        };
        let _ = rt_repo
            .update_run_pause_state(run_id, final_status, None, SideEffectState::None)
            .await;

        // Spec 009 voice completion callbacks (strictly suppressed for `voice_digest_silent`!)
        let reply_text = outcome.final_text.trim();
        if !is_silent_digest
            && !outcome.interrupted
            && !reply_text.is_empty()
            && reply_text != "(pass)"
            && let (Some(cb_url), Some(bid)) = (effective_voice_callback_url, bot_uuid)
        {
            if effective_voice_speech && let Some(sid) = payload.voice_session_id {
                let notifier =
                    HttpGroupVoiceSettlementNotifier::new(cb_url, effective_voice_callback_token);
                let msg_id = new_uuid_v7();
                notifier
                    .on_group_delivery_settled(
                        sid,
                        &voice_turn_id_eff,
                        run_id,
                        &format!("fallback:{run_id}"),
                        msg_id,
                        bid,
                        reply_text,
                    )
                    .await;
            } else if let (Some(sid), Some(cid)) = (payload.voice_session_id, payload.channel_id) {
                let notifier =
                    HttpVoiceReplyReadyNotifier::new(cb_url, effective_voice_callback_token);
                notifier
                    .on_reply_ready(
                        Some(sid),
                        cid,
                        bid,
                        payload.voice_turn_id.as_deref(),
                        &new_uuid_v7().to_string(),
                        reply_text,
                    )
                    .await;
            }
        }

        if let (Some(comp), Some(new_rev)) = (computer_opt, outcome.workspace_revision) {
            let mut updated_meta = meta;
            updated_meta.workspace_revision = new_rev;
            if let Ok(caps_val) = serde_json::to_value(updated_meta) {
                let _ = sqlx::query(
                    "UPDATE computers SET capabilities = $2, updated_at = now() WHERE id = $1",
                )
                .bind(comp.id)
                .bind(caps_val)
                .execute(&self.pool)
                .await;
            }
        }

        Ok(())
    }
}

/// Multiplexes `JobQueueName::BotWake` jobs cleanly across Spec 007 (`AgentTurnJobHandler`)
/// and Spec 005 (`BotWakeQueueHandler`) without mutual overwrite or dead-lettering:
/// - Payloads with `runId` + `botId` + `ownerUserId` route to Spec 007 `AgentTurnJobHandler`;
/// - Payloads whose `kind` matches `BotWakeQueueHandler::handles_kind` (including
///   `enterprise_project_turn`, `project_mention`, `channel_round`, `user_turn`, etc.) route to
///   Spec 005 `BotWakeQueueHandler`;
/// - Other pure wake notifications (e.g. `panel_approval_rejected`) are acknowledged and complete
///   cleanly with `Ok(())`.
pub struct BotWakeMultiplexHandler {
    spec005_handler: Arc<dyn JobHandler>,
    spec007_handler: Arc<AgentTurnJobHandler>,
}

impl BotWakeMultiplexHandler {
    pub fn new(
        spec005_handler: Arc<dyn JobHandler>,
        spec007_handler: Arc<AgentTurnJobHandler>,
    ) -> Self {
        Self {
            spec005_handler,
            spec007_handler,
        }
    }
}

#[async_trait]
impl JobHandler for BotWakeMultiplexHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let has_spec007_turn = job
            .payload
            .get("runId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .is_some()
            && job
                .payload
                .get("botId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            && job
                .payload
                .get("ownerUserId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());

        if has_spec007_turn {
            return self.spec007_handler.handle(job).await;
        }

        let kind = job
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if BotWakeQueueHandler::handles_kind(kind) {
            return self.spec005_handler.handle(job).await;
        }

        // Pure wake notification without Spec 005/007 turn payload: acknowledge cleanly without dead-lettering.
        self.spec007_handler.handle(job).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::enums::{JobQueueName, JobStatus};
    use chrono::Utc;
    use sqlx::postgres::PgPoolOptions;

    struct RecordingJobHandler {
        seen_kinds: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl JobHandler for RecordingJobHandler {
        async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
            let kind = job
                .payload
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            self.seen_kinds.lock().expect("seen mutex").push(kind);
            Ok(())
        }
    }

    fn make_bot_wake_job(payload: Value) -> JobRecord {
        let now = Utc::now();
        JobRecord {
            id: new_uuid_v7(),
            queue_name: JobQueueName::BotWake,
            dedupe_key: None,
            status: JobStatus::Running,
            priority: 0,
            payload,
            run_at: now,
            attempts: 1,
            max_attempts: 3,
            lease_token: None,
            locked_by: None,
            lease_expires_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn build_test_mux(seen_kinds: Arc<Mutex<Vec<String>>>) -> BotWakeMultiplexHandler {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:5432/unused")
            .expect("lazy pool");
        let spec005 = Arc::new(RecordingJobHandler { seen_kinds });
        let spec007 = Arc::new(AgentTurnJobHandler::new(
            pool,
            vec![0u8; 32],
            SandboxProviderKind::None,
            Arc::new(SandboxDriverRegistry::default()),
            Arc::new(AgentHomeStore::local(std::env::temp_dir()).expect("temp home store")),
            std::env::temp_dir(),
            Arc::new(SandboxBillingWatchdog::new()),
        ));
        BotWakeMultiplexHandler::new(spec005, spec007)
    }

    #[tokio::test]
    async fn multiplex_routes_enterprise_project_turn_and_project_mention_to_spec005() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mux = build_test_mux(Arc::clone(&seen));

        let enterprise_turn = make_bot_wake_job(json!({
            "kind": "enterprise_project_turn",
            "botId": new_uuid_v7().to_string(),
            "channelId": new_uuid_v7().to_string(),
            "messageId": new_uuid_v7().to_string(),
            "projectId": "proj-1",
            "seatId": "seat-1",
        }));
        mux.handle(&enterprise_turn).await.unwrap();

        let project_mention = make_bot_wake_job(json!({
            "kind": "project_mention",
            "botId": new_uuid_v7().to_string(),
            "channelId": new_uuid_v7().to_string(),
            "ownershipEpoch": 1,
        }));
        mux.handle(&project_mention).await.unwrap();

        // Pure wake notification still falls through and completes without touching spec005.
        let non_turn_wake = make_bot_wake_job(json!({
            "kind": "panel_approval_rejected",
            "botId": new_uuid_v7().to_string(),
        }));
        mux.handle(&non_turn_wake).await.unwrap();

        assert_eq!(
            *seen.lock().expect("seen mutex"),
            vec![
                "enterprise_project_turn".to_owned(),
                "project_mention".to_owned(),
            ]
        );
    }
}
