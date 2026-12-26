use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};

use crate::error::{DesktopError, DesktopResult};
pub use crate::window::{DisplayRect, ResolvedMonitor};

/// Lossless PNG delivery cap before falling back to JPEG quality 92% (Spec 012 Req 4.4).
pub const PNG_DELIVERY_MAX_BYTES: usize = 24 * 1024 * 1024;
pub const PREVIEW_JPEG_QUALITY: u8 = 90;
pub const FALLBACK_JPEG_QUALITY: u8 = 92;

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    /// Physical image pixel width (used for PNG/JPEG encoding)
    pub pixel_width: u32,
    /// Physical image pixel height (used for PNG/JPEG encoding)
    pub pixel_height: u32,
    /// Logical display width in OS points
    pub logical_width: i32,
    /// Logical display height in OS points
    pub logical_height: i32,
    /// Logical display origin X in OS desktop coordinates
    pub offset_x: i32,
    /// Logical display origin Y in OS desktop coordinates
    pub offset_y: i32,
    /// Logical display usable work area (excluding menu bar / taskbar)
    pub work_area: DisplayRect,
    /// Scale factor (e.g. 2.0 on Retina)
    pub scale_factor: f64,
    pub rgba: Vec<u8>,
    /// Optional OS-encoded preview JPEG bytes (avoids pure-Rust decode + re-encode).
    pub preview_jpeg: Option<Vec<u8>>,
    /// Optional OS-encoded delivery image bytes ready to stage directly.
    pub preencoded_delivery: Option<EncodedDeliveryImage>,
}

#[derive(Debug, Clone)]
pub struct EncodedDeliveryImage {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
    pub extension: &'static str,
    pub downgraded_to_jpeg: bool,
}

/// Encodes an RGBA frame into 90% quality JPEG for instant overlay preview rendering.
pub fn encode_preview_jpeg(frame: &CapturedFrame) -> DesktopResult<Vec<u8>> {
    let rgb = rgba_to_rgb(&frame.rgba);
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, PREVIEW_JPEG_QUALITY);
    encoder
        .encode(
            &rgb,
            frame.pixel_width,
            frame.pixel_height,
            ColorType::Rgb8.into(),
        )
        .map_err(|e| DesktopError::internal(format!("Preview JPEG encode failed: {e}")))?;
    Ok(out)
}

/// Encodes a delivery screenshot into lossless PNG; if the PNG exceeds `max_png_bytes`
/// (24 MiB in production), automatically falls back to JPEG quality 92%.
/// Cooperatively checks `cancel_flag` so recapture or account switch aborts immediately.
pub fn encode_delivery_image_with_limit(
    frame: &CapturedFrame,
    max_png_bytes: usize,
    cancel_flag: &Arc<AtomicBool>,
) -> DesktopResult<EncodedDeliveryImage> {
    if cancel_flag.load(Ordering::Relaxed) {
        return Err(DesktopError::invalid_input("SHOT_ENCODE_CANCELLED"));
    }

    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(&mut png_bytes);
    encoder
        .write_image(
            &frame.rgba,
            frame.pixel_width,
            frame.pixel_height,
            ColorType::Rgba8.into(),
        )
        .map_err(|e| DesktopError::internal(format!("Delivery PNG encode failed: {e}")))?;

    if cancel_flag.load(Ordering::Relaxed) {
        return Err(DesktopError::invalid_input("SHOT_ENCODE_CANCELLED"));
    }

    if png_bytes.len() <= max_png_bytes {
        return Ok(EncodedDeliveryImage {
            bytes: png_bytes,
            mime_type: "image/png",
            extension: "png",
            downgraded_to_jpeg: false,
        });
    }

    let rgb = rgba_to_rgb(&frame.rgba);
    let mut jpeg_bytes = Vec::new();
    let mut jpeg = JpegEncoder::new_with_quality(&mut jpeg_bytes, FALLBACK_JPEG_QUALITY);
    jpeg.encode(
        &rgb,
        frame.pixel_width,
        frame.pixel_height,
        ColorType::Rgb8.into(),
    )
    .map_err(|e| DesktopError::internal(format!("Fallback JPEG encode failed: {e}")))?;

    if cancel_flag.load(Ordering::Relaxed) {
        return Err(DesktopError::invalid_input("SHOT_ENCODE_CANCELLED"));
    }

    Ok(EncodedDeliveryImage {
        bytes: jpeg_bytes,
        mime_type: "image/jpeg",
        extension: "jpg",
        downgraded_to_jpeg: true,
    })
}

