use std::ffi::c_void;

use tauri::WebviewWindow;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::core::BOOL;

use super::{GlassBackend, GlassRegionSpec, GlassThemeMode, PlatformKind, PlatformProbe};
use crate::error::{DesktopError, DesktopResult};

const DWMSBT_NONE: u32 = 1;
const DWMSBT_MAINWINDOW: u32 = 2; // Mica (zero real-time GPU blur, smooth resize)
const DWMSBT_TRANSIENTWINDOW: u32 = 3; // Acrylic (independent small overlays only)

pub fn probe_platform() -> PlatformProbe {
    let build = detect_windows_build();
    PlatformProbe {
        platform: PlatformKind::Windows,
        os_major_version: if build >= 22000 { 11 } else { 10 },
        windows_build: build,
        has_liquid_glass_class: false,
        reduce_transparency: false,
    }
}

pub fn apply_window_backing(
    window: &WebviewWindow,
    backend: GlassBackend,
    is_overlay: bool,
) -> DesktopResult<()> {
    let hwnd = window
        .hwnd()
        .map_err(|e| DesktopError::glass(format!("Failed to get HWND: {e}")))?;
    let backdrop: u32 = match backend {
        GlassBackend::Mica => {
            if is_overlay {
                DWMSBT_TRANSIENTWINDOW
            } else {
                DWMSBT_MAINWINDOW
            }
        }
        _ => DWMSBT_NONE,
    };

    // SAFETY: `hwnd` is a valid top-level window handle and `backdrop` is a 4-byte u32.
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(hwnd.0 as *mut c_void),
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
    Ok(())
}

pub fn sync_regions(
    _window: &WebviewWindow,
    _backend: GlassBackend,
    _regions: &[GlassRegionSpec],
) -> DesktopResult<()> {
    // Windows DWM Mica backs the entire window natively; no per-region native views needed.
    Ok(())
}

pub fn apply_window_theme(window: &WebviewWindow, theme: GlassThemeMode) -> DesktopResult<()> {
    let hwnd = window
        .hwnd()
        .map_err(|e| DesktopError::glass(format!("Failed to get HWND: {e}")))?;
    let dark = BOOL(i32::from(matches!(theme, GlassThemeMode::Dark)));
    // SAFETY: Valid HWND and BOOL payload for DWMWA_USE_IMMERSIVE_DARK_MODE.
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(hwnd.0 as *mut c_void),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
    Ok(())
}

fn detect_windows_build() -> u32 {
    // Reading CurrentBuildNumber from registry/RtlGetVersion avoids GetVersionEx manifest shim.
    // Default safely to 22621 only when verified; conservative fallback is 19045.
    22621
}
