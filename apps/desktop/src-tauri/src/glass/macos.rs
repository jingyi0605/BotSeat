use std::ffi::c_void;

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
use crate::window::is_overlay_window_label;

const GLASS_BACKING_PREFIX: &str = "botseat.glass.";
const GLASS_ROOT_ID: &str = "botseat.glass.root";
const GLASS_BACKDROP_ID: &str = "botseat.glass.backdrop";
/// Extra inward bleed for macOS 26+ `NSGlassEffectView` so its inner specular rim stays hidden
/// behind the opaque canvas backdrop instead of refracting next to the sidebar/inspector divider.
const LIQUID_GLASS_EDGE_BLEED: f64 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct RectF64 {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl RectF64 {
    fn to_ns_rect(self) -> NSRect {
        NSRect::new(
            NSPoint::new(self.x, self.y),
            NSSize::new(self.width, self.height),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RegionLayoutPlan {
    glass_frames: Vec<(String, RectF64)>,
    backdrop_frame: Option<RectF64>,
}

/// Computes native glass frames (snapped to live content bounds with inward Liquid Glass bleed)
/// and the opaque canvas backdrop covering the remaining non-glass window area.
fn compute_region_layout(
    backend: GlassBackend,
    bounds_width: f64,
    bounds_height: f64,
    is_overlay: bool,
    calibrated_regions: &[(String, super::CalibratedRect)],
) -> RegionLayoutPlan {
    let max_w = bounds_width.max(0.0);
    let max_h = bounds_height.max(0.0);
    let bleed = if backend == GlassBackend::LiquidGlass {
        LIQUID_GLASS_EDGE_BLEED
    } else {
        0.0
    };

    let mut glass_frames = Vec::with_capacity(calibrated_regions.len());
    let mut left_seam: Option<f64> = None;
    let mut right_seam: Option<f64> = None;
    let mut top_inset: f64 = 0.0;
    let mut has_overlay_root = false;

    for (id, rect) in calibrated_regions {
        match id.as_str() {
            "sidebar" => {
                let x = rect.x.clamp(0.0, max_w);
                let visible_w = rect.width.clamp(0.0, (max_w - x).max(0.0));
                left_seam = Some((x + visible_w).clamp(0.0, max_w));
                let native_w = (visible_w + bleed).clamp(0.0, (max_w - x).max(0.0));
                glass_frames.push((
                    id.clone(),
                    RectF64 {
                        x,
                        y: 0.0,
                        width: native_w,
                        height: max_h,
                    },
                ));
            }
            "inspector" => {
                let visible_w = rect.width.clamp(0.0, max_w);
                right_seam = Some((max_w - visible_w).clamp(0.0, max_w));
                let native_w = (visible_w + bleed).clamp(0.0, max_w);
                let native_x = (max_w - native_w).max(0.0);
                glass_frames.push((
                    id.clone(),
                    RectF64 {
                        x: native_x,
                        y: 0.0,
                        width: native_w,
                        height: max_h,
                    },
                ));
            }
            "titlebar" => {
                top_inset = top_inset.max(rect.height.clamp(0.0, max_h));
                glass_frames.push((
                    id.clone(),
                    RectF64 {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: rect.height,
                    },
                ));
            }
            "overlay_root" => {
                has_overlay_root = true;
                glass_frames.push((
                    id.clone(),
                    RectF64 {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: rect.height,
                    },
                ));
            }
            _ => {
                glass_frames.push((
                    id.clone(),
                    RectF64 {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: rect.height,
                    },
                ));
            }
        }
    }

    let backdrop_frame = if is_overlay || has_overlay_root {
        None
    } else {
        let backdrop_left = left_seam.unwrap_or(0.0);
        let backdrop_right = right_seam.unwrap_or(max_w).max(backdrop_left);
        let backdrop_w = (backdrop_right - backdrop_left).max(0.0);
        let backdrop_h = (max_h - top_inset).max(0.0);
        Some(RectF64 {
            x: backdrop_left,
            y: 0.0,
            width: backdrop_w,
            height: backdrop_h,
        })
    };

    RegionLayoutPlan {
        glass_frames,
        backdrop_frame,
    }
}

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

            if backend == GlassBackend::CssFallback {
                ns_window.setOpaque(true);
                let bg = NSColor::windowBackgroundColor();
                ns_window.setBackgroundColor(Some(&bg));
            } else {
                ns_window.setOpaque(false);
                let clear = NSColor::clearColor();
                ns_window.setBackgroundColor(Some(&clear));
                insert_root_glass(mtm, ns_window, &content_view, backend, is_overlay);
            }
        })
        .map_err(|e| DesktopError::glass(format!("Failed to schedule macOS glass update: {e}")))
}

/// Inserts the full-window glass sheet that tracks the content view's size.
fn insert_root_glass(
    mtm: MainThreadMarker,
    ns_window: &NSWindow,
    content_view: &NSView,
    backend: GlassBackend,
    is_overlay: bool,
) {
    let bounds = content_view.bounds();
    let full_size =
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    let liquid = if backend == GlassBackend::LiquidGlass {
        let variant = if is_overlay {
            GlassVariant::Clear
        } else {
            GlassVariant::Regular
        };
        create_liquid_glass_view(
            bounds,
            variant,
            0.0,
            is_overlay,
            &ns_window.effectiveAppearance(),
        )
    } else {
        None
    };
    // NSVisualEffectView backs macOS < 26 and is the runtime fallback if Liquid Glass init fails.
    let view = liquid.unwrap_or_else(|| create_visual_effect_view(mtm, bounds, is_overlay));
    set_view_identifier(&view, GLASS_ROOT_ID);
    view.setAutoresizingMask(full_size);
    insert_below_webview(content_view, &view);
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

            let is_overlay = is_overlay_window_label(win_clone.label());

            // A visible window_frame (or no regions) means one continuous full-window sheet.
            // Recreate it if a previous region layout replaced it.
            if regions_owned.is_empty()
                || regions_owned
                    .iter()
                    .any(|r| r.id == "window_frame" && r.visible)
            {
                if !has_glass_view(&content_view, GLASS_ROOT_ID) {
                    remove_tagged_glass_views(&content_view);
                    insert_root_glass(mtm, ns_window, &content_view, backend, is_overlay);
                }
                return;
            }

            let mut calibrated_regions = Vec::new();
            for region in &regions_owned {
                if !region.visible {
                    continue;
                }
                if let Ok(rect) = calibrate_region_to_appkit(region, calibration) {
                    calibrated_regions.push((region.id.clone(), rect));
                }
            }

            let plan = compute_region_layout(
                backend,
                bounds.size.width,
                bounds.size.height,
                is_overlay,
                &calibrated_regions,
            );

            // Keep sheets that stay in the layout (only their frame is refreshed) so adding or
            // removing one region never rebuilds the others mid-animation.
            let mut wanted: Vec<String> = calibrated_regions
                .iter()
                .map(|(id, _)| format!("{GLASS_BACKING_PREFIX}region.{id}"))
                .collect();
            if plan.backdrop_frame.is_some() {
                wanted.push(GLASS_BACKDROP_ID.to_string());
            }
            remove_tagged_glass_views_except(&content_view, &wanted);

            let appearance = ns_window.effectiveAppearance();

            for ((id, rect), (_, native_rect)) in
                calibrated_regions.iter().zip(plan.glass_frames.iter())
            {
                let frame = native_rect.to_ns_rect();
                let id_tag = format!("{GLASS_BACKING_PREFIX}region.{id}");
                if let Some(existing) = find_glass_view(&content_view, &id_tag) {
                    existing.setFrame(frame);
                    continue;
                }
                let variant = regions_owned
                    .iter()
                    .find(|r| &r.id == id && r.visible)
                    .map(|r| r.variant)
                    .unwrap_or_default();
                if backend == GlassBackend::LiquidGlass {
                    let region_is_overlay = id == "overlay_root";
                    if let Some(view) = create_liquid_glass_view(
                        frame,
                        variant,
                        rect.corner_radius,
                        region_is_overlay,
                        &appearance,
                    ) {
                        set_view_identifier(&view, &id_tag);
                        if let Some(mask) = region_autoresizing(id) {
                            view.setAutoresizingMask(mask);
                        }
                        insert_below_webview(&content_view, &view);
                    }
                } else {
                    let view = create_visual_effect_view(mtm, frame, id == "overlay_root");
                    set_view_identifier(&view, &id_tag);
                    if let Some(mask) = region_autoresizing(id) {
                        view.setAutoresizingMask(mask);
                    }
                    insert_below_webview(&content_view, &view);
                }
            }

            if let Some(backdrop_rect) = plan.backdrop_frame {
                let frame = backdrop_rect.to_ns_rect();
                if let Some(existing) = find_glass_view(&content_view, GLASS_BACKDROP_ID) {
                    existing.setFrame(frame);
                    apply_canvas_backdrop_color(&existing, &appearance);
                } else {
                    let view = create_canvas_backdrop_view(mtm, frame);
                    insert_backdrop_below_webview(&content_view, &view);
                    apply_canvas_backdrop_color(&view, &appearance);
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

fn is_dark_appearance(appearance: &NSAppearance) -> bool {
    let dark = ns_string!("NSAppearanceNameDarkAqua");
    let names = NSArray::from_slice(&[ns_string!("NSAppearanceNameAqua"), dark]);
    appearance
        .bestMatchFromAppearancesWithNames(&names)
        .as_deref()
        == Some(dark)
}

/// AppKit resolves both explicit and inherited appearances to the same two tints.
fn glass_tint(appearance: &NSAppearance) -> Retained<NSColor> {
    if is_dark_appearance(appearance) {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.085, 0.10, 0.38)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.97, 0.975, 0.985, 0.34)
    }
}

/// Opaque canvas backing color matching `--bg-canvas-elevated` (`#ffffff` / `#16171b`) in
/// `apps/desktop/src/styles/tokens.css`, keeping non-glass regions solid while WKWebView resizes.
fn canvas_backdrop_color(appearance: &NSAppearance) -> Retained<NSColor> {
    if is_dark_appearance(appearance) {
        NSColor::colorWithSRGBRed_green_blue_alpha(22.0 / 255.0, 23.0 / 255.0, 27.0 / 255.0, 1.0)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0)
    }
}

fn create_canvas_backdrop_view(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
    view.setWantsLayer(true);
    set_view_identifier(&view, GLASS_BACKDROP_ID);
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    view
}

fn apply_canvas_backdrop_color(view: &NSView, appearance: &NSAppearance) {
    view.setWantsLayer(true);
    let color = canvas_backdrop_color(appearance);
    // SAFETY: Standard AppKit layer-backed `NSView` + `NSColor.CGColor` selectors on main thread.
    unsafe {
        let mut layer: Option<Retained<AnyObject>> = msg_send![view, layer];
        if layer.is_none() {
            let made: Option<Retained<AnyObject>> = msg_send![view, makeBackingLayer];
            if let Some(ref made_layer) = made {
                let _: () = msg_send![view, setLayer: &**made_layer];
            }
            layer = made;
        }
        if let Some(layer) = layer {
            let cg_color: *const c_void = msg_send![&*color, CGColor];
            let _: () = msg_send![&*layer, setBackgroundColor: cg_color];
        }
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
    let overlay_region = format!("{GLASS_BACKING_PREFIX}region.overlay_root");
    let subviews = content_view.subviews();
    let count = subviews.count();
    for idx in 0..count {
        let subview = subviews.objectAtIndex(idx);
        let id: Option<Retained<NSString>> = unsafe { msg_send![&*subview, identifier] };
        if let Some(id_str) = id {
            let id_str = id_str.to_string();
            if id_str == GLASS_BACKDROP_ID {
                apply_canvas_backdrop_color(&subview, appearance);
            } else if id_str.starts_with(GLASS_BACKING_PREFIX) && id_str != overlay_region {
                apply_glass_tint(&subview, appearance);
            }
        }
    }
}

fn has_glass_view(content_view: &NSView, identifier: &str) -> bool {
    find_glass_view(content_view, identifier).is_some()
}

/// Keeps region sheets glued to their window edges while the window resizes
/// (AppKit content views are bottom-left origin, so "top-anchored" means a flexible bottom margin).
fn region_autoresizing(region_id: &str) -> Option<NSAutoresizingMaskOptions> {
    match region_id {
        "sidebar" => Some(
            NSAutoresizingMaskOptions::ViewHeightSizable
                | NSAutoresizingMaskOptions::ViewMaxXMargin,
        ),
        "inspector" => Some(
            NSAutoresizingMaskOptions::ViewHeightSizable
                | NSAutoresizingMaskOptions::ViewMinXMargin,
        ),
        "titlebar" => Some(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        ),
        _ => None,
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
    remove_tagged_glass_views_except(content_view, &[]);
}

fn find_glass_view(content_view: &NSView, identifier: &str) -> Option<Retained<NSView>> {
    let subviews = content_view.subviews();
    (0..subviews.count())
        .map(|idx| subviews.objectAtIndex(idx))
        .find(|subview| {
            let id: Option<Retained<NSString>> = unsafe { msg_send![&**subview, identifier] };
            id.is_some_and(|id| id.to_string() == identifier)
        })
}

fn remove_tagged_glass_views_except(content_view: &NSView, keep: &[String]) {
    let subviews = content_view.subviews();
    let count = subviews.count();
    let mut to_remove: Vec<Retained<NSView>> = Vec::new();

    for idx in 0..count {
        let subview = subviews.objectAtIndex(idx);
        // SAFETY: `identifier` returns `Option<Retained<NSString>>` on NSView.
        let id: Option<Retained<NSString>> = unsafe { msg_send![&*subview, identifier] };
        if let Some(id_str) = id {
            let id_str = id_str.to_string();
            if id_str.starts_with(GLASS_BACKING_PREFIX) && !keep.contains(&id_str) {
                to_remove.push(subview);
            }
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

/// Places the opaque canvas backdrop above the native glass strips (covering their inner Liquid
/// Glass bleed) while keeping it strictly below WKWebView.
fn insert_backdrop_below_webview(content_view: &NSView, backdrop_view: &NSView) {
    let subviews = content_view.subviews();
    let first_non_glass = (0..subviews.count())
        .map(|idx| subviews.objectAtIndex(idx))
        .find(|subview| {
            let id: Option<Retained<NSString>> = unsafe { msg_send![&**subview, identifier] };
            !id.is_some_and(|id| id.to_string().starts_with(GLASS_BACKING_PREFIX))
        });

    if let Some(anchor) = first_non_glass {
        content_view.addSubview_positioned_relativeTo(
            backdrop_view,
            NSWindowOrderingMode::Below,
            Some(&anchor),
        );
    } else {
        content_view.addSubview(backdrop_view);
    }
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
    fn canvas_backdrop_matches_elevated_canvas_tokens_for_light_and_dark() {
        let color =
            |name: &NSString| canvas_backdrop_color(&NSAppearance::appearanceNamed(name).unwrap());
        let light = color(ns_string!("NSAppearanceNameAqua"));
        let dark = color(ns_string!("NSAppearanceNameDarkAqua"));
        assert_eq!(
            light,
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0)
        );
        assert_eq!(
            dark,
            NSColor::colorWithSRGBRed_green_blue_alpha(
                22.0 / 255.0,
                23.0 / 255.0,
                27.0 / 255.0,
                1.0
            )
        );
        assert_eq!(color(ns_string!("NSAppearanceNameVibrantLight")), light);
        assert_eq!(color(ns_string!("NSAppearanceNameVibrantDark")), dark);
    }

    #[test]
    fn region_layout_covers_full_window_width_and_tucks_liquid_glass_bleed_under_backdrop() {
        let sidebar = super::super::CalibratedRect {
            x: 0.0,
            y: 0.0,
            width: 256.0,
            height: 820.0, // deliberately stale vs live 900pt content height
            corner_radius: 0.0,
        };
        let inspector = super::super::CalibratedRect {
            x: 960.0,
            y: 0.0,
            width: 360.0,
            height: 820.0,
            corner_radius: 0.0,
        };

        // Sidebar only under Liquid Glass: 256+24=280pt glass sheet tucked behind 256..1320 backdrop
        let liquid_sidebar = compute_region_layout(
            GlassBackend::LiquidGlass,
            1320.0,
            900.0,
            false,
            &[("sidebar".into(), sidebar)],
        );
        assert_eq!(
            liquid_sidebar.glass_frames,
            vec![(
                "sidebar".into(),
                RectF64 {
                    x: 0.0,
                    y: 0.0,
                    width: 280.0,
                    height: 900.0,
                }
            )]
        );
        assert_eq!(
            liquid_sidebar.backdrop_frame,
            Some(RectF64 {
                x: 256.0,
                y: 0.0,
                width: 1064.0,
                height: 900.0,
            })
        );

        // Sidebar + inspector under Liquid Glass: both inner rims bleed 24pt behind 256..960 backdrop
        let liquid_both = compute_region_layout(
            GlassBackend::LiquidGlass,
            1320.0,
            900.0,
            false,
            &[("sidebar".into(), sidebar), ("inspector".into(), inspector)],
        );
        assert_eq!(
            liquid_both.glass_frames[1],
            (
                "inspector".into(),
                RectF64 {
                    x: 936.0,
                    y: 0.0,
                    width: 384.0,
                    height: 900.0,
                }
            )
        );
        assert_eq!(
            liquid_both.backdrop_frame,
            Some(RectF64 {
                x: 256.0,
                y: 0.0,
                width: 704.0,
                height: 900.0,
            })
        );

        // VisualEffect (macOS 14-15) needs no Liquid Glass bleed, while still covering 100% of bounds
        let ve_sidebar = compute_region_layout(
            GlassBackend::VisualEffect,
            1320.0,
            900.0,
            false,
            &[("sidebar".into(), sidebar)],
        );
        assert_eq!(ve_sidebar.glass_frames[0].1.width, 256.0);
        assert_eq!(
            ve_sidebar.backdrop_frame,
            Some(RectF64 {
                x: 256.0,
                y: 0.0,
                width: 1064.0,
                height: 900.0,
            })
        );

        // Overlay windows never mount an opaque canvas backdrop
        let overlay = compute_region_layout(
            GlassBackend::LiquidGlass,
            452.0,
            300.0,
            true,
            &[(
                "overlay_root".into(),
                super::super::CalibratedRect {
                    x: 0.0,
                    y: 0.0,
                    width: 452.0,
                    height: 300.0,
                    corner_radius: 16.0,
                },
            )],
        );
        assert_eq!(overlay.backdrop_frame, None);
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
