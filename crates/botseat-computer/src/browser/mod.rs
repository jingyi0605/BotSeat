//! Native WebSocket CDP browser automation (18 tools), Chromium lifecycle manager,
//! encrypted multi-bot `BrowserBroker`, and graceful-shutdown `BrowserProfileAuthority` (`FP-050`).

pub mod broker;
pub mod cdp_client;
pub mod cdp_helpers;
pub mod profile_authority;
pub mod runtime;
pub mod tools;

pub use broker::{BrowserAuthoritySnapshot, BrowserBroker, BrowserProfileMode};
pub use cdp_client::{NativeCdpClient, discover_debugger_ws_url, discover_page_debugger_ws_url};
pub use profile_authority::{BrowserProfileAuthority, PORTABLE_PROFILE_ENTRIES};
pub use runtime::{BrowserInstanceStatus, BrowserRuntimeManager};
pub use tools::{ALL_18_BROWSER_TOOLS, BrowserToolExecutor, BrowserToolRequest, BrowserToolResult};
