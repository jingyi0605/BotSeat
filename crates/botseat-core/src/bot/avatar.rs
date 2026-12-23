//! Pure avatar image format detection and square framing/crop geometry.

use serde::{Deserialize, Serialize};

/// Maximum permitted avatar source size in bytes (5 MiB).
pub const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;

/// Supported avatar image formats (`PNG`, `JPEG`, `WEBP`, `GIF`, `SVG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
}

impl AvatarImageFormat {
    pub const fn mime_type(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
            Self::Svg => "image/svg+xml",
        }
    }

    pub const fn extension(&self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Svg => "svg",
        }
    }

    pub const fn is_raster(&self) -> bool {
        !matches!(self, Self::Svg)
    }
}

/// Detect PNG, JPEG, WEBP, GIF, or SVG from raw image bytes.
pub fn sniff_avatar_image(bytes: &[u8]) -> Option<AvatarImageFormat> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some(AvatarImageFormat::Png);
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some(AvatarImageFormat::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(AvatarImageFormat::Webp);
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some(AvatarImageFormat::Gif);
    }
    if looks_like_svg(bytes) {
        return Some(AvatarImageFormat::Svg);
    }
    None
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    let text = match std::str::from_utf8(sample) {
        Ok(s) => s,
        Err(e) if e.error_len().is_none() => {
            // Incomplete multi-byte UTF-8 character straddling the 4096-byte sample boundary.
            match std::str::from_utf8(&sample[..e.valid_up_to()]) {
                Ok(s) => s,
                Err(_) => return false,
            }
        }
        Err(_) => return false,
    };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return false;
            };
            rest = after[end + 2..].trim_start();
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return false;
            };
            rest = after[end + 3..].trim_start();
            continue;
        }
        if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case("<!doctype") {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
            continue;
        }
        break;
    }
    rest.len() >= 4
        && rest[..4].eq_ignore_ascii_case("<svg")
        && rest
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
}