pub fn encode_delivery_image(
    frame: &CapturedFrame,
    cancel_flag: &Arc<AtomicBool>,
) -> DesktopResult<EncodedDeliveryImage> {
    encode_delivery_image_with_limit(frame, PNG_DELIVERY_MAX_BYTES, cancel_flag)
}

fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    rgb
}

/// Checks macOS Screen Recording permission without prompting (`CGPreflightScreenCaptureAccess`).
/// Always returns `true` on Windows/Linux where no OS screen-capture gate exists.
pub fn has_screen_recording_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGPreflightScreenCaptureAccess() -> bool;
        }
        unsafe { CGPreflightScreenCaptureAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Opens macOS System Settings directly to Privacy -> Screen Recording.
pub fn open_screen_recording_settings() -> DesktopResult<()> {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn();
    }
    Ok(())
}

/// Parses `(width, height)` from a JPEG byte stream's SOF header without decoding pixels.
pub fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        while i < bytes.len() && bytes[i] != 0xFF {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without length
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        i += seg_len;
    }
    None
}

/// Captures the exact monitor where the OS pointer resides (primary or secondary).
/// Never fabricates placeholder frames: returns `SCREEN_CAPTURE_FAILED` on capture errors.
pub fn capture_monitor(monitor: ResolvedMonitor) -> DesktopResult<CapturedFrame> {
    if !has_screen_recording_permission() {
        return Err(DesktopError::new(
            "SCREEN_PERMISSION_DENIED",
            "Screen recording permission is required to capture the display",
        ));
    }

    #[cfg(target_os = "macos")]
    {
        let rect_arg = format!(
            "{},{},{},{}",
            monitor.bounds.x, monitor.bounds.y, monitor.bounds.width, monitor.bounds.height
        );
        // Capture directly to hardware-accelerated native JPEG via macOS `screencapture` so we
        // avoid decoding a ~50 MB Retina PNG and re-encoding it in pure Rust (~100× faster).
        let tmp = std::env::temp_dir().join(format!("botseat-shot-{}.jpg", uuid::Uuid::new_v4()));
        let status = std::process::Command::new("screencapture")
            .args(["-x", "-R", &rect_arg, "-t", "jpg"])
            .arg(&tmp)
            .status()
            .map_err(|e| {
                DesktopError::new(
                    "SCREEN_CAPTURE_FAILED",
                    format!("Failed to invoke macOS screencapture: {e}"),
                )
            })?;
        if !status.success() || !tmp.exists() {
            let _ = std::fs::remove_file(&tmp);
            return Err(DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                format!("macOS screencapture exited with status {status}"),
            ));
        }

        let bytes = std::fs::read(&tmp).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                format!("Failed to read capture file: {e}"),
            )
        })?;
        let _ = std::fs::remove_file(&tmp);

        if bytes.is_empty() {
            return Err(DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                "macOS screencapture produced an empty image",
            ));
        }

        let (pixel_width, pixel_height) = jpeg_dimensions(&bytes).unwrap_or_else(|| {
            (
                ((monitor.bounds.width as f64) * monitor.scale_factor)
                    .round()
                    .max(1.0) as u32,
                ((monitor.bounds.height as f64) * monitor.scale_factor)
                    .round()
                    .max(1.0) as u32,
            )
        });

        Ok(CapturedFrame {
            pixel_width,
            pixel_height,
            logical_width: monitor.bounds.width,
            logical_height: monitor.bounds.height,
            offset_x: monitor.bounds.x,
            offset_y: monitor.bounds.y,
            work_area: monitor.work_area,
            scale_factor: monitor.scale_factor,
            rgba: Vec::new(),
            preview_jpeg: Some(bytes.clone()),
            preencoded_delivery: Some(EncodedDeliveryImage {
                bytes,
                mime_type: "image/jpeg",
                extension: "jpg",
                downgraded_to_jpeg: false,
            }),
        })
    }

    #[cfg(target_os = "windows")]
    {
        capture_monitor_windows(monitor)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        capture_monitor_linux(monitor)
    }
}

