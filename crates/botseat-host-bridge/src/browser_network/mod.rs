//! Shared cross-platform browser network egress provider engine (`FP-092`)
//! used by both Desktop (macOS/Windows/Linux) and Mobile (Android FGS / iOS Active Scene).

pub mod consent_store;
pub mod desktop_watcher;
pub mod mobile_bindings;
pub mod mux;
pub mod provider_engine;

pub use consent_store::NetworkConsentStore;
pub use desktop_watcher::{DesktopNetworkWatcher, compute_interface_fingerprint};
pub use mobile_bindings::{MobileNetworkLifecycle, MobileSharingState};
pub use mux::{MuxStreamState, MuxStreamTable};
pub use provider_engine::{
    BrowserNetworkProviderConfig, BrowserNetworkProviderEngine, DnsResolver, NetworkSharingStatus,
    PublicOnlyTcpDialer, SystemDnsResolver, TcpDialer,
};