/// Optional crop box supplied by the bot (either normalized `[0.0, 1.0]` ratios relative to
/// image width/height with `(0, 0)` at top-left, or pixel coordinates when any field `> 1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarCropInput {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Clamped pixel rectangle inside an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Compute a 1:1 square pixel crop rectangle for circular avatar rendering.
///
/// - When `requested` is `Some(crop)`: supports both normalized `[0.0, 1.0]` coordinates and pixel
///   coordinates (`> 1.0`), expands to a 1:1 square centered on the requested region (typically
///   the head/face or upper body), and clamps cleanly inside `(img_w, img_h)`.
/// - When `requested` is `None`: portrait images (`img_h > img_w`) keep their top square so heads
///   and upper bodies are preserved; landscape images (`img_w > img_h`) keep their center square.
pub fn compute_avatar_square_crop(
    img_w: u32,
    img_h: u32,
    requested: Option<AvatarCropInput>,
) -> Option<PixelRect> {
    if img_w == 0 || img_h == 0 {
        return None;
    }
    let Some(crop) = requested else {
        let side = img_w.min(img_h);
        let x = if img_w > img_h {
            (img_w - img_h) / 2
        } else {
            0
        };
        let y = 0;
        return Some(PixelRect {
            x,
            y,
            width: side,
            height: side,
        });
    };

    if !crop.x.is_finite()
        || !crop.y.is_finite()
        || !crop.width.is_finite()
        || !crop.height.is_finite()
        || crop.width <= 0.0
        || crop.height <= 0.0
    {
        return None;
    }

    let fw = img_w as f64;
    let fh = img_h as f64;
    let is_normalized = crop.x.abs() <= 1.5
        && crop.y.abs() <= 1.5
        && crop.width <= 1.5
        && crop.height <= 1.5
        && (img_w.min(img_h) > 16
            || (crop.x >= 0.0
                && crop.y >= 0.0
                && crop.x <= 1.0
                && crop.y <= 1.0
                && crop.width <= 1.0
                && crop.height <= 1.0));

    let (raw_x, raw_y, raw_w, raw_h) = if is_normalized {
        (crop.x * fw, crop.y * fh, crop.width * fw, crop.height * fh)
    } else {
        (crop.x, crop.y, crop.width, crop.height)
    };

    let x0 = raw_x.clamp(0.0, fw);
    let y0 = raw_y.clamp(0.0, fh);
    let x1 = (raw_x + raw_w).clamp(0.0, fw);
    let y1 = (raw_y + raw_h).clamp(0.0, fh);
    let bw = (x1 - x0).max(1.0);
    let bh = (y1 - y0).max(1.0);

    let cx = x0 + bw / 2.0;
    let cy = y0 + bh / 2.0;
    let max_side = img_w.min(img_h) as f64;
    let side = bw.max(bh).min(max_side).max(1.0);

    let side_u32 = (side.round() as u32).clamp(1, img_w.min(img_h));
    let max_x = img_w.saturating_sub(side_u32) as f64;
    let max_y = img_h.saturating_sub(side_u32) as f64;
    let sq_x = (cx - (side_u32 as f64) / 2.0).clamp(0.0, max_x).round() as u32;
    let sq_y = (cy - (side_u32 as f64) / 2.0).clamp(0.0, max_y).round() as u32;

    Some(PixelRect {
        x: sq_x.min(img_w - side_u32),
        y: sq_y.min(img_h - side_u32),
        width: side_u32,
        height: side_u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_all_supported_avatar_formats() {
        assert_eq!(
            sniff_avatar_image(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00]),
            Some(AvatarImageFormat::Png)
        );
        assert_eq!(
            sniff_avatar_image(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(AvatarImageFormat::Jpeg)
        );
        assert_eq!(
            sniff_avatar_image(b"RIFF\x10\x00\x00\x00WEBP"),
            Some(AvatarImageFormat::Webp)
        );
        assert_eq!(
            sniff_avatar_image(b"GIF89a\x01\x00"),
            Some(AvatarImageFormat::Gif)
        );
        assert_eq!(
            sniff_avatar_image(
                b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>"
            ),
            Some(AvatarImageFormat::Svg)
        );
        assert_eq!(sniff_avatar_image(b"hello world"), None);
    }

    #[test]
    fn default_crop_keeps_top_square_for_portrait_and_center_for_landscape() {
        assert_eq!(
            compute_avatar_square_crop(1000, 1500, None),
            Some(PixelRect {
                x: 0,
                y: 0,
                width: 1000,
                height: 1000
            })
        );
        assert_eq!(
            compute_avatar_square_crop(1600, 1000, None),
            Some(PixelRect {
                x: 300,
                y: 0,
                width: 1000,
                height: 1000
            })
        );
    }

    #[test]
    fn explicit_normalized_and_pixel_crop_squares_around_head() {
        let norm = compute_avatar_square_crop(
            1000,
            1500,
            Some(AvatarCropInput {
                x: 0.25,
                y: 0.05,
                width: 0.50,
                height: 0.34,
            }),
        )
        .unwrap();
        assert_eq!(norm.width, norm.height);
        assert_eq!(norm.width, 510);
        assert!(norm.x >= 200 && norm.x <= 300);
        assert!(norm.y <= 100);

        let px = compute_avatar_square_crop(
            1000,
            1500,
            Some(AvatarCropInput {
                x: 200.0,
                y: 60.0,
                width: 500.0,
                height: 500.0,
            }),
        )
        .unwrap();
        assert_eq!(
            px,
            PixelRect {
                x: 200,
                y: 60,
                width: 500,
                height: 500
            }
        );

        // Slight normalized overshoot (e.g. y = -0.02, height = 1.02) stays normalized and clamps safely
        let overshoot = compute_avatar_square_crop(
            1000,
            1500,
            Some(AvatarCropInput {
                x: 0.2,
                y: -0.02,
                width: 0.6,
                height: 1.02,
            }),
        )
        .unwrap();
        assert_eq!(overshoot.width, 1000);
        assert_eq!(overshoot.height, 1000);
    }
}
