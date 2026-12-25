//! Real availability probe for the host's native OS sandbox primitives (`Spec 007.2`).

use serde::{Deserialize, Serialize};

/// Diagnostic report describing whether the current host supports OS-native process sandboxing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsSandboxProbeReport {
    pub platform: String,
    pub available: bool,
    pub backend_name: String,
    pub network_enforcement: String,
    pub detail: String,
}

/// Probe native OS sandbox readiness on the current host.
pub fn probe_os_sandbox() -> OsSandboxProbeReport {
    #[cfg(target_os = "macos")]
    {
        crate::platform::macos::probe()
    }
    #[cfg(target_os = "linux")]
    {
        crate::platform::linux::probe()
    }
    #[cfg(target_os = "windows")]
    {
        crate::platform::windows::probe()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        OsSandboxProbeReport {
            platform: std::env::consts::OS.to_owned(),
            available: false,
            backend_name: "unsupported".to_owned(),
            network_enforcement: "none".to_owned(),
            detail: format!(
                "OS '{}' does not have a native sandbox backend",
                std::env::consts::OS
            ),
        }
    }
}
