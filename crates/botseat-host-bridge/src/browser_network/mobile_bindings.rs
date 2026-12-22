//! Mobile lifecycle bindings (`Spec 014` Flutter + Rust Core) for Android Foreground Service
//! and iOS Active Scene foreground browser network sharing (`FP-092`).
//!
//! Strictly enforces that backgrounding an iOS scene, stopping the Android foreground service,
//! or switching network path immediately fences & cancels the active egress session and NEVER
//! fabricates a `ready` lease while backgrounded.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileSharingState {
    Stopped,
    ActiveForeground,
    SuspendedBackground,
}

#[derive(Debug)]
struct MobileInner {
    state: MobileSharingState,
    active_cancel: Option<CancellationToken>,
}

/// FFI-ready lifecycle coordinator for Android Foreground Service & iOS Active Scene.
pub struct MobileNetworkLifecycle {
    inner: Mutex<MobileInner>,
}

impl Default for MobileNetworkLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl MobileNetworkLifecycle {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(MobileInner {
                state: MobileSharingState::Stopped,
                active_cancel: None,
            }),
        }
    }

    pub fn state(&self) -> MobileSharingState {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).state
    }

    pub fn may_publish_lease(&self) -> bool {
        self.state() == MobileSharingState::ActiveForeground
    }

    /// Called when Android Foreground Service starts or iOS enters Active Scene with sharing enabled.
    /// Returns a fresh `CancellationToken` bound to the new foreground sharing session.
    pub fn on_foreground_active(&self) -> CancellationToken {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = g.active_cancel.take() {
            old.cancel();
        }
        let tok = CancellationToken::new();
        g.state = MobileSharingState::ActiveForeground;
        g.active_cancel = Some(tok.clone());
        tok
    }

    /// Called when iOS Active Scene leaves foreground or Android Foreground Service pauses/stops.
    /// Immediately cancels the active session so no fake `ready` lease or stale TCP stream lingers.
    pub fn on_background_or_service_stopped(&self, stopped: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = g.active_cancel.take() {
            old.cancel();
        }
        g.state = if stopped {
            MobileSharingState::Stopped
        } else {
            MobileSharingState::SuspendedBackground
        };
    }

    /// Called on Android `ConnectivityManager.NetworkCallback` or iOS `NWPathMonitor` path change.
    /// Cancels current tunnel immediately and returns a replacement token if still foreground-active.
    pub fn on_network_path_changed(&self) -> Option<CancellationToken> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = g.active_cancel.take() {
            old.cancel();
        }
        if g.state == MobileSharingState::ActiveForeground {
            let tok = CancellationToken::new();
            g.active_cancel = Some(tok.clone());
            Some(tok)
        } else {
            None
        }
    }
}
