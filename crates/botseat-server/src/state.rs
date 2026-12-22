//! Shared Axum application state for `botseat-server`.

use std::sync::Arc;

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
use crate::events::EventWakeupHub;
use crate::health::HealthProbeService;
use crate::runtime_ports::{LlmGateway, SandboxDriver};
use crate::spec005::Spec005State;
use crate::version::UpdateOrchestrationState;

/// Cloneable shared server state passed to all Axum routes and middleware.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<ServerConfig>,
    pub wakeup: Arc<EventWakeupHub>,
    pub health: Arc<HealthProbeService>,
    pub login_rate_limiter: Arc<LoginRateLimiter>,
    pub hub_key_cache: Arc<HubPublicKeyCache>,
    pub shadow_sessions: Arc<ShadowSessionCache>,
    pub live_sessions: Arc<LiveSessionRegistry>,
    pub bootstrap_flight: Arc<BootstrapSingleFlight>,
    pub update_state: Arc<UpdateOrchestrationState>,
    pub assets: Arc<AssetStore>,
    pub computer: Arc<dyn ComputerClient>,
    pub approval_ports: Arc<dyn PanelApprovalPorts>,
    pub llm_gateway: Option<Arc<dyn LlmGateway>>,
    pub sandbox_driver: Option<Arc<dyn SandboxDriver>>,
    pub spec005: Arc<Spec005State>,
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
        let assets = Arc::new(AssetStore::new(config.asset_root.clone()));
        Self {
            pool,
            config: Arc::new(config),
            wakeup,
            health: Arc::new(HealthProbeService::new()),
            login_rate_limiter: Arc::new(LoginRateLimiter::new()),
            hub_key_cache: Arc::new(HubPublicKeyCache::new()),
            shadow_sessions: Arc::new(ShadowSessionCache::new()),
            live_sessions: Arc::new(LiveSessionRegistry::new()),
            bootstrap_flight: Arc::new(BootstrapSingleFlight::new()),
            update_state: Arc::new(UpdateOrchestrationState::new()),
            assets,
            computer,
            approval_ports: Arc::new(DefaultPanelApprovalPorts),
            llm_gateway: None,
            sandbox_driver: None,
            spec005: Arc::new(Spec005State::new()),
            shutdown,
        }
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

    pub fn with_sandbox_driver(mut self, driver: Arc<dyn SandboxDriver>) -> Self {
        self.sandbox_driver = Some(driver);
        self
    }

    pub async fn current_update_channel(&self) -> String {
        self.update_state
            .effective_channel(&self.config.default_update_channel)
            .await
    }
}
