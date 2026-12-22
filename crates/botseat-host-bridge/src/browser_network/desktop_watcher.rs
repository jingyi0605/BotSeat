//! Desktop network interface fingerprint watcher (5-second poll) and system sleep/resume
//! invalidation hook (`FP-092`).

use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Compute a deterministic SHA-256 fingerprint of non-loopback interface addresses.
pub fn compute_interface_fingerprint(non_loopback_addrs: &[String]) -> String {
    let mut sorted = non_loopback_addrs.to_vec();
    sorted.sort();
    sorted.dedup();
    hex::encode(Sha256::digest(sorted.join("|").as_bytes()))
}

/// Watches for OS network interface topology changes (5s interval) or power suspend events,
/// cancelling the current browser network session so stale sockets are fenced immediately.
pub struct DesktopNetworkWatcher {
    poll_interval: Duration,
    suspend_notify: Arc<Notify>,
}

impl Default for DesktopNetworkWatcher {
    fn default() -> Self {
        Self::new(Duration::from_secs(5))
    }
}

impl DesktopNetworkWatcher {
    pub fn new(poll_interval: Duration) -> Self {
        Self {
            poll_interval,
            suspend_notify: Arc::new(Notify::new()),
        }
    }

    /// Trigger immediate invalidation when the OS enters sleep/suspend.
    pub fn notify_system_suspend(&self) {
        self.suspend_notify.notify_waiters();
    }

    /// Poll `snapshot_fn` every `poll_interval` and invoke `on_change` (cancelling active session)
    /// whenever the non-loopback network fingerprint changes or system suspend occurs.
    pub async fn watch<F>(&self, mut snapshot_fn: F, session_cancel: CancellationToken)
    where
        F: FnMut() -> Vec<String>,
    {
        let baseline = compute_interface_fingerprint(&snapshot_fn());
        let mut ticker = tokio::time::interval(self.poll_interval);
        ticker.tick().await;

        loop {
            tokio::select! {
                biased;
                _ = session_cancel.cancelled() => break,
                _ = self.suspend_notify.notified() => {
                    session_cancel.cancel();
                    break;
                }
                _ = ticker.tick() => {
                    let next = compute_interface_fingerprint(&snapshot_fn());
                    if next != baseline {
                        session_cancel.cancel();
                        break;
                    }
                }
            }
        }
    }
}
