//! Pixel-diff screen stability detector (`waitForStableScreen`, `FP-090`).
//!
//! Uses the exact same 128x72 luminance grid & 32x18 tile threshold (`> 6`, `>= 3` tiles) as
//! the change-gated frame stream:
//! - Normal mode: poll `80 ms`, quiet `240 ms`, hard timeout `2000 ms`
//! - Voice mode: poll `60 ms`, quiet `120 ms`, hard timeout `400 ms`

use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    LUMA_DIFF_THRESHOLD, MIN_CHANGED_TILES, STABILITY_POLL_MS, STABILITY_QUIET_MS,
    STABILITY_TIMEOUT_MS, VOICE_STABILITY_POLL_MS, VOICE_STABILITY_QUIET_MS,
    VOICE_STABILITY_TIMEOUT_MS, count_changed_tiles,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::screen::capture_budget::RawRgbaFrame;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StabilityOptions {
    pub poll_interval_ms: u64,
    pub quiet_duration_ms: u64,
    pub timeout_ms: u64,
}

impl StabilityOptions {
    pub const fn normal() -> Self {
        Self {
            poll_interval_ms: STABILITY_POLL_MS,
            quiet_duration_ms: STABILITY_QUIET_MS,
            timeout_ms: STABILITY_TIMEOUT_MS,
        }
    }

    pub const fn voice() -> Self {
        Self {
            poll_interval_ms: VOICE_STABILITY_POLL_MS,
            quiet_duration_ms: VOICE_STABILITY_QUIET_MS,
            timeout_ms: VOICE_STABILITY_TIMEOUT_MS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StabilityResult {
    pub frame: RawRgbaFrame,
    pub stable: bool,
    pub stability_note: Option<String>,
    pub samples_taken: u32,
}

/// Repeatedly sample raw RGBA frames until the screen remains pixel-quiet for `quiet_duration_ms`
/// (with at least 2 samples) or `timeout_ms` elapses.
pub async fn wait_for_stable_screen<F, Fut>(
    opts: StabilityOptions,
    cancel: &CancellationToken,
    mut capture_fn: F,
) -> Result<StabilityResult, CoreError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<RawRgbaFrame, CoreError>>,
{
    let started = Instant::now();
    let deadline = started + Duration::from_millis(opts.timeout_ms);
    let quiet_needed = Duration::from_millis(opts.quiet_duration_ms);
    let poll_step = Duration::from_millis(opts.poll_interval_ms.max(1));

    let mut latest_frame = capture_fn().await?;
    let mut baseline_luma = latest_frame.luma_sample()?;
    let mut quiet_since = Instant::now();
    let mut samples_taken = 1u32;

    loop {
        if cancel.is_cancelled() {
            return Err(CoreError::conflict(
                "screen_cancelled",
                "Stability wait cancelled",
            ));
        }

        let now = Instant::now();
        if now >= deadline {
            return Ok(StabilityResult {
                frame: latest_frame,
                stable: false,
                stability_note: Some(format!(
                    "Screen was still changing after {} ms (animation, video, or loading spinner may be active)",
                    opts.timeout_ms
                )),
                samples_taken,
            });
        }

        let sleep_for = poll_step.min(deadline - now);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(CoreError::conflict(
                    "screen_cancelled",
                    "Stability wait cancelled",
                ));
            }
            _ = tokio::time::sleep(sleep_for) => {}
        }

        let curr_frame = capture_fn().await?;
        let curr_luma = curr_frame.luma_sample()?;
        samples_taken += 1;

        let changed = count_changed_tiles(&baseline_luma, &curr_luma, LUMA_DIFF_THRESHOLD);
        latest_frame = curr_frame;

        if changed >= MIN_CHANGED_TILES {
            baseline_luma = curr_luma;
            quiet_since = Instant::now();
        } else if samples_taken >= 2 && quiet_since.elapsed() >= quiet_needed {
            return Ok(StabilityResult {
                frame: latest_frame,
                stable: true,
                stability_note: None,
                samples_taken,
            });
        }
    }
}
