use tauri::WebviewWindow;
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows::Win32::Graphics::Dwm::{
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::core::{BOOL, PCWSTR, w};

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
        reduce_transparency: detect_reduce_transparency(),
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
    let raw_hwnd = HWND(hwnd.0);

    let (backdrop, margins) = match backend {
        GlassBackend::Mica => {
            let bt = if is_overlay {
                DWMSBT_TRANSIENTWINDOW
            } else {
                DWMSBT_MAINWINDOW
            };
            // Extend the DWM frame across the full client area so Mica/Acrylic renders
            // behind the transparent WebView2 sidebar on decorated Win32 windows.
            (
                bt,
                MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                },
            )
        }
        _ => (
            DWMSBT_NONE,
            MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 0,
                cyBottomHeight: 0,
            },
        ),
    };

    // SAFETY: `raw_hwnd` is a valid top-level window handle and `margins`/`backdrop`
    // are stack-allocated Win32 ABI structs/scalars with matching byte sizes.
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(raw_hwnd, &raw const margins);
        let _ = DwmSetWindowAttribute(
            raw_hwnd,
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
    let is_dark = match theme {
        GlassThemeMode::Dark => true,
        GlassThemeMode::Light => false,
        GlassThemeMode::System => detect_system_dark_mode(),
    };
    let dark = BOOL(i32::from(is_dark));
    // SAFETY: Valid HWND and BOOL payload for DWMWA_USE_IMMERSIVE_DARK_MODE.
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(hwnd.0),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
    Ok(())
}

fn read_registry_string(root: HKEY, subkey: PCWSTR, value_name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 64];
    let mut byte_len = std::mem::size_of_val(&buf) as u32;
    // SAFETY: `buf` is a stack-allocated UTF-16 buffer of `byte_len` bytes.
    let status = unsafe {
        RegGetValueW(
            root,
            subkey,
            value_name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&raw mut byte_len),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let unit_len = (byte_len as usize / std::mem::size_of::<u16>()).min(buf.len());
    let decoded = String::from_utf16_lossy(&buf[..unit_len]);
    let trimmed = decoded.trim_end_matches('\0').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn read_registry_dword(root: HKEY, subkey: PCWSTR, value_name: PCWSTR) -> Option<u32> {
    let mut value: u32 = 0;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    // SAFETY: `value` is a stack-allocated u32 of `byte_len` bytes.
    let status = unsafe {
        RegGetValueW(
            root,
            subkey,
            value_name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut byte_len),
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

fn detect_windows_build() -> u32 {
    // Reading CurrentBuildNumber from registry avoids the GetVersionEx manifest shim.
    read_registry_string(
        HKEY_LOCAL_MACHINE,
        w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
        w!("CurrentBuildNumber"),
    )
    .and_then(|raw| raw.parse::<u32>().ok())
    .unwrap_or(19045)
}

fn detect_reduce_transparency() -> bool {
    // Windows Personalization: EnableTransparency == 0 means user disabled transparency effects.
    matches!(
        read_registry_dword(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
        ),
        Some(0)
    )
}

fn detect_system_dark_mode() -> bool {
    // AppsUseLightTheme == 0 means Windows Dark mode is active.
    matches!(
        read_registry_dword(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
        ),
        Some(0)
    )
}
