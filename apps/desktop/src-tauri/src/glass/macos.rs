use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAutoresizingMaskOptions, NSColor, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowOrderingMode, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSNumber, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, ns_string,
};
use tauri::WebviewWindow;
use tracing::{info, warn};

use super::{
    CoordinateCalibrationInput, GlassBackend, GlassRegionSpec, GlassThemeMode, GlassVariant,
    PlatformKind, PlatformProbe, calibrate_region_to_appkit,
};
use crate::error::{DesktopError, DesktopResult};

const GLASS_BACKING_PREFIX: &str = "botseat.glass.";
const GLASS_ROOT_ID: &str = "botseat.glass.root";

pub fn probe_platform() -> PlatformProbe {
    let os_version = NSProcessInfo::processInfo().operatingSystemVersion();
    let major = os_version.majorVersion.max(0) as u32;
    let has_liquid_glass_class = AnyClass::get(c"NSGlassEffectView").is_some();
    let reduce_transparency =
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency();

    PlatformProbe {
        platform: PlatformKind::Macos,
        os_major_version: major,
        windows_build: 0,
        has_liquid_glass_class,
        reduce_transparency,
    }
}

pub fn apply_window_backing(
    window: &WebviewWindow,
    backend: GlassBackend,
    is_overlay: bool,
) -> DesktopResult<()> {
    let win_clone = window.clone();
    window
        .run_on_main_thread(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                warn!("apply_window_backing invoked off main thread");
                return;
            };
            let Ok(ns_win_ptr) = win_clone.ns_window() else {
                return;
            };
            // SAFETY: Tauri guarantees `ns_window()` returns a valid `NSWindow` pointer
            // on macOS for the lifetime of this main-thread closure.
            let ns_window = unsafe { &*(ns_win_ptr as *const NSWindow) };
            let Some(content_view) = ns_window.contentView() else {
                return;
            };

            remove_tagged_glass_views(&content_view);

            let transparent_webview = !matches!(backend, GlassBackend::CssFallback);
            set_webview_draws_background(&content_view, !transparent_webview);

            info!(
                ?backend,
                is_overlay, transparent_webview, "Applying macOS native window glass backing"
            );

            match backend {
                GlassBackend::CssFallback => {
                    ns_window.setOpaque(true);
                    let bg = NSColor::windowBackgroundColor();
                    ns_window.setBackgroundColor(Some(&bg));
                }
                GlassBackend::LiquidGlass => {
                    ns_window.setOpaque(false);
                    let clear = NSColor::clearColor();
                    ns_window.setBackgroundColor(Some(&clear));

                    let bounds = content_view.bounds();
                    let variant = if is_overlay {
                        GlassVariant::Clear
                    } else {
                        GlassVariant::Regular
                    };
                    if let Some(glass_view) = create_liquid_glass_view(
                        bounds,
                        variant,
                        0.0,
                        is_overlay,
                        &ns_window.effectiveAppearance(),
                    ) {
                        set_view_identifier(&glass_view, GLASS_ROOT_ID);
                        glass_view.setAutoresizingMask(
                            NSAutoresizingMaskOptions::ViewWidthSizable
                                | NSAutoresizingMaskOptions::ViewHeightSizable,
                        );
                        insert_below_webview(&content_view, &glass_view);
                    } else {
                        // Safe runtime fallback to NSVisualEffectView if runtime init fails.
                        let fallback = create_visual_effect_view(mtm, bounds, is_overlay);
                        set_view_identifier(&fallback, GLASS_ROOT_ID);
                        insert_below_webview(&content_view, &fallback);
                    }
                }
                GlassBackend::VisualEffect | GlassBackend::Mica => {
                    ns_window.setOpaque(false);
                    let clear = NSColor::clearColor();
                    ns_window.setBackgroundColor(Some(&clear));

                    let bounds = content_view.bounds();
                    let effect_view = create_visual_effect_view(mtm, bounds, is_overlay);
                    set_view_identifier(&effect_view, GLASS_ROOT_ID);
                    insert_below_webview(&content_view, &effect_view);
                }
            }
        })
        .map_err(|e| DesktopError::glass(format!("Failed to schedule macOS glass update: {e}")))
}

