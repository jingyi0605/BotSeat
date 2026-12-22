//! Cross-platform local screen control engine (`FP-090`).
//!
//! Platform-specific capture, input injection, accessibility, and overlay window hooks are
//! strictly isolated behind [`HostScreenPlatform`], while scaling, 250 KB JPEG ladder encoding,
//! privacy black-out masking, 128x72 pixel diffing, stability waiting, high-risk confirmation,
//! serial FIFO execution, and emergency stop (`Escx2` / 24pt takeover) live here in pure Rust.

pub mod capture_budget;
pub mod confirmation;
pub mod controller;
pub mod fake_platform;
pub mod frame_stream;
pub mod platform;
pub mod privacy_mask;
pub mod stability;

pub use capture_budget::{RawRgbaFrame, encode_frame_within_budget, scale_rgba_to_max_width};
pub use confirmation::{
    ConfirmDecision, ConfirmPrompt, ConfirmResponder, FailClosedTimeoutResponder,
    request_high_risk_confirmation,
};
pub use controller::{
    AxListRequest, AxListResponse, RunningAppInfo, ScreenController, ScreenControllerConfig,
    SyncFrameRequest, SyncFrameResponse, VoiceSessionRequest, VoiceSessionResponse,
};
pub use fake_platform::FakeHostScreenPlatform;
pub use frame_stream::{HostScreenFrameStream, ScreenStreamPublishConfig};
pub use platform::{
    HostScreenPlatform, PrivacyWindowRect, ScreenPermissionsSnapshot, UserInputEvent,
};
pub use privacy_mask::apply_privacy_masks;
pub use stability::{StabilityOptions, StabilityResult, wait_for_stable_screen};
