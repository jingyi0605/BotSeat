//! Cross-platform pure-Rust OS-native lightweight process sandbox and optional HTTP/SOCKS5
//! outbound domain allowlist proxy (`Spec 007.2`).
//!
//! Supported native backends (zero Docker, zero WSL2, zero Node.js, zero admin privileges):
//! - Windows 10/11: Job Object (`KILL_ON_JOB_CLOSE`) + `CreateRestrictedToken(WRITE_RESTRICTED)`
//!   + user-owned workspace NTFS ACE (`S-1-5-12`) + env isolation + cooperative local proxy.
//! - macOS: `/usr/bin/sandbox-exec` Seatbelt profile (kernel write/read/network isolation).
//! - Linux: `bubblewrap` (`bwrap`) read-only root + workspace bind + sensitive path masking +
//!   `--unshare-net`.

pub mod launcher;
pub mod platform;
pub mod probe;
pub mod proxy;
pub mod workspace_storage;

pub use launcher::{OsSandboxLauncher, OsSandboxSpawnSpec, SandboxedChild};
pub use probe::{OsSandboxProbeReport, probe_os_sandbox};
pub use proxy::{OsSandboxNetworkProxy, ProxyHandle};
pub use workspace_storage::{
    OsSandboxCleanupReport, OsSandboxDirStats, OsSandboxWorkspaceStats,
    cleanup_os_sandbox_artifacts_sync, measure_os_sandbox_workspace_sync,
};
