//! Merged BotSeat daemon (`botseat-daemon`) combining HTTP/SSE/WS server, 83-table PG17
//! auto-migrations (sole migration executor), background worker loops, and `owner-credentials`
//! stdin-only credential management (`FP-017`, `FP-018`).

mod pi_bridge;

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::ServiceExt;
use axum::extract::Request;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enterprise::EnterpriseRuntimePolicy;
use botseat_core::enums::{ComputerLifecycleState, JobQueueName, SettingsNamespace};
use botseat_core::{EnterprisePluginPolicyHook, SandboxProviderKind};
use botseat_db::{ComputersRepo, IdentityRepo, PgPoolFactory, decrypt_secret, run_migrations};
use botseat_plugins::{
    EnterprisePluginPolicyService, HubEnterprisePluginPolicyHook, PersistentConnectorSupervisor,
};
use botseat_server::{
    AppState, EventWakeupHub, LlmGateway, OwnerCredentialsInput, OwnerCredentialsOperation,
    SandboxDriver, ServerConfig, build_app, ensure_default_computer_seeded_for_personal_owner,
    execute_owner_credentials,
};
use botseat_worker::{
    AgentHomeStore, AgentTurnJobHandler, ApnsClient, ApnsConfig, BackgroundShellMonitor,
    BotWakeMultiplexHandler, DaemonBotRunExecutor, DaemonOutcomeTurnExecutor, DbWebSearchProvider,
    DockerComputerConfig, DockerComputerDriver, EnterpriseSyncConfig, FcmClient, FcmConfig,
    LocalVmConfig, LocalVmDriver, OsSandboxDriver, OutcomeQueueHandler, RoutedModelRuntime,
    RoutedModelRuntimeConfig, SandboxBillingWatchdog, SandboxDriverRegistry,
    SandboxExecutionDriver, WebSearchProvider, WorkerConfig, WorkerRuntime,
    build_driver_from_computer, enforce_startup_ownership_reconciliation_fail_closed,
    spawn_outcome_scheduler, sync_builtin_plugin_catalog_best_effort,
    sync_enterprise_effective_policy,
};
use clap::{Parser, Subcommand, ValueEnum};
use pi_bridge::{PiModelBridgeConfig, PiModelBridgeSupervisor};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

struct BriefModel(Arc<RoutedModelRuntime>);

#[async_trait::async_trait]
impl botseat_server::outcome::brief::BriefInference for BriefModel {
    async fn infer(
        &self,
        owner: &str,
        bot: Option<sqlx::types::Uuid>,
        instructions: &str,
        source: &str,
    ) -> Option<String> {
        use botseat_worker::agent_loop::{AgentTurnMessage, ModelTurnInput};
        let model = self.0.provider_for_turn(botseat_worker::TurnModelContext {
            owner_user_id: owner.to_owned(),
            bot_id: bot,
            run_id: None,
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some("outcome_brief".to_owned()),
            has_routine_origin: false,
            provider_override: None,
            model_override: None,
            reasoning_override: None,
            voice_stream: None,
            preview_publisher: None,
            cache_hints: None,
            project_id: None,
        });
        model
            .next_turn(&ModelTurnInput {
                messages: vec![
                    AgentTurnMessage::new("system", instructions),
                    AgentTurnMessage::new("user", source),
                ],
                available_tools: Vec::new(),
                max_output_tokens: None,
            })
            .await
            .ok()?
            .assistant_text
    }
}

/// Bridge from `botseat_worker::SandboxExecutionDriver` to `botseat_server::SandboxDriver`.
struct WorkerSandboxPortAdapter {
    inner: Arc<dyn SandboxExecutionDriver>,
}

#[async_trait::async_trait]
impl SandboxDriver for WorkerSandboxPortAdapter {
    fn provider_kind(&self) -> SandboxProviderKind {
        self.inner.provider_kind()
    }

    async fn health_status(&self) -> String {
        self.inner.health_status().await
    }
}

fn build_sandbox_registry(config: &ServerConfig) -> SandboxDriverRegistry {
    let mut registry = SandboxDriverRegistry::new();
    registry.register(Arc::new(DockerComputerDriver::new(DockerComputerConfig {
        base_url: config
            .computer_base_url
            .clone()
            .unwrap_or_else(|| "http://computer:8790".to_owned()),
        control_token: config.computer_control_token.clone().unwrap_or_default(),
        control_epoch: None,
    })));
    registry.register(Arc::new(LocalVmDriver::new(LocalVmConfig::default())));
    registry.register(Arc::new(OsSandboxDriver::from_env()));
    registry
}

