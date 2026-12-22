//! Virtual computer screen slots, atomic `generation` control lease store, graphical actions,
//! X11 clipboard, and 15 fps MJPEG frame streaming (`FP-051`, `FP-052`).

pub mod actions;
pub mod broker;
pub mod clipboard;
pub mod control_store;
pub mod frame_stream;

pub use actions::{ScreenActionRequest, ScreenActionResult, execute_screen_action};
pub use broker::{
    BROWSER_DEBUG_PORT_BASE, DISPLAY_BASE, MAX_SCREENS, RFB_PORT_BASE, ScreenBroker, ScreenSession,
    VIEWER_PORT_BASE, run_rfb_ws_bridge_listener, run_rfb_ws_bridge_server,
};
pub use clipboard::{CLIPBOARD_MAX_BYTES, ClipboardRequest, ClipboardResponse, ClipboardStore};
pub use control_store::{
    ComputerControlRecord, ComputerControlStore, ControlChaosHook, ControlSessionView,
    HUMAN_IDLE_RELEASE_MS, TAKEOVER_TTL_MS, TakeoverRequest, TakeoverResult,
};
pub use frame_stream::{
    FRAME_STREAM_BOUNDARY, FrameStreamHub, MAX_STREAM_SUBSCRIBERS, capture_x11_jpeg,
    capture_x11_png,
};
