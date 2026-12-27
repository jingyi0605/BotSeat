//! Shared Axum application state for `botseat-server`.

use std::sync::Arc;

use botseat_core::EnterprisePluginPolicyHook;
use botseat_core::enterprise::EnterpriseRuntimePolicy;
use botseat_messaging::PiBridgeLeaseProvider;
use botseat_plugins::{
    DingTalkRuntime, EnterprisePluginPolicyService, HubEnterprisePluginPolicyHook,
    PersistentConnectorSupervisor,
};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::activity::{DefaultPanelApprovalPorts, PanelApprovalPorts};
use crate::assets::AssetStore;
use crate::auth::hub_proxy::{HubPublicKeyCache, ShadowSessionCache};
use crate::auth::origin::LoginRateLimiter;
use crate::auth::session::LiveSessionRegistry;
use crate::bootstrap::BootstrapSingleFlight;
use crate::computer_client::{ComputerClient, HttpComputerClient};
use crate::config::ServerConfig;
use crate::enterprise::EnterpriseState;
use crate::events::EventWakeupHub;
use crate::health::HealthProbeService;
use crate::host_bridge::HostBridgeState;
use crate::model_gateway::{ModelGatewayState, WorkerLlmGateway};
use crate::plugins::PluginServerState;
use crate::runtime_ports::{LlmGateway, SandboxDriver};
use crate::screen_vnc::ScreenVncProxy;
use crate::spec005::Spec005State;
use crate::spec007::acp_admission::AcpAdmissionService;
use crate::version::UpdateOrchestrationState;
use crate::voice::VoiceService;

/// Cloneable shared server state passed to all Axum routes and middleware.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<ServerConfig>,
    pub wakeup: Arc<EventWakeupHub>,
    pub health: Arc<HealthProbeService>,
    pub(crate) setup_codes: Arc<crate::auth::setup::SetupCodes>,
    pub login_rate_limiter: Arc<LoginRateLimiter>,
    pub hub_key_cache: Arc<HubPublicKeyCache>,
    pub shadow_sessions: Arc<ShadowSessionCache>,
    pub live_sessions: Arc<LiveSessionRegistry>,
    pub bootstrap_flight: Arc<BootstrapSingleFlight>,
    pub update_state: Arc<UpdateOrchestrationState>,
    pub assets: Arc<AssetStore>,
    pub computer: Arc<dyn ComputerClient>,
    pub approval_ports: Arc<dyn PanelApprovalPorts>,
    pub model_gateway: ModelGatewayState,
    pub enterprise: EnterpriseState,
    pub enterprise_policy: Arc<EnterpriseRuntimePolicy>,
    pub outcome_briefs: Arc<crate::outcome::brief::OutcomeBriefService>,
    pub llm_gateway: Option<Arc<dyn LlmGateway>>,
    pub sandbox_driver: Option<Arc<dyn SandboxDriver>>,
    pub spec005: Arc<Spec005State>,
    pub plugins: Arc<PluginServerState>,
    pub connector_supervisor: Arc<PersistentConnectorSupervisor>,
    pub dingtalk_runtime: Arc<DingTalkRuntime>,
    pub vnc_proxy: Arc<ScreenVncProxy>,
    pub acp_admission: Arc<AcpAdmissionService>,
    pub host_bridge: Arc<HostBridgeState>,
    pub voice: Arc<VoiceService>,
    pub shutdown: CancellationToken,
}