fn build_active_sandbox_driver(
    config: &ServerConfig,
    pool: sqlx::PgPool,
    registry: &SandboxDriverRegistry,
) -> Arc<dyn SandboxDriver> {
    if let Some(driver) = registry.get(config.space_env.sandbox_provider) {
        return Arc::new(WorkerSandboxPortAdapter { inner: driver });
    }
    // Cloud providers (`wuying`/`e2b`/`daytona`/`boat`) dynamically instantiate concrete drivers
    // from `computers.capabilities` + decrypted `control_token_enc` on demand.
    Arc::new(DbDynamicCloudSandboxPort {
        provider: config.space_env.sandbox_provider,
        pool,
        auth_secret: config.auth_secret.clone(),
    })
}

struct DbDynamicCloudSandboxPort {
    provider: SandboxProviderKind,
    pool: sqlx::PgPool,
    auth_secret: Vec<u8>,
}

#[async_trait::async_trait]
impl SandboxDriver for DbDynamicCloudSandboxPort {
    fn provider_kind(&self) -> SandboxProviderKind {
        self.provider
    }

    async fn health_status(&self) -> String {
        let repo = ComputersRepo::new(self.pool.clone());
        let rows = match repo.list_all().await {
            Ok(r) => r,
            Err(_) => return "on_demand".to_owned(),
        };
        for comp in rows
            .into_iter()
            .filter(|c| c.lifecycle_state == ComputerLifecycleState::Ready)
        {
            if let Ok(drv) = build_driver_from_computer(&comp, &self.auth_secret)
                && drv.provider_kind() == self.provider
            {
                return drv.health_status().await;
            }
        }
        "on_demand".to_owned()
    }
}

