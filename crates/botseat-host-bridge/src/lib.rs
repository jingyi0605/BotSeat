//! Shared cross-platform pure Rust host engine for BotSeat Desktop (Tauri v2) and Mobile
//! (Flutter + Rust Core):
//! - Hardware fingerprint identity & atomic shared `machine-id` (`FP-091`)
//! - Outbound machine relay enrollment client, local bridge dispatcher & `NativeActionReceipts` (`FP-091`)
//! - `BrowserNetworkProviderEngine` with 12-byte `botseat-browser-network.v1` mux & Public-Only policy (`FP-092`)
//! - Cross-platform local screen control state machine, pixel diff, stability wait, risk guard,
//!   privacy mask & change-gated frame stream (`FP-090`)
//! - Cross-platform Chrome cookie local decryption with `zeroize` (`FP-095`)
//! - Host Shell process-group job manager & 256 MiB streaming `O_NOFOLLOW` file transfer (`FP-098`)

pub mod action_receipts;
pub mod bridge;
pub mod browser_network;
pub mod chrome_cookies;
pub mod enrollment;
pub mod file_transfer;
pub mod identity;
pub mod messages;
pub mod screen;
pub mod shell_jobs;
pub mod storage_mount;
pub mod worker;

pub use action_receipts::{ActionReceiptState, NativeActionReceipt, NativeActionReceipts};
pub use bridge::{HostBridgeDispatcher, HostCapabilityHandler};
pub use enrollment::{MachineEnrollmentClient, MachineRelayCredentials};
pub use file_transfer::{HostFileTransferClient, open_read_no_follow, validate_host_transfer_path};
pub use identity::{
    HardwareIdProvider, IdentityResolveOptions, ResolvedMachineIdentity, SystemHardwareIdProvider,
    resolve_or_persist_machine_identity,
};
pub use messages::{MacMessagesCapabilityHandler, MessagesAccess, MessagesBridgeConfig};
pub use shell_jobs::HostShellJobManager;
pub use storage_mount::HostMountedVolumeService;
pub use worker::HostBridgeWorker;