impl AppState {
    pub fn new(
        pool: PgPool,
        config: ServerConfig,
        wakeup: Arc<EventWakeupHub>,
        shutdown: CancellationToken,
    ) -> Self {
        let computer: Arc<dyn ComputerClient> = Arc::new(HttpComputerClient::new(
            config.computer_control_token.clone(),
        ));
        let vnc_proxy = Arc::new(ScreenVncProxy::new_with_pool(
            config.computer_control_token.clone(),
            pool.clone(),
        ));
        let assets = Arc::new(AssetStore::new(config.asset_root.clone()));
        let connector_supervisor = Arc::new(
            PersistentConnectorSupervisor::new(
                config.plugin_state_root.clone(),
                config.plugin_media_root.clone(),
            )
            .unwrap_or_else(|err| {
                tracing::warn!(error = %err, "Falling back to temp plugin-state dir for supervisor");
                let fallback = std::env::temp_dir().join("botseat-plugin-state");
                let fallback_media = std::env::temp_dir().join("botseat-plugin-media");
                PersistentConnectorSupervisor::new(fallback, fallback_media)
                    .expect("temp connector supervisor")
            }),
        );
        let dingtalk_dir = std::env::var("BOTSEAT_DWS_STATE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let data_parent = config
                    .asset_root
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("/data"));
                data_parent.join("plugin-state").join("dingtalk-workspace")
            });
        let resolved_dt_dir = if std::fs::create_dir_all(&dingtalk_dir).is_ok() {
            dingtalk_dir
        } else {
            let fallback = std::env::temp_dir().join("botseat-dingtalk-workspace");
            let _ = std::fs::create_dir_all(&fallback);
            fallback
        };
        let dingtalk_runtime = Arc::new(DingTalkRuntime::new(resolved_dt_dir));
        let config = Arc::new(config);
        let enterprise_policy = Arc::new(EnterpriseRuntimePolicy::new(
            config.effective_policy_state(),
            config.extra_mandatory_client_capabilities.clone(),
            !config.is_enterprise(),
        ));
        let model_gateway = ModelGatewayState::for_space(config.is_enterprise(), None);
        let default_llm_gateway: Arc<dyn LlmGateway> = Arc::new(WorkerLlmGateway::new(
            pool.clone(),
            Arc::clone(&config),
            Arc::clone(&model_gateway.hub_client),
        ));
        let enterprise = EnterpriseState::new();
        let default_plugin_policy_hook: Arc<dyn EnterprisePluginPolicyHook> =
            Arc::new(HubEnterprisePluginPolicyHook::new(
                Arc::clone(&enterprise.plugin_policy),
                config.plugin_hub_config(),
            ));
        let host_bridge = Arc::new(HostBridgeState::new());
        let voice = Arc::new(VoiceService::with_host_bridge(
            pool.clone(),
            Arc::clone(&config),
            Arc::clone(&model_gateway.hub_client),
            Arc::clone(&host_bridge),
        ));
        voice.spawn_expiry_sweeper(shutdown.clone());
        let update_state = Arc::new(UpdateOrchestrationState::with_state_dir(
            config.update_state_dir.clone(),
        ));
        Self {
            pool,
            config,
            wakeup,
            health: Arc::new(HealthProbeService::new()),
            setup_codes: Arc::default(),
            login_rate_limiter: Arc::new(LoginRateLimiter::new()),
            hub_key_cache: Arc::new(HubPublicKeyCache::new()),
            shadow_sessions: Arc::new(ShadowSessionCache::new()),
            live_sessions: Arc::new(LiveSessionRegistry::new()),
            bootstrap_flight: Arc::new(BootstrapSingleFlight::new()),
            update_state,
            assets,
            computer,
            approval_ports: Arc::new(DefaultPanelApprovalPorts),
            model_gateway,
            enterprise,
            enterprise_policy,
            outcome_briefs: Arc::default(),
            llm_gateway: Some(default_llm_gateway),
            sandbox_driver: None,
            spec005: Arc::new(Spec005State::new()),
            plugins: Arc::new(PluginServerState::with_policy_hook(
                default_plugin_policy_hook,
            )),
            connector_supervisor,
            dingtalk_runtime,
            vnc_proxy,
            acp_admission: Arc::new(AcpAdmissionService::new()),
            host_bridge,
            voice,
            shutdown,
        }
    }

    pub fn with_voice_service(mut self, voice: Arc<VoiceService>) -> Self {
        self.voice = voice;
        self
    }

    pub fn with_connector_supervisor(
        mut self,
        supervisor: Arc<PersistentConnectorSupervisor>,
    ) -> Self {
        self.connector_supervisor = supervisor;
        self
    }

    pub fn with_vnc_proxy(mut self, proxy: Arc<ScreenVncProxy>) -> Self {
        self.vnc_proxy = proxy;
        self
    }

    pub fn with_computer_client(mut self, client: Arc<dyn ComputerClient>) -> Self {
        self.computer = client;
        self
    }

    pub fn with_approval_ports(mut self, ports: Arc<dyn PanelApprovalPorts>) -> Self {
        self.approval_ports = ports;
        self
    }

    pub fn with_llm_gateway(mut self, gateway: Arc<dyn LlmGateway>) -> Self {
        self.llm_gateway = Some(gateway);
        self
    }

    /// Inject the lazy `PiModelBridgeSupervisor` lease provider into `ModelGatewayState`.
    /// Strictly ignored in enterprise space (0 `pi-model-bridge` processes).
    pub fn with_pi_bridge_lease_provider(
        mut self,
        provider: Arc<dyn PiBridgeLeaseProvider>,
    ) -> Self {
        self.model_gateway = self.model_gateway.with_pi_bridge_lease_provider(
            self.config.is_enterprise(),
            self.config.pi_bridge_socket_path.clone(),
            provider,
        );
        self
    }

    pub fn with_sandbox_driver(mut self, driver: Arc<dyn SandboxDriver>) -> Self {
        self.sandbox_driver = Some(driver);
        self
    }

    pub fn with_enterprise_policy(mut self, policy: Arc<EnterpriseRuntimePolicy>) -> Self {
        self.enterprise_policy = policy;
        self
    }

    pub fn with_plugin_policy_hook(mut self, hook: Arc<dyn EnterprisePluginPolicyHook>) -> Self {
        self.plugins = Arc::new(PluginServerState::with_policy_hook(hook));
        self
    }

    /// Share a single `EnterprisePluginPolicyService` across `AppState.enterprise.plugin_policy`
    /// and `AppState.plugins.policy_hook` (also shared with `WorkerRuntime` / `DbPluginToolBridge`).
    pub fn with_enterprise_plugin_policy_service(
        mut self,
        svc: Arc<EnterprisePluginPolicyService>,
    ) -> Self {
        self.enterprise.plugin_policy = Arc::clone(&svc);
        let hook: Arc<dyn EnterprisePluginPolicyHook> = Arc::new(
            HubEnterprisePluginPolicyHook::new(svc, self.config.plugin_hub_config()),
        );
        self.plugins = Arc::new(PluginServerState::with_policy_hook(hook));
        self
    }

    pub async fn current_update_channel(&self) -> String {
        self.update_state
            .effective_channel(&self.config.default_update_channel)
            .await
    }
}
