use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::prefs::{PrefsStore, is_native_glass_env_disabled};
use crate::window::{
    ensure_main_window, is_bot_screen_window_label, is_overlay_window_label,
    is_registered_window_label,
};

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod fallback;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use fallback as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

/// Strictly allowlisted native glass regions.
/// In-page bottom floating capsules and in-page modals MUST use Web CSS glass
/// (or independent NSPanels) and are intentionally excluded from this list so
/// under-WKWebView native glass can never occlude or fail to refract Web content.
pub const ALLOWED_NATIVE_REGION_IDS: &[&str] = &[
    "sidebar",
    "inspector",
    "titlebar",
    "window_frame",
    "overlay_root",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PlatformKind {
    Macos,
    Windows,
    Linux,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum GlassBackend {
    LiquidGlass,
    VisualEffect,
    Mica,
    CssFallback,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum GlassVariant {
    #[default]
    Regular,
    Clear,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum GlassThemeMode {
    Light,
    Dark,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GlassCapabilities {
    pub backend: GlassBackend,
    pub platform: PlatformKind,
    pub os_major_version: u32,
    pub reduce_transparency: bool,
    pub native_glass_disabled: bool,
    pub supports_liquid_glass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GlassRegionSpec {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub corner_radius: f64,
    #[serde(default)]
    pub variant: GlassVariant,
    #[serde(default = "default_true")]
    pub visible: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoordinateCalibrationInput {
    pub webview_zoom: f64,
    pub content_offset_x: f64,
    pub content_offset_y: f64,
    pub content_width: f64,
    pub content_height: f64,
    pub is_flipped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibratedRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub corner_radius: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct PlatformProbe {
    pub platform: PlatformKind,
    pub os_major_version: u32,
    pub windows_build: u32,
    pub has_liquid_glass_class: bool,
    pub reduce_transparency: bool,
}

/// Pure backend tier decision function (shared across all platforms and unit-tested).
pub fn resolve_backend(probe: PlatformProbe, native_glass_disabled: bool) -> GlassBackend {
    if native_glass_disabled || probe.reduce_transparency {
        return GlassBackend::CssFallback;
    }

    match probe.platform {
        PlatformKind::Macos => {
            if probe.os_major_version >= 26 && probe.has_liquid_glass_class {
                GlassBackend::LiquidGlass
            } else if probe.os_major_version >= 14 {
                GlassBackend::VisualEffect
            } else {
                GlassBackend::CssFallback
            }
        }
        PlatformKind::Windows => {
            if probe.windows_build >= 22621 {
                GlassBackend::Mica
            } else {
                GlassBackend::CssFallback
            }
        }
        PlatformKind::Linux => GlassBackend::CssFallback,
    }
}

/// Validates a region submitted by the frontend against the native glass allowlist and finite bounds.
pub fn validate_region_spec(spec: &GlassRegionSpec) -> DesktopResult<()> {
    if spec.id.is_empty() || spec.id.len() > 64 {
        return Err(DesktopError::invalid_input(
            "Glass region id must be 1..=64 characters",
        ));
    }
    if !spec
        .id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(DesktopError::invalid_input(
            "Glass region id contains disallowed characters",
        ));
    }
    if !ALLOWED_NATIVE_REGION_IDS.contains(&spec.id.as_str()) {
        return Err(DesktopError::invalid_input(format!(
            "Region '{}' is not allowed for native glass mounting; use Web CSS glass instead",
            spec.id
        )));
    }

    for (name, val) in [
        ("x", spec.x),
        ("y", spec.y),
        ("width", spec.width),
        ("height", spec.height),
        ("cornerRadius", spec.corner_radius),
    ] {
        if !val.is_finite() || val < 0.0 {
            return Err(DesktopError::invalid_input(format!(
                "Glass region field '{name}' must be a finite non-negative number"
            )));
        }
    }

    if spec.corner_radius > 64.0 {
        return Err(DesktopError::invalid_input(
            "Glass region cornerRadius must be <= 64.0",
        ));
    }

    Ok(())
}

/// Converts CSS logical pixel geometry into AppKit logical points with full
/// zoom, content-origin offset, flipped-coordinate handling, and bounds clamping.
///
/// Formula (Spec 012 §2.3.1 & docs/ipc-and-ui-contracts.md §2.2):
///   x_appkit = content_offset_x + x_css * webview_zoom
///   w_appkit = width_css * webview_zoom
///   h_appkit = height_css * webview_zoom
///   y_appkit = is_flipped
///       ? (content_offset_y + y_css * webview_zoom)
///       : (content_height - (content_offset_y + (y_css + height_css) * webview_zoom))
pub fn calibrate_region_to_appkit(
    spec: &GlassRegionSpec,
    input: CoordinateCalibrationInput,
) -> DesktopResult<CalibratedRect> {
    validate_region_spec(spec)?;

    let zoom = if input.webview_zoom.is_finite() && input.webview_zoom > 0.0 {
        input.webview_zoom
    } else {
        1.0
    };
    let max_w = input.content_width.max(0.0);
    let max_h = input.content_height.max(0.0);

    let raw_x = input.content_offset_x + spec.x * zoom;
    let raw_w = spec.width * zoom;
    let raw_h = spec.height * zoom;
    let raw_y = if input.is_flipped {
        input.content_offset_y + spec.y * zoom
    } else {
        max_h - (input.content_offset_y + (spec.y + spec.height) * zoom)
    };

    let x = raw_x.clamp(0.0, max_w);
    let y = raw_y.clamp(0.0, max_h);
    let width = raw_w.clamp(0.0, (max_w - x).max(0.0));
    let height = raw_h.clamp(0.0, (max_h - y).max(0.0));
    let corner_radius = (spec.corner_radius * zoom).clamp(0.0, 64.0);

    Ok(CalibratedRect {
        x,
        y,
        width,
        height,
        corner_radius,
    })
}

pub fn detect_capabilities(prefs: &PrefsStore) -> GlassCapabilities {
    let probe = platform::probe_platform();
    let native_glass_disabled = prefs.get().disable_native_glass || is_native_glass_env_disabled();
    let backend = resolve_backend(probe, native_glass_disabled);

    GlassCapabilities {
        backend,
        platform: probe.platform,
        os_major_version: probe.os_major_version,
        reduce_transparency: probe.reduce_transparency,
        native_glass_disabled,
        supports_liquid_glass: probe.platform == PlatformKind::Macos
            && probe.os_major_version >= 26
            && probe.has_liquid_glass_class,
    }
}

/// Applies initial native glass backing to a newly created window.
pub fn apply_window_glass(
    window: &WebviewWindow,
    prefs: &PrefsStore,
) -> DesktopResult<GlassCapabilities> {
    let caps = detect_capabilities(prefs);
    let is_overlay = is_overlay_window_label(window.label());
    platform::apply_window_backing(window, caps.backend, is_overlay)?;
    Ok(caps)
}

#[tauri::command]
pub fn glass_get_capabilities(
    window: WebviewWindow,
    prefs: State<'_, PrefsStore>,
) -> DesktopResult<GlassCapabilities> {
    if !is_registered_window_label(window.label()) {
        return Err(DesktopError::forbidden_window(
            window.label(),
            "glass_get_capabilities",
        ));
    }
    Ok(detect_capabilities(&prefs))
}

#[tauri::command]
pub fn glass_set_enabled(
    app: AppHandle,
    window: WebviewWindow,
    prefs: State<'_, PrefsStore>,
    enabled: bool,
) -> DesktopResult<GlassCapabilities> {
    ensure_main_window(&window, "glass_set_enabled")?;
    prefs.set_disable_native_glass(!enabled)?;

    let caps = detect_capabilities(&prefs);
    for (label, win) in app.webview_windows() {
        // BotDock windows are transparent and draw their own glass; a native backing would show as a stray rectangle.
        if label.starts_with("botdock-") {
            continue;
        }
        if is_registered_window_label(&label) {
            let is_overlay = is_overlay_window_label(&label);
            let _ = platform::apply_window_backing(&win, caps.backend, is_overlay);
        }
    }

    Ok(caps)
}

#[tauri::command]
pub fn glass_sync_regions(
    window: WebviewWindow,
    prefs: State<'_, PrefsStore>,
    regions: Vec<GlassRegionSpec>,
) -> DesktopResult<()> {
    if !is_registered_window_label(window.label()) {
        return Err(DesktopError::forbidden_window(
            window.label(),
            "glass_sync_regions",
        ));
    }
    if regions.len() > ALLOWED_NATIVE_REGION_IDS.len() {
        return Err(DesktopError::invalid_input(
            "Too many native glass regions requested",
        ));
    }
    for region in &regions {
        validate_region_spec(region)?;
    }

    let caps = detect_capabilities(&prefs);
    if caps.backend == GlassBackend::CssFallback {
        return Ok(());
    }

    platform::sync_regions(&window, caps.backend, &regions)
}

pub fn apply_window_theme(window: &WebviewWindow, theme: GlassThemeMode) -> DesktopResult<()> {
    platform::apply_window_theme(window, theme)
}

#[tauri::command]
pub fn glass_set_theme(
    app: AppHandle,
    window: WebviewWindow,
    theme: GlassThemeMode,
) -> DesktopResult<()> {
    ensure_main_window(&window, "glass_set_theme")?;
    for (label, win) in app.webview_windows() {
        if is_registered_window_label(&label) || is_bot_screen_window_label(&label) {
            let _ = platform::apply_window_theme(&win, theme);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_platform_glass_backends_and_disable_switch_precedence() {
        let mac26 = PlatformProbe {
            platform: PlatformKind::Macos,
            os_major_version: 26,
            windows_build: 0,
            has_liquid_glass_class: true,
            reduce_transparency: false,
        };
        assert_eq!(resolve_backend(mac26, false), GlassBackend::LiquidGlass);
        assert_eq!(resolve_backend(mac26, true), GlassBackend::CssFallback);

        let mac27_reduce = PlatformProbe {
            os_major_version: 27,
            reduce_transparency: true,
            ..mac26
        };
        assert_eq!(
            resolve_backend(mac27_reduce, false),
            GlassBackend::CssFallback
        );

        let mac15 = PlatformProbe {
            os_major_version: 15,
            has_liquid_glass_class: false,
            ..mac26
        };
        assert_eq!(resolve_backend(mac15, false), GlassBackend::VisualEffect);

        let win11 = PlatformProbe {
            platform: PlatformKind::Windows,
            os_major_version: 11,
            windows_build: 22631,
            has_liquid_glass_class: false,
            reduce_transparency: false,
        };
        assert_eq!(resolve_backend(win11, false), GlassBackend::Mica);
        assert_eq!(resolve_backend(win11, true), GlassBackend::CssFallback);

        let win10 = PlatformProbe {
            windows_build: 19045,
            ..win11
        };
        assert_eq!(resolve_backend(win10, false), GlassBackend::CssFallback);

        let linux = PlatformProbe {
            platform: PlatformKind::Linux,
            os_major_version: 6,
            windows_build: 0,
            has_liquid_glass_class: false,
            reduce_transparency: false,
        };
        assert_eq!(resolve_backend(linux, false), GlassBackend::CssFallback);
    }

    #[test]
    fn enforces_native_region_allowlist_and_rejects_in_page_capsules() {
        let valid = GlassRegionSpec {
            id: "sidebar".into(),
            x: 0.0,
            y: 0.0,
            width: 256.0,
            height: 800.0,
            corner_radius: 12.0,
            variant: GlassVariant::Regular,
            visible: true,
        };
        assert!(validate_region_spec(&valid).is_ok());

        let disallowed = GlassRegionSpec {
            id: "composer_capsule".into(),
            ..valid.clone()
        };
        assert_eq!(
            validate_region_spec(&disallowed).unwrap_err().code,
            "INVALID_INPUT"
        );

        let nan_rect = GlassRegionSpec {
            width: f64::NAN,
            ..valid
        };
        assert_eq!(
            validate_region_spec(&nan_rect).unwrap_err().code,
            "INVALID_INPUT"
        );
    }

    #[test]
    fn calibrates_coordinates_with_zoom_offset_and_flipped_axes() {
        let spec = GlassRegionSpec {
            id: "sidebar".into(),
            x: 10.0,
            y: 20.0,
            width: 200.0,
            height: 400.0,
            corner_radius: 12.0,
            variant: GlassVariant::Regular,
            visible: true,
        };

        // Non-flipped AppKit (origin at bottom-left) with 1.25x zoom and content offset
        let unflipped = calibrate_region_to_appkit(
            &spec,
            CoordinateCalibrationInput {
                webview_zoom: 1.25,
                content_offset_x: 4.0,
                content_offset_y: 8.0,
                content_width: 1200.0,
                content_height: 800.0,
                is_flipped: false,
            },
        )
        .unwrap();
        assert!((unflipped.x - 16.5).abs() < 1e-6);
        assert!((unflipped.width - 250.0).abs() < 1e-6);
        assert!((unflipped.height - 500.0).abs() < 1e-6);
        // 800 - (8 + (20 + 400) * 1.25) = 800 - 533 = 267
        assert!((unflipped.y - 267.0).abs() < 1e-6);
        assert!((unflipped.corner_radius - 15.0).abs() < 1e-6);

        // Flipped coordinate view (origin at top-left)
        let flipped = calibrate_region_to_appkit(
            &spec,
            CoordinateCalibrationInput {
                webview_zoom: 1.25,
                content_offset_x: 4.0,
                content_offset_y: 8.0,
                content_width: 1200.0,
                content_height: 800.0,
                is_flipped: true,
            },
        )
        .unwrap();
        // 8 + 20 * 1.25 = 33
        assert!((flipped.y - 33.0).abs() < 1e-6);

        // Clamps oversized rectangles cleanly inside content bounds
        let oversized = GlassRegionSpec {
            id: "window_frame".into(),
            x: 100.0,
            y: 0.0,
            width: 5000.0,
            height: 5000.0,
            corner_radius: 60.0,
            variant: GlassVariant::Clear,
            visible: true,
        };
        let clamped = calibrate_region_to_appkit(
            &oversized,
            CoordinateCalibrationInput {
                webview_zoom: 1.5,
                content_offset_x: 0.0,
                content_offset_y: 0.0,
                content_width: 1000.0,
                content_height: 700.0,
                is_flipped: true,
            },
        )
        .unwrap();
        assert_eq!(clamped.x, 150.0);
        assert_eq!(clamped.width, 850.0);
        assert_eq!(clamped.height, 700.0);
        assert_eq!(clamped.corner_radius, 64.0);
    }
}
