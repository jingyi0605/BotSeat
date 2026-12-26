//! Server-side host bridge, outbound machine relay, `HostMachineGrant` governance & cascade
//! revocation, `botseat-browser-network.v1` WS binary mux service, zero-disk memory
//! `ScreenFrameStreamService`, and `FP-098` host Shell/file-transfer coordination (`Spec 013`).

pub mod browser_network_service;
pub mod grants;
pub mod host_jobs;
pub mod messages_send;
pub mod relay;
pub mod routes;
pub mod screen_stream;

use std::sync::Arc;

use tokio::sync::broadcast;
use uuid::Uuid;

pub use browser_network_service::BrowserNetworkService;
pub use grants::{GrantAuthRequest, HostMachineGrantService};
pub use host_jobs::HostJobsAndTransferTracker;
pub use relay::{MachineRelay, RelayForwardRequest, RelayForwardResponse};
pub use routes::router;
pub use screen_stream::{HostScreenLatestFrame, ScreenFrameStreamService};

/// Unified server-side state for all Spec 013 host bridge subsystems, embedded in `AppState`.
pub struct HostBridgeState {
    pub relay: Arc<MachineRelay>,
    pub browser_network: Arc<BrowserNetworkService>,
    pub screen_stream: Arc<ScreenFrameStreamService>,
    pub host_jobs: Arc<HostJobsAndTransferTracker>,
    revocation_tx: broadcast::Sender<(Uuid, String)>,
}

impl Default for HostBridgeState {
    fn default() -> Self {
        Self::new()
    }
}

impl HostBridgeState {
    pub fn new() -> Self {
        let (revocation_tx, _) = broadcast::channel(64);
        Self {
            relay: Arc::new(MachineRelay::new()),
            browser_network: Arc::new(BrowserNetworkService::new()),
            screen_stream: Arc::new(ScreenFrameStreamService::new()),
            host_jobs: Arc::new(HostJobsAndTransferTracker::new()),
            revocation_tx,
        }
    }

    /// Subscribe to real-time host machine screen/grant revocation notifications `(machine_id, reason)`.
    pub fn subscribe_revocations(&self) -> broadcast::Receiver<(Uuid, String)> {
        self.revocation_tx.subscribe()
    }

    /// Notify active subscribers (e.g. live voice screen-control sessions) that screen control
    /// on `machine_id` was revoked or switched off.
    pub fn notify_screen_revoked(&self, machine_id: Uuid, reason: &str) {
        let _ = self.revocation_tx.send((machine_id, reason.to_owned()));
    }

    /// Second-level cascading revocation across ALL active channels for a host machine:
    /// 1. Disconnect outbound `MachineRelay` & fail in-flight requests (`409 machine_disconnected`)
    /// 2. Revoke browser network provider WS & trigger failover + epoch fence
    /// 3. Clear memory screen frame cache & close publisher + viewer WS streams
    /// 4. Abort active `FP-098` host Shell jobs & in-flight 256 MiB file transfers (cleaning temp files)
    /// 5. Broadcast revocation to active voice screen-control sessions (`Spec 009` <-> `Spec 013`)
    pub async fn cascade_revoke_machine(&self, machine_id: Uuid, reason: &str) {
        self.notify_screen_revoked(machine_id, reason);
        self.host_jobs
            .abort_all_for_machine(machine_id, &self.relay)
            .await;
        self.relay.disconnect(machine_id).await;
        self.browser_network.revoke_machine(machine_id).await;
        self.screen_stream.revoke_machine(machine_id, reason).await;
    }

    pub async fn cascade_revoke_machines(&self, machine_ids: &[Uuid], reason: &str) {
        for &mid in machine_ids {
            self.cascade_revoke_machine(mid, reason).await;
        }
    }
}
