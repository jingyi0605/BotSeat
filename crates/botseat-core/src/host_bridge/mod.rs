//! Zero-IO host bridge, local screen control, browser network egress mux, Chrome cookie,
//! and host Shell/file-transfer domain contracts (`Spec 013`: `FP-090`..`FP-092`, `FP-095`, `FP-098`).

pub mod browser_network;
pub mod chrome_cookies;
pub mod host_jobs;
pub mod host_screen;
pub mod machine_identity;
pub mod messages;

pub use browser_network::*;
pub use chrome_cookies::*;
pub use host_jobs::*;
pub use host_screen::*;
pub use machine_identity::*;
pub use messages::*;