/// Optional dependency-injection hooks reserved for `Spec 007` (`SandboxDriver`, `BotRunExecutor`)
/// and `Spec 008` (`LlmGateway`).
#[derive(Default)]
struct DaemonRuntimeHooks {
    llm_gateway: Option<Arc<dyn LlmGateway>>,
    sandbox_driver: Option<Arc<dyn SandboxDriver>>,
    bot_run_executor: Option<Arc<dyn botseat_worker::spec005::BotRunExecutor>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum DaemonRole {
    All,
    Server,
    Worker,
}

#[derive(Debug, Parser)]
#[command(
    name = "botseat-daemon",
    version,
    about = "BotSeat merged server + worker daemon"
)]
struct Cli {
    /// Sub-roles enabled in this daemon process (`all`, `server`, or `worker`).
    #[arg(long, env = "BOTSEAT_DAEMON_ROLE", value_enum, default_value_t = DaemonRole::All)]
    role: DaemonRole,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Manage local owner credentials (reads JSON strictly from stdin, revokes all sessions).
    OwnerCredentials,
    /// Run a built-in persistent stdio MCP connector in an isolated child process (e.g. `whatsapp`).
    #[command(hide = true)]
    Connector {
        /// Plugin key (e.g. `whatsapp`).
        plugin_key: String,
        /// Extra arguments passed to the connector entrypoint.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();

    if let Some(Commands::Connector { plugin_key, args }) = cli.command {
        let res = match plugin_key.as_str() {
            "whatsapp" => {
                botseat_plugins::connectors::whatsapp::run_whatsapp_stdio_server(&args).await
            }
            "signal" => botseat_plugins::connectors::signal::run_signal_stdio_server(&args).await,
            "slack-stealth" => {
                botseat_plugins::connectors::slack::run_slack_stdio_server(&args).await
            }
            other => Err(botseat_core::CoreError::not_found(
                "connector_not_found",
                format!("Unsupported built-in persistent connector '{other}'"),
            )),
        };
        if let Err(err) = res {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }

    init_tracing();

    if let Some(Commands::OwnerCredentials) = cli.command {
        if let Err(err) = run_owner_credentials_cmd().await {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(err) = run_daemon(cli.role).await {
        error!(error = %err, "botseat-daemon exited with error");
        std::process::exit(1);
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

async fn run_owner_credentials_cmd() -> Result<(), String> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| format!("Failed to read owner-credentials JSON from stdin: {e}"))?;
    let input: OwnerCredentialsInput = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid owner-credentials JSON on stdin: {e}"))?;

    let db_url = std::env::var("DATABASE_URL")
        .map_err(|_| "DATABASE_URL must be set for owner-credentials".to_owned())?;
    let pool = PgPoolFactory::connect(&db_url, 4)
        .await
        .map_err(|e| format!("Failed to connect to PostgreSQL: {e}"))?;

    // Ensure schema exists before mutating users/sessions
    let _ = run_migrations(&pool)
        .await
        .map_err(|e| format!("Failed to verify database migrations: {e}"))?;

    let output = execute_owner_credentials(&pool, &input)
        .await
        .map_err(|e| format!("owner-credentials failed: {e:?}"))?;

    if input.operation == OwnerCredentialsOperation::Setup
        && let Ok(config) = ServerConfig::from_env()
        && let Err(err) = ensure_default_computer_seeded_for_personal_owner(&pool, &config).await
    {
        warn!(
            error = ?err,
            "Failed auto-seeding default personal computer after CLI owner setup"
        );
    }

    let json =
        serde_json::to_string(&output).map_err(|e| format!("Failed to serialize output: {e}"))?;
    println!("{json}");
    pool.close().await;
    Ok(())
}

async fn run_daemon(role: DaemonRole) -> Result<(), String> {
    let mut config = ServerConfig::from_env().map_err(|e| format!("Invalid configuration: {e}"))?;
    if config.control_token.is_none() && role == DaemonRole::All {
        config.control_token = Some(format!(
            "botseat-local-{}",
            botseat_core::ids::new_uuid_v7().simple()
        ));
    }
    let db_url = config
        .space_env
        .database_url
        .clone()
        .ok_or_else(|| "DATABASE_URL is required by botseat-daemon".to_owned())?;

    let max_conns = std::env::var("BOTSEAT_DB_MAX_CONNECTIONS")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(20);

    let pool = PgPoolFactory::connect(&db_url, max_conns)
        .await
        .map_err(|e| format!("Failed to connect to PostgreSQL 17: {e}"))?;

    // Sole migration executor per Spec 004 `FP-017`
    let report = run_migrations(&pool)
        .await
        .map_err(|e| format!("PostgreSQL 17 migration failed: {e}"))?;
    match botseat_db::Spec005BotRepo::new(pool.clone())
        .backfill_missing_bot_icons()
        .await
    {
        Ok(0) => {}
        Ok(n) => info!(count = n, "Backfilled default robot icons for legacy bots"),
        Err(err) => warn!(error = %err, "Failed backfilling default robot icons on startup"),
    }
    match ensure_default_computer_seeded_for_personal_owner(&pool, &config).await {
        Ok(Some(comp)) => info!(
            computer_id = %comp.id,
            base_url = %comp.base_url,
            "Auto-seeded default personal computer from BOTSEAT_COMPUTER_URL"
        ),
        Ok(None) => {}
        Err(err) => warn!(
            error = ?err,
            "Failed auto-seeding default personal computer on startup"
        ),
    }
    info!(
        role = ?role,
        server_kind = config.space_env.server_kind.as_str(),
        db_mode = config.space_env.db_mode.as_str(),
        sandbox_provider = config.space_env.sandbox_provider.as_str(),
        table_count = report.table_count,
        migration_ms = report.elapsed_ms,
        "Database migrations verified"
    );

    let cancel = CancellationToken::new();
    let wakeup = Arc::new(EventWakeupHub::new());
    let sandbox_registry = Arc::new(build_sandbox_registry(&config));
    let home_store_dir = std::env::var("BOTSEAT_HOME_STORE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| config.asset_root.join("agent-home-store"));
    let home_store = Arc::new(
        AgentHomeStore::local(home_store_dir)
            .map_err(|e| format!("Failed to initialize AgentHomeStore: {e}"))?,
    );
    let billing_watchdog = Arc::new(SandboxBillingWatchdog::new());
    // Shared enterprise plugin policy service + unified `EnterprisePluginPolicyHook` across Server & Worker (`Spec 010` <-> `Spec 011`).
    let enterprise_plugin_policy_svc = Arc::new(EnterprisePluginPolicyService::new());
    let plugin_policy_hook: Arc<dyn EnterprisePluginPolicyHook> =
        Arc::new(HubEnterprisePluginPolicyHook::new(
            Arc::clone(&enterprise_plugin_policy_svc),
            config.plugin_hub_config(),
        ));

    // Host lazy on-demand `pi-model-bridge` supervisor (STRICTLY zero-start in enterprise space).
    let pi_bridge = Arc::new(PiModelBridgeSupervisor::new(
        PiModelBridgeConfig::from_server_config(&config),
    ));
    let pi_bridge_task = pi_bridge.spawn_lifecycle_task(cancel.clone());
    let pi_bridge_lease_provider: Option<Arc<dyn botseat_messaging::PiBridgeLeaseProvider>> =
        if pi_bridge.is_enterprise() {
            info!(
                "Enterprise space active: pi-model-bridge strictly disabled (0 processes, 0 memory)"
            );
            None
        } else {
            info!(
                socket = %pi_bridge.socket_path().display(),
                idle_timeout_secs = config.pi_bridge_idle_timeout_secs,
                "pi-model-bridge supervisor ready (lazy on-demand)"
            );
            let warmup = std::env::var("BOTSEAT_PI_BRIDGE_WARMUP")
                .ok()
                .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));
            if warmup {
                pi_bridge
                    .ensure_running()
                    .await
                    .map_err(|e| format!("Failed to warm up pi-model-bridge: {e}"))?;
            }
            Some(Arc::clone(&pi_bridge) as Arc<dyn botseat_messaging::PiBridgeLeaseProvider>)
        };

    // Unified production LLM runtime bridging `RoutedLlmGateway` (personal DB providers + `PiModelBridgeSupervisor` or enterprise Hub gateway)
    let model_runtime = Arc::new(
        RoutedModelRuntime::new(
            pool.clone(),
            RoutedModelRuntimeConfig {
                is_enterprise: config.is_enterprise(),
                space_id: config.effective_space_id(),
                enterprise_id: if config.is_enterprise() {
                    config.space_env.enterprise_id.clone()
                } else {
                    None
                },
                hub_url: if config.is_enterprise() {
                    config.space_env.hub_url.clone()
                } else {
                    None
                },
                hub_instance_token: if config.is_enterprise() {
                    config.space_env.hub_instance_token.clone()
                } else {
                    None
                },
                auth_secret: config.auth_secret.clone(),
                pi_bridge_socket_path: if config.is_enterprise() {
                    None
                } else {
                    Some(config.pi_bridge_socket_path.clone())
                },
                pi_bridge_lease_provider: pi_bridge_lease_provider.clone(),
            },
        )
        .with_instance_id(config.instance_id.clone()),
    );

    let internal_server_url = std::env::var("BOTSEAT_INTERNAL_SERVER_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", config.port));
    let wakeup_cb_shared: botseat_worker::WakeupCallback = {
        let hub = Arc::clone(&wakeup);
        Arc::new(move || {
            hub.notify();
        })
    };

    let web_search_provider: Arc<dyn WebSearchProvider> = Arc::new(
        DbWebSearchProvider::new(
            pool.clone(),
            config.auth_secret.clone(),
            config.is_enterprise(),
            Some(internal_server_url.clone()),
            config.control_token.clone(),
        )
        .with_enterprise_owner_user_id(config.enterprise_owner_user_id.clone()),
    );

    // Shared runtime enterprise policy state (mutable via Hub directives / disconnect / startup reconcile)
    let enterprise_policy = Arc::new(EnterpriseRuntimePolicy::new(
        config.effective_policy_state(),
        config.extra_mandatory_client_capabilities.clone(),
        !config.is_enterprise(),
    ));

    let daemon_bot_executor: Arc<dyn botseat_worker::spec005::BotRunExecutor> = Arc::new(
        DaemonBotRunExecutor::new(pool.clone(), Arc::clone(&model_runtime))
            .with_enterprise_policy(Arc::clone(&enterprise_policy), config.is_enterprise())
            .with_plugin_policy_hook(Arc::clone(&plugin_policy_hook))
            .with_internal_voice_callback(internal_server_url.clone(), config.control_token.clone())
            .with_sandbox_runtime(
                config.space_env.sandbox_provider,
                Arc::clone(&sandbox_registry),
                Arc::clone(&home_store),
                config.asset_root.join("workspace-staging"),
                Arc::clone(&billing_watchdog),
            )
            .with_web_search_provider(Arc::clone(&web_search_provider))
            .with_wakeup(Arc::clone(&wakeup_cb_shared)),
    );
    let outcome_briefs = Arc::new(botseat_server::outcome::brief::OutcomeBriefService::new(
        Arc::new(BriefModel(Arc::clone(&model_runtime))),
    ));
    let on_contract_saved = {
        let briefs = Arc::clone(&outcome_briefs);
        let pool = pool.clone();
        Arc::new(move |id| briefs.warm(&pool, id))
    };
    let daemon_outcome_executor: Arc<dyn botseat_worker::OutcomeTurnExecutor> = Arc::new(
        DaemonOutcomeTurnExecutor::new(pool.clone(), Arc::clone(&model_runtime))
            .with_contract_saved(on_contract_saved)
            .with_plugin_policy_hook(Arc::clone(&plugin_policy_hook))
            .with_internal_server(internal_server_url.clone(), config.control_token.clone())
            .with_wakeup(Arc::clone(&wakeup_cb_shared)),
    );

    let hooks = DaemonRuntimeHooks {
        llm_gateway: None,
        sandbox_driver: Some(build_active_sandbox_driver(
            &config,
            pool.clone(),
            &sandbox_registry,
        )),
        bot_run_executor: Some(Arc::clone(&daemon_bot_executor)),
    };

    // Install POSIX SIGTERM + SIGINT handler triggering graceful CancellationToken drain
    {
        let cancel_sig = cancel.clone();
        tokio::spawn(async move {
            wait_for_shutdown_signal().await;
            info!("Shutdown signal received; initiating graceful drain");
            cancel_sig.cancel();
        });
    }

    // Shared persistent stdio connector supervisor (`Spec 010.5`, `FP-101`):
    // initialized once before server & worker start so both share a single process per account.
    let connector_supervisor = PersistentConnectorSupervisor::init_global(
        config.plugin_state_root.clone(),
        config.plugin_media_root.clone(),
    )
    .map_err(|e| format!("Failed initializing persistent connector supervisor: {e}"))?;
    let restored_connectors = connector_supervisor.restore_persisted().await;
    if restored_connectors > 0 {
        info!(
            restored_connectors,
            state_root = %connector_supervisor.plugin_state_root().display(),
            "Restored active persistent connectors on daemon startup"
        );
    }

    // Spec 011 Enterprise startup protocol (`FP-080` Req 5.6, `FP-082` Req 7.2, `P1-1`):
    // 1. Reconcile authoritative Bot ownership with Hub (bounded exponential backoff) BEFORE
    //    opening background workers/triggers. On failure: Fail-Closed (`paused_unverified` +
    //    `ownership_reconciled = false`) blocking all background queue & routine execution!
    // 2. Asynchronously sync built-in plugin catalog metadata (non-blocking, best-effort).
    // Strictly skipped (0 Hub calls) in personal mode.
    if config.is_enterprise() {
        if let (Some(hub_url), Some(enterprise_id)) = (
            config.space_env.hub_url.clone(),
            config.space_env.enterprise_id.clone(),
        ) {
            let sync_cfg = EnterpriseSyncConfig {
                enterprise_id,
                hub_url,
                hub_instance_token: config.space_env.hub_instance_token.clone(),
                instance_id: config.instance_id.clone(),
                owner_user_id: config.enterprise_owner_user_id.clone(),
            };
            if let Err(err) = enforce_startup_ownership_reconciliation_fail_closed(
                &pool,
                &sync_cfg,
                &enterprise_policy,
                3,
                Duration::from_millis(250),
            )
            .await
            {
                error!(
                    error = %err,
                    "Startup enterprise ownership reconciliation failed (Fail-Closed): policyState=paused_unverified and background worker consumption blocked until authority is verified"
                );
            }
            // Synchronously fetch initial effective policy snapshot before opening HTTP/worker loops
            // so enterprise instances do not start with a Fail-Open policy window.
            if let Err(err) = sync_enterprise_effective_policy(&sync_cfg, &enterprise_policy).await
            {
                warn!(
                    error = %err,
                    "Initial enterprise effective policy sync failed; periodic worker poll will retry"
                );
            }
            let catalog_cfg = sync_cfg.clone();
            tokio::spawn(async move {
                sync_builtin_plugin_catalog_best_effort(&catalog_cfg).await;
            });
        } else {
            enterprise_policy.mark_ownership_unverified();
            error!(
                "Enterprise mode missing hub_url or enterprise_id: entering Fail-Closed paused_unverified state and blocking background consumption"
            );
        }
    }

    // Start worker sub-role, Spec 005/006/007 handlers, Outcome scheduler, billing watchdog, and background shell monitor when role is `all` or `worker`
    let mut watchdog_task = None;
    let mut bg_shell_monitor_task = None;
    let (worker_handle, outcome_scheduler_handle) =
        if matches!(role, DaemonRole::All | DaemonRole::Worker) {
            let apns = load_apns_client(&pool, &config.auth_secret).await;
            let fcm = load_fcm_client();
            let wakeup_cb = Arc::clone(&wakeup_cb_shared);
            let enterprise_usage_flush_interval =
                std::env::var("BOTSEAT_ENTERPRISE_USAGE_FLUSH_MS")
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|ms| Duration::from_millis(ms.clamp(200, 60_000)))
                    .unwrap_or_else(|| Duration::from_secs(5));
            let worker_cfg = WorkerConfig {
                hub_url: if config.is_enterprise() {
                    config.space_env.hub_url.clone()
                } else {
                    None
                },
                hub_instance_token: if config.is_enterprise() {
                    config.space_env.hub_instance_token.clone()
                } else {
                    None
                },
                enterprise_id: if config.is_enterprise() {
                    config.space_env.enterprise_id.clone()
                } else {
                    None
                },
                instance_id: config.instance_id.clone(),
                enterprise_owner_user_id: config.enterprise_owner_user_id.clone(),
                enterprise_usage_flush_interval,
                auth_secret: config.auth_secret.clone(),
                asset_root: Some(config.asset_root.clone()),
                plugin_media_root: Some(config.plugin_media_root.clone()),
                workspace_root: Some(config.workspace_root.clone()),
                workspace_exclude_dirs: vec![
                    config.plugin_state_root.clone(),
                    config.voice_models_dir.clone(),
                    config.voice_runtime_dir.clone(),
                ],
                ..WorkerConfig::default()
            };
            let worker_id = worker_cfg.worker_id.clone();
            let bot_wake_concurrency = worker_cfg.bot_wake_concurrency.max(4);
            let mut runtime = WorkerRuntime::new(
                pool.clone(),
                worker_cfg,
                apns,
                fcm,
                Some(Arc::clone(&wakeup_cb)),
            );
            runtime.set_enterprise_policy(Arc::clone(&enterprise_policy));
            runtime.set_enterprise_plugin_policy(Arc::clone(&enterprise_plugin_policy_svc));
            // Register Spec 005 queue handlers (`BotProvision`, `Automation`, plus `DaemonBotRunExecutor`)
            botseat_worker::spec005::register_spec005_handlers(
                &mut runtime,
                pool.clone(),
                worker_id.clone(),
                hooks.bot_run_executor.clone(),
            );
            // Wire `Automation` handler & runtime routine pass with enterprise policy & project schedule bridge
            runtime.set_project_schedule_bridge(Arc::new(
                botseat_worker::spec005::routines::HttpProjectScheduleBridge::new(
                    internal_server_url.clone(),
                    config.control_token.clone(),
                ),
            ));
            let mut automation_handler =
                botseat_worker::spec005::routines::AutomationQueueHandler::new(
                    pool.clone(),
                    hooks.bot_run_executor.clone(),
                )
                .with_enterprise_policy(Arc::clone(&enterprise_policy))
                .with_internal_callback_target(
                    internal_server_url.clone(),
                    config.control_token.clone(),
                );
            if config.is_enterprise()
                && let (Some(hub_url), Some(ent_id)) = (
                    config.space_env.hub_url.clone(),
                    config.space_env.enterprise_id.clone(),
                )
            {
                automation_handler = automation_handler.with_enterprise_sync_config(
                    botseat_worker::EnterpriseSyncConfig {
                        hub_url,
                        hub_instance_token: config.space_env.hub_instance_token.clone(),
                        enterprise_id: ent_id,
                        instance_id: config.instance_id.clone(),
                        owner_user_id: config.enterprise_owner_user_id.clone(),
                    },
                );
            }
            runtime.register_handler(JobQueueName::Automation, 2, Arc::new(automation_handler));
            // Multiplex `JobQueueName::BotWake` across Spec 005 & Spec 007 without mutual overwrite
            let group_voice_notifier = Arc::new(
                botseat_worker::voice::HttpGroupVoiceSettlementNotifier::new(
                    internal_server_url.clone(),
                    config.control_token.clone(),
                ),
            );
            let single_voice_notifier =
                Arc::new(botseat_worker::voice::HttpVoiceReplyReadyNotifier::new(
                    internal_server_url.clone(),
                    config.control_token.clone(),
                ));
            let external_outbound_transport = Arc::new(
                botseat_worker::plugins::LiveConnectorOutboundTransport::new(
                    pool.clone(),
                    config.auth_secret.clone(),
                )
                .with_allow_stdio(!config.is_enterprise()),
            );
            let spec005_wake = Arc::new(
                botseat_worker::spec005::relay::BotWakeQueueHandler::new(
                    pool.clone(),
                    worker_id.clone(),
                    hooks.bot_run_executor.clone(),
                )
                .with_voice_settlement_notifier(group_voice_notifier)
                .with_voice_reply_notifier(single_voice_notifier)
                .with_voice_callback_target(
                    internal_server_url.clone(),
                    config.control_token.clone(),
                )
                .with_external_outbound_transport(external_outbound_transport),
            );
            let spec007_turn = Arc::new(
                AgentTurnJobHandler::new(
                    pool.clone(),
                    config.auth_secret.clone(),
                    config.space_env.sandbox_provider,
                    Arc::clone(&sandbox_registry),
                    Arc::clone(&home_store),
                    config.asset_root.join("workspace-staging"),
                    Arc::clone(&billing_watchdog),
                )
                .with_model_runtime(Arc::clone(&model_runtime))
                .with_web_search_provider(Arc::clone(&web_search_provider))
                .with_plugin_policy_hook(Arc::clone(&plugin_policy_hook))
                .with_wakeup(Arc::clone(&wakeup_cb))
                .with_voice_callback_target(
                    internal_server_url.clone(),
                    config.control_token.clone(),
                ),
            );
            runtime.register_handler(
                JobQueueName::BotWake,
                bot_wake_concurrency,
                Arc::new(BotWakeMultiplexHandler::new(spec005_wake, spec007_turn)),
            );
            // Register Spec 006 `outcome` queue handler wired to production `DaemonOutcomeTurnExecutor`
            runtime.register_handler(
                JobQueueName::Outcome,
                5,
                Arc::new(
                    OutcomeQueueHandler::new(
                        pool.clone(),
                        worker_id,
                        config.asset_root.clone(),
                        Some(Arc::clone(&wakeup_cb)),
                    )
                    .with_executor(Arc::clone(&daemon_outcome_executor)),
                ),
            );
            watchdog_task =
                Some(Arc::clone(&billing_watchdog).spawn(Duration::from_secs(30), cancel.clone()));
            bg_shell_monitor_task = Some(
                Arc::new(BackgroundShellMonitor::new(
                    pool.clone(),
                    config.auth_secret.clone(),
                    config.space_env.sandbox_provider,
                    Arc::clone(&sandbox_registry),
                    Some(Arc::clone(&wakeup_cb)),
                ))
                .spawn(Duration::from_millis(1500), cancel.clone()),
            );
            let worker = Arc::new(runtime);
            if let Err(e) = worker.run_startup_recovery().await {
                warn!(error = %e, "Startup recovery encountered an error; continuing");
            }
            let sched_handle = spawn_outcome_scheduler(
                pool.clone(),
                config.asset_root.clone(),
                Duration::from_secs(5),
                cancel.clone(),
                Some(wakeup_cb),
            );
            (Some(worker.start(cancel.clone())), Some(sched_handle))
        } else {
            (None, None)
        };

    // Start server sub-role when role is `all` or `server`
    let pg_listener_handle = if matches!(role, DaemonRole::All | DaemonRole::Server) {
        Some(wakeup.spawn_pg_listener(pool.clone(), cancel.clone()))
    } else {
        None
    };

    let mut voice_service_for_shutdown: Option<Arc<botseat_server::voice::VoiceService>> = None;
    if matches!(role, DaemonRole::All | DaemonRole::Server) {
        let addr_str = format!("{}:{}", config.host, config.port);
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|e| format!("Invalid bind address '{addr_str}': {e}"))?;
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| format!("Failed to bind HTTP server on {addr}: {e}"))?;
        info!(%addr, "HTTP/SSE server listening");

