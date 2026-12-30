//! BotSeat HTTP/SSE/WS API server (`Spec 004` — `FP-018` .. `FP-025`).

pub mod activity;
pub mod assets;
pub mod auth;
pub mod auth_request;
pub mod bootstrap;
pub mod computer_client;
pub mod config;
pub mod enterprise;
pub mod error;
pub mod events;
pub mod health;
pub mod host_bridge;
pub mod host_telemetry;
pub mod html_shell;
pub mod library;
pub mod middleware;
pub mod model_gateway;
pub mod notifications;
pub mod outcome;
pub mod plugins;
pub mod profile;
pub mod router;
pub mod runtime_ports;
pub mod screen_vnc;
pub mod search;
pub mod settings;
pub mod spec005;
pub mod spec007;
pub mod spec023;
pub mod state;
pub mod stop;
pub mod storage;
pub mod version;
pub mod voice;
pub mod web_static;

pub use botseat_core;
pub use botseat_db;

pub use activity::{
    DefaultPanelApprovalPorts, PanelApprovalAction, PanelApprovalDecisionResponse,
    PanelApprovalPorts,
};
pub use assets::AssetStore;
pub use auth::AuthContext;
pub use auth::credentials::{
    OwnerCredentialsInput, OwnerCredentialsOperation, OwnerCredentialsOutput,
    execute_owner_credentials,
};
pub use computer_client::{ComputerClient, HttpComputerClient, TurnCancelOutcome};
pub use config::{AccessMode, ServerConfig};
pub use enterprise::EnterpriseState;
pub use error::{ApiError, ApiResult};
pub use events::EventWakeupHub;
pub use model_gateway::{ModelGatewayState, WorkerLlmGateway};
pub use plugins::PluginServerState;
pub use router::{build_api_router, build_app};
pub use runtime_ports::{LlmGateway, SandboxDriver};
pub use spec007::execution_environment::{
    ensure_default_computer_seeded, ensure_default_computer_seeded_for_personal_owner,
};
pub use state::AppState;
