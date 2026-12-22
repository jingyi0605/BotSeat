use tauri::WebviewWindow;

use super::{GlassBackend, GlassRegionSpec, GlassThemeMode, PlatformKind, PlatformProbe};
use crate::error::DesktopResult;

pub fn probe_platform() -> PlatformProbe {
    PlatformProbe {
        platform: PlatformKind::Linux,
        os_major_version: 0,
        windows_build: 0,
        has_liquid_glass_class: false,
        reduce_transparency: false,
    }
}

pub fn apply_window_backing(
    _window: &WebviewWindow,
    _backend: GlassBackend,
    _is_overlay: bool,
) -> DesktopResult<()> {
    Ok(())
}

pub fn sync_regions(
    _window: &WebviewWindow,
    _backend: GlassBackend,
    _regions: &[GlassRegionSpec],
) -> DesktopResult<()> {
    Ok(())
}

pub fn apply_window_theme(_window: &WebviewWindow, _theme: GlassThemeMode) -> DesktopResult<()> {
    Ok(())
}