pub fn sync_regions(
    window: &WebviewWindow,
    backend: GlassBackend,
    regions: &[GlassRegionSpec],
) -> DesktopResult<()> {
    let win_clone = window.clone();
    let regions_owned = regions.to_vec();
    window
        .run_on_main_thread(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let Ok(ns_win_ptr) = win_clone.ns_window() else {
                return;
            };
            // SAFETY: Valid NSWindow pointer on main thread.
            let ns_window = unsafe { &*(ns_win_ptr as *const NSWindow) };
            let Some(content_view) = ns_window.contentView() else {
                return;
            };

            let bounds = content_view.bounds();
            let is_flipped = content_view.isFlipped();
            let calibration = CoordinateCalibrationInput {
                webview_zoom: 1.0,
                content_offset_x: 0.0,
                content_offset_y: 0.0,
                content_width: bounds.size.width,
                content_height: bounds.size.height,
                is_flipped,
            };

            // If full window_frame is active, keep the single full-window root glass view
            // (eliminates any AppKit/WKWebView seam tearing during sidebar resize).
            if regions_owned.is_empty()
                || regions_owned
                    .iter()
                    .any(|r| r.id == "window_frame" && r.visible)
            {
                return;
            }

            remove_tagged_glass_views(&content_view);

            for region in &regions_owned {
                if !region.visible {
                    continue;
                }
                let Ok(rect) = calibrate_region_to_appkit(region, calibration) else {
                    continue;
                };
                let frame = NSRect::new(
                    NSPoint::new(rect.x, rect.y),
                    NSSize::new(rect.width, rect.height),
                );
                let id_tag = format!("{GLASS_BACKING_PREFIX}region.{}", region.id);
                if backend == GlassBackend::LiquidGlass {
                    let region_is_overlay = region.id == "overlay_root";
                    if let Some(view) = create_liquid_glass_view(
                        frame,
                        region.variant,
                        rect.corner_radius,
                        region_is_overlay,
                        &ns_window.effectiveAppearance(),
                    ) {
                        set_view_identifier(&view, &id_tag);
                        insert_below_webview(&content_view, &view);
                    }
                } else {
                    let view = create_visual_effect_view(mtm, frame, region.id == "overlay_root");
                    set_view_identifier(&view, &id_tag);
                    insert_below_webview(&content_view, &view);
                }
            }
        })
        .map_err(|e| DesktopError::glass(format!("Failed to sync macOS glass regions: {e}")))
}

pub fn apply_window_theme(window: &WebviewWindow, theme: GlassThemeMode) -> DesktopResult<()> {
    let win_clone = window.clone();
    window
        .run_on_main_thread(move || {
            let Ok(ns_win_ptr) = win_clone.ns_window() else {
                return;
            };
            // SAFETY: Valid NSWindow pointer on main thread.
            let ns_window = unsafe { &*(ns_win_ptr as *const NSWindow) };
            let appearance = match theme {
                GlassThemeMode::Light => {
                    NSAppearance::appearanceNamed(ns_string!("NSAppearanceNameAqua"))
                }
                GlassThemeMode::Dark => {
                    NSAppearance::appearanceNamed(ns_string!("NSAppearanceNameDarkAqua"))
                }
                GlassThemeMode::System => None,
            };
            ns_window.setAppearance(appearance.as_deref());
            if let Some(content_view) = ns_window.contentView() {
                update_tagged_glass_tint(&content_view, &ns_window.effectiveAppearance());
            }
        })
        .map_err(|e| DesktopError::glass(format!("Failed to apply macOS appearance: {e}")))
}

fn create_liquid_glass_view(
    frame: NSRect,
    variant: GlassVariant,
    corner_radius: f64,
    is_overlay: bool,
    appearance: &NSAppearance,
) -> Option<Retained<NSView>> {
    let cls = AnyClass::get(c"NSGlassEffectView")?;
    // SAFETY: `NSGlassEffectView` inherits from `NSView` on macOS 26+. We check
    // selector availability before invoking optional setters (`setStyle:`, `setCornerRadius:`, `setTintColor:`).
    unsafe {
        let alloc: *mut AnyObject = msg_send![cls, alloc];
        if alloc.is_null() {
            return None;
        }
        let view_ptr: *mut NSView = msg_send![alloc, initWithFrame: frame];
        let view = Retained::from_raw(view_ptr)?;

        let style_sel = sel!(setStyle:);
        let responds_style: Bool = msg_send![&*view, respondsToSelector: style_sel];
        if responds_style.as_bool() {
            let style_val: isize = match variant {
                GlassVariant::Regular => 0,
                GlassVariant::Clear => 1,
            };
            let _: () = msg_send![&*view, setStyle: style_val];
        }

        if corner_radius > 0.0 {
            let radius_sel = sel!(setCornerRadius:);
            let responds_radius: Bool = msg_send![&*view, respondsToSelector: radius_sel];
            if responds_radius.as_bool() {
                let _: () = msg_send![&*view, setCornerRadius: corner_radius];
            }
        }

        if !is_overlay {
            apply_glass_tint(&view, appearance);
        }

        Some(view)
    }
}

/// AppKit resolves both explicit and inherited appearances to the same two tints.
fn glass_tint(appearance: &NSAppearance) -> Retained<NSColor> {
    let dark = ns_string!("NSAppearanceNameDarkAqua");
    let names = NSArray::from_slice(&[ns_string!("NSAppearanceNameAqua"), dark]);
    if appearance
        .bestMatchFromAppearancesWithNames(&names)
        .as_deref()
        == Some(dark)
    {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.085, 0.10, 0.38)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.97, 0.975, 0.985, 0.34)
    }
}