#[cfg(target_os = "windows")]
fn capture_monitor_windows(monitor: ResolvedMonitor) -> DesktopResult<CapturedFrame> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
    };

    let phys_x = (monitor.bounds.x as f64 * monitor.scale_factor).round() as i32;
    let phys_y = (monitor.bounds.y as f64 * monitor.scale_factor).round() as i32;
    let phys_w = (monitor.bounds.width as f64 * monitor.scale_factor)
        .round()
        .max(1.0) as i32;
    let phys_h = (monitor.bounds.height as f64 * monitor.scale_factor)
        .round()
        .max(1.0) as i32;

    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                "Win32 GetDC(NULL) returned invalid handle",
            ));
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbm = CreateCompatibleBitmap(hdc_screen, phys_w, phys_h);
        if hdc_mem.is_invalid() || hbm.is_invalid() {
            if !hbm.is_invalid() {
                let _ = DeleteObject(hbm.into());
            }
            if !hdc_mem.is_invalid() {
                let _ = DeleteDC(hdc_mem);
            }
            let _ = ReleaseDC(None, hdc_screen);
            return Err(DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                "Win32 CreateCompatibleBitmap failed",
            ));
        }

        let old = SelectObject(hdc_mem, hbm.into());
        let blit_res = BitBlt(
            hdc_mem,
            0,
            0,
            phys_w,
            phys_h,
            Some(hdc_screen),
            phys_x,
            phys_y,
            SRCCOPY,
        );

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: phys_w,
                biHeight: -phys_h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bgra = vec![0u8; (phys_w as usize) * (phys_h as usize) * 4];
        let scanlines = if blit_res.is_ok() {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                phys_h as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        let _ = SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);

        if scanlines == 0 {
            return Err(DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                "Win32 BitBlt/GetDIBits failed to capture monitor frame",
            ));
        }

        // Convert BGRA -> RGBA with opaque alpha
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }

        Ok(CapturedFrame {
            pixel_width: phys_w as u32,
            pixel_height: phys_h as u32,
            logical_width: monitor.bounds.width,
            logical_height: monitor.bounds.height,
            offset_x: monitor.bounds.x,
            offset_y: monitor.bounds.y,
            work_area: monitor.work_area,
            scale_factor: monitor.scale_factor,
            rgba: bgra,
            preview_jpeg: None,
            preencoded_delivery: None,
        })
    }
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn capture_monitor_linux(monitor: ResolvedMonitor) -> DesktopResult<CapturedFrame> {
    use std::io::Cursor;

    let tmp = std::env::temp_dir().join(format!("botseat-shot-{}.png", uuid::Uuid::new_v4()));
    let geom = format!(
        "{},{} {}x{}",
        monitor.bounds.x, monitor.bounds.y, monitor.bounds.width, monitor.bounds.height
    );
    let captured = std::process::Command::new("grim")
        .args(["-g", &geom])
        .arg(&tmp)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || std::process::Command::new("scrot")
            .args([
                "-a",
                &format!(
                    "{},{},{},{}",
                    monitor.bounds.x, monitor.bounds.y, monitor.bounds.width, monitor.bounds.height
                ),
            ])
            .arg(&tmp)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

    if !captured || !tmp.exists() {
        let _ = std::fs::remove_file(&tmp);
        return Err(DesktopError::new(
            "SCREEN_CAPTURE_FAILED",
            "No supported Linux screen capture tool (grim/scrot) succeeded",
        ));
    }
    let bytes = std::fs::read(&tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        DesktopError::new(
            "SCREEN_CAPTURE_FAILED",
            format!("Failed to read Linux capture: {e}"),
        )
    })?;
    let _ = std::fs::remove_file(&tmp);
    let decoded = image::load(Cursor::new(&bytes), image::ImageFormat::Png)
        .map_err(|e| {
            DesktopError::new(
                "SCREEN_CAPTURE_FAILED",
                format!("Failed to decode Linux capture PNG: {e}"),
            )
        })?
        .to_rgba8();
    let (pixel_width, pixel_height) = decoded.dimensions();
    Ok(CapturedFrame {
        pixel_width,
        pixel_height,
        logical_width: monitor.bounds.width,
        logical_height: monitor.bounds.height,
        offset_x: monitor.bounds.x,
        offset_y: monitor.bounds.y,
        work_area: monitor.work_area,
        scale_factor: monitor.scale_factor,
        rgba: decoded.into_raw(),
        preview_jpeg: None,
        preencoded_delivery: None,
    })
}
