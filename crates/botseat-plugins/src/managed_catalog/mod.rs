//! Dual-track Managed Connector Catalogs (`FP-075`, Requirement 9.1):
//! - Pipedream Connect (pure Rust REST catalog/OAuth + Remote HTTP MCP v3 — zero Node SDK)
//! - Composio (personal Connect MCP + deployment-level `COMPOSIO_API_KEY` REST catalog).

pub mod composio;
pub mod pipedream;

pub use composio::{
    COMPOSIO_DEFAULT_API_BASE, COMPOSIO_PERSONAL_MCP_URL, ComposioAppInfo, ComposioConfig,
    ComposioConnector, ComposioMode,
};
pub use pipedream::{
    PIPEDREAM_DEFAULT_API_BASE, PIPEDREAM_DEFAULT_MCP_URL, PipedreamAccount, PipedreamAppInfo,
    PipedreamConfig, PipedreamConnectToken, PipedreamConnector,
};
