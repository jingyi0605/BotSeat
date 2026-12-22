//! Pre-encoding pixel black-out masking for password managers and private windows (`FP-090`).

use botseat_core::host_bridge::{PrivacyMaskConfig, ScreenBounds};

use crate::screen::capture_budget::RawRgbaFrame;
use crate::screen::platform::PrivacyWindowRect;

/// Black out every pixel falling inside any visible window matching `config` on `display_bounds`.
///
/// Applies `config.padding_px` (default 4px) to protect against mixed-DPI rounding drift and
/// never alters the frame dimensions or coordinate mapping.
pub fn apply_privacy_masks(
    frame: &mut RawRgbaFrame,
    display_bounds: ScreenBounds,
    windows: &[PrivacyWindowRect],
    config: &PrivacyMaskConfig,
) -> usize {
    if !config.enabled || display_bounds.width <= 0.0 || display_bounds.height <= 0.0 {
        return 0;
    }

    let fw = frame.width as i64;
    let fh = frame.height as i64;
    let pad = i64::from(config.padding_px);
    let mut masked_count = 0usize;

    for win in windows {
        if !config.should_mask(
            win.bundle_id.as_deref(),
            win.process_name.as_deref(),
            win.window_title.as_deref(),
        ) {
            continue;
        }

        // Compute intersection between window bounds and target display bounds
        let left = win.bounds.x.max(display_bounds.x);
        let top = win.bounds.y.max(display_bounds.y);
        let right = (win.bounds.x + win.bounds.width).min(display_bounds.x + display_bounds.width);
        let bottom =
            (win.bounds.y + win.bounds.height).min(display_bounds.y + display_bounds.height);
        if right <= left || bottom <= top {
            continue;
        }

        let x0 = ((((left - display_bounds.x) / display_bounds.width) * (fw as f64)).floor()
            as i64
            - pad)
            .clamp(0, fw);
        let y0 = ((((top - display_bounds.y) / display_bounds.height) * (fh as f64)).floor()
            as i64
            - pad)
            .clamp(0, fh);
        let x1 = ((((right - display_bounds.x) / display_bounds.width) * (fw as f64)).ceil()
            as i64
            + pad)
            .clamp(0, fw);
        let y1 = ((((bottom - display_bounds.y) / display_bounds.height) * (fh as f64)).ceil()
            as i64
            + pad)
            .clamp(0, fh);

        if x1 <= x0 || y1 <= y0 {
            continue;
        }

        let stride = (frame.width as usize) * 4;
        for y in (y0 as usize)..(y1 as usize) {
            let row_start = y * stride;
            for x in (x0 as usize)..(x1 as usize) {
                let off = row_start + x * 4;
                frame.rgba[off] = 0;
                frame.rgba[off + 1] = 0;
                frame.rgba[off + 2] = 0;
                frame.rgba[off + 3] = 255;
            }
        }
        masked_count += 1;
    }

    masked_count
}