fn apply_glass_tint(view: &NSView, appearance: &NSAppearance) {
    let tint_sel = sel!(setTintColor:);
    let responds: Bool = unsafe { msg_send![view, respondsToSelector: tint_sel] };
    if !responds.as_bool() {
        return;
    }

    let tint = glass_tint(appearance);
    unsafe {
        let _: () = msg_send![view, setTintColor: &*tint];
    }
}

fn update_tagged_glass_tint(content_view: &NSView, appearance: &NSAppearance) {
    let subviews = content_view.subviews();
    let count = subviews.count();
    for idx in 0..count {
        let subview = subviews.objectAtIndex(idx);
        let id: Option<Retained<NSString>> = unsafe { msg_send![&*subview, identifier] };
        if let Some(id_str) = id
            && id_str.to_string() == GLASS_ROOT_ID
        {
            apply_glass_tint(&subview, appearance);
        }
    }
}

fn create_visual_effect_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    is_overlay: bool,
) -> Retained<NSView> {
    let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    view.setMaterial(if is_overlay {
        NSVisualEffectMaterial::HUDWindow
    } else {
        NSVisualEffectMaterial::Sidebar
    });
    view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    view.setState(NSVisualEffectState::Active);
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    // Upcast Retained<NSVisualEffectView> -> Retained<NSView>
    Retained::into_super(view)
}

fn set_view_identifier(view: &NSView, id: &str) {
    let ns_id = NSString::from_str(id);
    // SAFETY: `setIdentifier:` is a standard NSUserInterfaceItemIdentification setter on NSView.
    unsafe {
        let _: () = msg_send![view, setIdentifier: &*ns_id];
    }
}

fn remove_tagged_glass_views(content_view: &NSView) {
    let subviews = content_view.subviews();
    let count = subviews.count();
    let mut to_remove: Vec<Retained<NSView>> = Vec::new();

    for idx in 0..count {
        let subview = subviews.objectAtIndex(idx);
        // SAFETY: `identifier` returns `Option<Retained<NSString>>` on NSView.
        let id: Option<Retained<NSString>> = unsafe { msg_send![&*subview, identifier] };
        if let Some(id_str) = id
            && id_str.to_string().starts_with(GLASS_BACKING_PREFIX)
        {
            to_remove.push(subview);
        }
    }

    for view in to_remove {
        view.removeFromSuperview();
    }
}

fn insert_below_webview(content_view: &NSView, glass_view: &NSView) {
    let subviews = content_view.subviews();
    let first = if subviews.count() > 0 {
        Some(subviews.objectAtIndex(0))
    } else {
        None
    };

    content_view.addSubview_positioned_relativeTo(
        glass_view,
        NSWindowOrderingMode::Below,
        first.as_deref(),
    );
}

/// Ensures WKWebView inside `content_view` toggles its opaque white backing cleanly
/// whenever the user flips between Liquid Glass and Solid Fallback at runtime.
fn set_webview_draws_background(view: &NSView, draws_background: bool) {
    let subviews = view.subviews();
    let count = subviews.count();
    let key = ns_string!("drawsBackground");
    let val = NSNumber::new_bool(draws_background);

    for idx in 0..count {
        let subview = subviews.objectAtIndex(idx);
        // SAFETY: Check class name before KVC `setValue:forKey:` on WKWebView.
        let class_name: Retained<NSString> = unsafe { msg_send![&*subview, className] };
        if class_name.to_string().contains("WebView") {
            let kvc_sel = sel!(setValue:forKey:);
            let responds: Bool = unsafe { msg_send![&*subview, respondsToSelector: kvc_sel] };
            if responds.as_bool() {
                unsafe {
                    let _: () = msg_send![&*subview, setValue: &*val, forKey: key];
                }
            }
        }
        set_webview_draws_background(&subview, draws_background);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_uses_the_same_two_tints_for_standard_and_vibrant_appearances() {
        let tint = |name: &NSString| glass_tint(&NSAppearance::appearanceNamed(name).unwrap());
        let dark = tint(ns_string!("NSAppearanceNameDarkAqua"));
        let light = tint(ns_string!("NSAppearanceNameAqua"));
        assert_eq!(
            dark,
            NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.085, 0.10, 0.38)
        );
        assert_eq!(
            light,
            NSColor::colorWithSRGBRed_green_blue_alpha(0.97, 0.975, 0.985, 0.34)
        );
        assert_eq!(tint(ns_string!("NSAppearanceNameVibrantDark")), dark);
        assert_eq!(tint(ns_string!("NSAppearanceNameVibrantLight")), light);
    }

    #[test]
    fn probes_live_macos_version_and_liquid_glass_class() {
        let probe = probe_platform();
        assert_eq!(probe.platform, PlatformKind::Macos);
        assert!(probe.os_major_version >= 14);
        if probe.os_major_version >= 26 {
            assert!(
                probe.has_liquid_glass_class,
                "macOS 26+ runtime must expose NSGlassEffectView"
            );
        }
    }
}