        let mut state = AppState::new(pool.clone(), config, Arc::clone(&wakeup), cancel.clone())
            .with_connector_supervisor(Arc::clone(&connector_supervisor))
            .with_enterprise_policy(Arc::clone(&enterprise_policy))
            .with_enterprise_plugin_policy_service(Arc::clone(&enterprise_plugin_policy_svc));
        voice_service_for_shutdown = Some(Arc::clone(&state.voice));
        state.outcome_briefs = outcome_briefs;
        if let Some(lease_provider) = pi_bridge_lease_provider {
            state = state.with_pi_bridge_lease_provider(lease_provider);
        }
        if let Some(gateway) = hooks.llm_gateway {
            state = state.with_llm_gateway(gateway);
        }
        if let Some(driver) = hooks.sandbox_driver {
            state = state.with_sandbox_driver(driver);
        }
        let app = build_app(state);
        let service = ServiceExt::<Request>::into_make_service_with_connect_info::<SocketAddr>(app);

        let shutdown_tok = cancel.clone();
        axum::serve(listener, service)
            .with_graceful_shutdown(async move {
                shutdown_tok.cancelled().await;
            })
            .await
            .map_err(|e| format!("HTTP server error: {e}"))?;
        info!("HTTP server stopped accepting new connections");
    } else {
        // Worker-only mode waits until shutdown signal
        cancel.cancelled().await;
    }

    // Drain in-flight worker jobs (up to 30s budget)
    if let Some(handle) = worker_handle {
        let drained = handle.wait_drained(Duration::from_secs(30)).await;
        info!(drained, "Worker runtime drain finished");
    }
    if let Some(sched_task) = outcome_scheduler_handle {
        let _ = tokio::time::timeout(Duration::from_secs(3), sched_task).await;
    }
    if let Some(wd_task) = watchdog_task {
        let _ = tokio::time::timeout(Duration::from_secs(3), wd_task).await;
    }
    if let Some(bg_task) = bg_shell_monitor_task {
        let _ = tokio::time::timeout(Duration::from_secs(3), bg_task).await;
    }

    // Gracefully stop all supervised persistent connectors while preserving `supervisor.json`
    // so the next container startup resumes WhatsApp background sync without re-linking.
    connector_supervisor.stop_all().await;

    // Synchronously shut down dynamic `voice-local` runtime (if lazily started in personal mode)
    if let Some(voice_svc) = voice_service_for_shutdown {
        voice_svc.shutdown().await;
    }

    // Synchronously shut down `pi-model-bridge` (if lazily started in personal mode)
    pi_bridge.shutdown().await;
    if let Some(bridge_task) = pi_bridge_task {
        let _ = tokio::time::timeout(Duration::from_secs(3), bridge_task).await;
    }

    if let Some(listener_task) = pg_listener_handle {
        let _ = tokio::time::timeout(Duration::from_secs(3), listener_task).await;
    }

    pool.close().await;
    info!("botseat-daemon shutdown complete");
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();

        match (sigterm.as_mut(), sigint.as_mut()) {
            (Some(t), Some(i)) => {
                tokio::select! {
                    _ = t.recv() => {}
                    _ = i.recv() => {}
                }
            }
            (Some(t), None) => {
                let _ = t.recv().await;
            }
            (None, Some(i)) => {
                let _ = i.recv().await;
            }
            (None, None) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn load_apns_client(pool: &sqlx::PgPool, auth_secret: &[u8]) -> Option<Arc<ApnsClient>> {
    let repo = IdentityRepo::new(pool.clone());
    let setting = repo.get_setting(SettingsNamespace::Apns).await.ok()??;
    let key_id = setting.value.get("keyId")?.as_str()?;
    let team_id = setting.value.get("teamId")?.as_str()?;
    let topic = setting.value.get("topic")?.as_str()?;
    let enc_b64 = setting.value.get("privateKeyEnc")?.as_str()?;
    let enc_bytes = STANDARD.decode(enc_b64.as_bytes()).ok()?;
    let plain = decrypt_secret(auth_secret, &enc_bytes).ok()?;
    let pem = String::from_utf8(plain).ok()?;
    ApnsClient::new(ApnsConfig::new(key_id, team_id, topic, pem))
        .ok()
        .map(Arc::new)
}

fn load_fcm_client() -> Option<Arc<FcmClient>> {
    let project_id = std::env::var("BOTSEAT_FCM_PROJECT_ID").ok()?;
    let client_email = std::env::var("BOTSEAT_FCM_CLIENT_EMAIL").ok()?;
    let private_key_pem = std::env::var("BOTSEAT_FCM_PRIVATE_KEY_PEM").ok()?;
    FcmClient::new(FcmConfig::new(project_id, client_email, private_key_pem))
        .ok()
        .map(Arc::new)
}
