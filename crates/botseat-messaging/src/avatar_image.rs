//! Image inspection (vision preview bounding) and square avatar cropping/encoding shared by
//! `botseat-worker` and `botseat-server`.

use std::io::Cursor;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::bot::{
    AvatarCropInput, AvatarImageFormat, MAX_AVATAR_BYTES, PixelRect, compute_avatar_square_crop,
    sniff_avatar_image,
};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader};

use crate::gateway::MessageImage;

/// Maximum edge length (pixels) for inline multimodal preview images sent to vision LLMs.
const VISION_PREVIEW_MAX_EDGE: u32 = 1024;
/// Maximum edge length (pixels) for installed square avatars (sharp at 2x/3x Retina while fast).
const AVATAR_OUTPUT_MAX_EDGE: u32 = 512;

/// Metadata + bounded multimodal preview for an inspected image.
#[derive(Debug, Clone)]
pub struct InspectedImage {
    pub format: AvatarImageFormat,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub byte_len: usize,
    pub preview_image: Option<MessageImage>,
}

/// Cropped & encoded avatar ready for persistent storage and inline visual confirmation.
#[derive(Debug, Clone)]
pub struct ProcessedAvatar {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub extension: &'static str,
    pub original_width: Option<u32>,
    pub original_height: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub crop_rect: Option<PixelRect>,
    pub cropped: bool,
    pub preview_image: Option<MessageImage>,
}

fn image_format_from_avatar(fmt: AvatarImageFormat) -> Option<ImageFormat> {
    match fmt {
        AvatarImageFormat::Png => Some(ImageFormat::Png),
        AvatarImageFormat::Jpeg => Some(ImageFormat::Jpeg),
        AvatarImageFormat::Webp => Some(ImageFormat::WebP),
        AvatarImageFormat::Gif => Some(ImageFormat::Gif),
        AvatarImageFormat::Svg => None,
    }
}

fn decode_oriented_raster(
    bytes: &[u8],
    format: AvatarImageFormat,
) -> Result<DynamicImage, CoreError> {
    let img_fmt = image_format_from_avatar(format).ok_or_else(|| {
        CoreError::validation("unsupported_image_format", "SVG is not a raster image")
    })?;
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), img_fmt)
        .into_decoder()
        .map_err(|e| {
            CoreError::validation(
                "invalid_image",
                format!("Failed to decode image header: {e}"),
            )
        })?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| {
        CoreError::validation(
            "invalid_image",
            format!("Failed to decode image pixels: {e}"),
        )
    })?;
    if let Some(orient) = orientation {
        img.apply_orientation(orient);
    }
    Ok(img)
}

fn encode_preview_image(
    img: &DynamicImage,
    prefer_jpeg: bool,
    max_edge: u32,
) -> Result<MessageImage, CoreError> {
    let (w, h) = img.dimensions();
    let resized = if w > max_edge || h > max_edge {
        img.resize(max_edge, max_edge, FilterType::Triangle)
    } else {
        img.clone()
    };
    let mut buf = Vec::new();
    let mime_type = if prefer_jpeg && !resized.color().has_alpha() {
        let mut encoder = JpegEncoder::new_with_quality(&mut buf, 85);
        encoder.encode_image(&resized.to_rgb8()).map_err(|e| {
            CoreError::unavailable("image_encode_failed", format!("JPEG encode failed: {e}"))
        })?;
        "image/jpeg".to_owned()
    } else {
        resized
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .map_err(|e| {
                CoreError::unavailable("image_encode_failed", format!("PNG encode failed: {e}"))
            })?;
        "image/png".to_owned()
    };
    Ok(MessageImage {
        mime_type,
        data_base64: B64.encode(&buf),
    })
}

/// Validate raw image bytes and build a bounded vision preview + exact pixel dimensions.
pub fn inspect_image_for_vision(bytes: &[u8]) -> Result<InspectedImage, CoreError> {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return Err(CoreError::validation(
            "invalid_avatar",
            "Image must be non-empty and under 5 MiB",
        ));
    }
    let format = sniff_avatar_image(bytes).ok_or_else(|| {
        CoreError::validation(
            "invalid_avatar",
            "File is not a recognized image (png, jpg, webp, gif, or svg)",
        )
    })?;
    if !format.is_raster() {
        return Ok(InspectedImage {
            format,
            mime_type: format.mime_type().to_owned(),
            width: None,
            height: None,
            byte_len: bytes.len(),
            preview_image: None,
        });
    }
    let img = decode_oriented_raster(bytes, format)?;
    let (w, h) = img.dimensions();
    let prefer_jpeg = matches!(format, AvatarImageFormat::Jpeg | AvatarImageFormat::Webp);
    let preview = encode_preview_image(&img, prefer_jpeg, VISION_PREVIEW_MAX_EDGE)?;
    Ok(InspectedImage {
        format,
        mime_type: format.mime_type().to_owned(),
        width: Some(w),
        height: Some(h),
        byte_len: bytes.len(),
        preview_image: Some(preview),
    })
}

/// Validate, orient, crop (head/upper-body region or portrait top-square fallback), and encode
/// an avatar image ready for storage and circular rendering.
pub fn process_avatar_image(
    bytes: &[u8],
    crop: Option<AvatarCropInput>,
) -> Result<ProcessedAvatar, CoreError> {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return Err(CoreError::validation(
            "invalid_avatar",
            "Avatar image must be non-empty and under 5 MiB",
        ));
    }
    let format = sniff_avatar_image(bytes).ok_or_else(|| {
        CoreError::validation(
            "invalid_avatar",
            "File is not a recognized image (png, jpg, webp, gif, or svg)",
        )
    })?;

    if !format.is_raster() {
        if crop.is_some() {
            return Err(CoreError::validation(
                "invalid_crop",
                "SVG avatars cannot be pixel-cropped; install the SVG without crop or rasterize it first",
            ));
        }
        return Ok(ProcessedAvatar {
            bytes: bytes.to_vec(),
            mime_type: format.mime_type().to_owned(),
            extension: format.extension(),
            original_width: None,
            original_height: None,
            width: None,
            height: None,
            crop_rect: None,
            cropped: false,
            preview_image: None,
        });
    }

    let img = decode_oriented_raster(bytes, format)?;
    let (orig_w, orig_h) = img.dimensions();
    let rect = compute_avatar_square_crop(orig_w, orig_h, crop).ok_or_else(|| {
        CoreError::validation(
            "invalid_crop",
            "Invalid crop coordinates (width and height must be positive finite numbers)",
        )
    })?;

    let was_cropped = rect.x != 0 || rect.y != 0 || rect.width != orig_w || rect.height != orig_h;

    // Preserve animated GIFs untouched when already square and no explicit crop was requested.
    if format == AvatarImageFormat::Gif && crop.is_none() && !was_cropped {
        let preview = encode_preview_image(&img, false, AVATAR_OUTPUT_MAX_EDGE).ok();
        return Ok(ProcessedAvatar {
            bytes: bytes.to_vec(),
            mime_type: format.mime_type().to_owned(),
            extension: format.extension(),
            original_width: Some(orig_w),
            original_height: Some(orig_h),
            width: Some(orig_w),
            height: Some(orig_h),
            crop_rect: Some(rect),
            cropped: false,
            preview_image: preview,
        });
    }

    let cropped_img = img.crop_imm(rect.x, rect.y, rect.width, rect.height);
    let final_img = if rect.width > AVATAR_OUTPUT_MAX_EDGE {
        cropped_img.resize_exact(
            AVATAR_OUTPUT_MAX_EDGE,
            AVATAR_OUTPUT_MAX_EDGE,
            FilterType::Lanczos3,
        )
    } else {
        cropped_img
    };
    let (final_w, final_h) = final_img.dimensions();

    let mut out_bytes = Vec::new();
    let (mime_type, extension) =
        if matches!(format, AvatarImageFormat::Jpeg) && !final_img.color().has_alpha() {
            let mut encoder = JpegEncoder::new_with_quality(&mut out_bytes, 90);
            encoder.encode_image(&final_img.to_rgb8()).map_err(|e| {
                CoreError::unavailable("image_encode_failed", format!("JPEG encode failed: {e}"))
            })?;
            ("image/jpeg".to_owned(), "jpg")
        } else {
            final_img
                .write_to(&mut Cursor::new(&mut out_bytes), ImageFormat::Png)
                .map_err(|e| {
                    CoreError::unavailable("image_encode_failed", format!("PNG encode failed: {e}"))
                })?;
            ("image/png".to_owned(), "png")
        };

    let preview = MessageImage {
        mime_type: mime_type.clone(),
        data_base64: B64.encode(&out_bytes),
    };

    Ok(ProcessedAvatar {
        bytes: out_bytes,
        mime_type,
        extension,
        original_width: Some(orig_w),
        original_height: Some(orig_h),
        width: Some(final_w),
        height: Some(final_h),
        crop_rect: Some(rect),
        cropped: was_cropped,
        preview_image: Some(preview),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};

    fn make_portrait_png(w: u32, h: u32) -> Vec<u8> {
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(w, h, |x, y| {
            let delta = (x % 10) as u8;
            // Paint top region red (head/upper body) and bottom region blue (legs)
            if y < h / 2 {
                Rgb([220u8.saturating_add(delta), 40, 40])
            } else {
                Rgb([40, 40, 220u8.saturating_add(delta)])
            }
        });
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .expect("encode png");
        out
    }

    #[test]
    fn inspect_and_crop_head_region_produces_square_avatar() {
        let raw = make_portrait_png(600, 1200);
        let inspected = inspect_image_for_vision(&raw).expect("inspect");
        assert_eq!(inspected.width, Some(600));
        assert_eq!(inspected.height, Some(1200));
        assert!(inspected.preview_image.is_some());

        // Explicit normalized crop around top head/upper body
        let processed = process_avatar_image(
            &raw,
            Some(AvatarCropInput {
                x: 0.2,
                y: 0.05,
                width: 0.6,
                height: 0.3,
            }),
        )
        .expect("crop");
        assert!(processed.cropped);
        assert_eq!(processed.width, Some(360));
        assert_eq!(processed.height, Some(360));
        assert!(processed.preview_image.is_some());

        // Verify the cropped output is genuinely from the top (red) region, not the bottom (blue) region
        let decoded = image::load_from_memory(&processed.bytes).expect("decode cropped");
        let center_px = decoded.get_pixel(180, 180);
        assert!(
            center_px[0] > 180,
            "expected red top region, got {center_px:?}"
        );
        assert!(
            center_px[2] < 80,
            "expected low blue channel, got {center_px:?}"
        );
    }

    #[test]
    fn portrait_default_crop_preserves_top_square_and_caps_at_512() {
        let raw = make_portrait_png(800, 1600);
        let processed = process_avatar_image(&raw, None).expect("default crop");
        assert!(processed.cropped);
        assert_eq!(processed.width, Some(512));
        assert_eq!(processed.height, Some(512));
        assert_eq!(
            processed.crop_rect,
            Some(PixelRect {
                x: 0,
                y: 0,
                width: 800,
                height: 800
            })
        );
    }

    #[test]
    fn rejects_non_image_bytes() {
        let err = process_avatar_image(b"not an image", None).unwrap_err();
        assert_eq!(err.code(), "invalid_avatar");
    }
}
