//! Creates floating overlay windows whose native macOS window is a genuine `NSPanel` from the
//! moment it is allocated.
//!
//! Tao always allocates `TaoWindow` (an `NSWindow` subclass), so non-activating overlays used to
//! be turned into panels afterwards with `object_setClass`. AppKit keys KVO registrations by the
//! receiver's class, so swapping the class of a live window leaves observers that can no longer
//! be removed: the window throws `NSRangeException` ("Cannot remove an observer ... because it is
//! not registered as an observer") when it is deallocated or loses certain subviews, and the
//! Objective-C exception aborts the Rust process ("Rust cannot catch foreign exceptions").
//!
//! Instead, `+[TaoWindow alloc]` is hooked once: inside [`build_overlay_panel_window`] it
//! allocates `BotSeatTaoPanel`, an `NSPanel` subclass carrying Tao's `focusable` ivar and Tao's
//! own `TaoWindow` methods. The window keeps one class for its whole lifetime, so KVO stays
//! consistent and Tao keeps working unchanged. Every other window is allocated as before.

use tauri::{AppHandle, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};

/// Builds an overlay window with `build`, making it a real `NSPanel` on macOS.
///
/// On macOS the window is created synchronously on the main thread (blocking the calling thread
/// until it exists). `build` must create exactly one window. Other platforms just call `build`.
pub fn build_overlay_panel_window<F>(app: &AppHandle, build: F) -> DesktopResult<WebviewWindow>
where
    F: FnOnce(&AppHandle) -> tauri::Result<WebviewWindow> + Send + 'static,
{
    #[cfg(target_os = "macos")]
    let built = if objc2::MainThreadMarker::new().is_some() {
        macos::build_as_panel(|| build(app))
    } else {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let handle = app.clone();
        app.run_on_main_thread(move || {
            let _ = tx.send(macos::build_as_panel(|| build(&handle)));
        })
        .map_err(|e| {
            DesktopError::internal(format!("Failed to schedule overlay window creation: {e}"))
        })?;
        rx.recv().map_err(|_| {
            DesktopError::internal("Overlay window creation was dropped by the main thread")
        })?
    };
    #[cfg(not(target_os = "macos"))]
    let built = build(app);

    let window = built
        .map_err(|e| DesktopError::internal(format!("Failed to create overlay window: {e}")))?;
    #[cfg(target_os = "macos")]
    if let Ok(raw) = window.ns_window() {
        tracing::info!(
            label = window.label(),
            native_class = macos::class_name(raw.cast()),
            "Created overlay window"
        );
    }
    Ok(window)
}

/// Whether the native window is an `NSPanel`.
#[cfg(target_os = "macos")]
pub fn is_native_panel(ns_window: *mut objc2::runtime::AnyObject) -> bool {
    macos::is_panel(ns_window)
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::Cell;
    use std::ptr;
    use std::sync::OnceLock;

    use objc2::ffi;
    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Imp, Sel};
    use objc2::{msg_send, sel};

    type AllocFn = unsafe extern "C-unwind" fn(&AnyClass, Sel) -> *mut AnyObject;

    struct PanelAlloc {
        tao_window: &'static AnyClass,
        panel: &'static AnyClass,
        original_alloc: AllocFn,
    }

    thread_local! {
        /// Set only on the main thread while an overlay panel is being built.
        static ALLOC_AS_PANEL: Cell<bool> = const { Cell::new(false) };
    }

    static PANEL_ALLOC: OnceLock<Option<PanelAlloc>> = OnceLock::new();

    /// Runs `build` so that the next `TaoWindow` allocated on this thread becomes a
    /// `BotSeatTaoPanel`. Must be called on the main thread, where Tao creates windows.
    pub(super) fn build_as_panel<T>(build: impl FnOnce() -> T) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                ALLOC_AS_PANEL.with(|flag| flag.set(false));
            }
        }

        let installed = PANEL_ALLOC.get_or_init(install).is_some();
        if !installed {
            tracing::warn!("NSPanel allocation hook unavailable; overlay uses a regular window");
        }
        ALLOC_AS_PANEL.with(|flag| flag.set(installed));
        let _reset = Reset;
        build()
    }

    pub(super) fn class_name(object: *const AnyObject) -> String {
        if object.is_null() {
            return String::new();
        }
        let name = unsafe { std::ffi::CStr::from_ptr(ffi::object_getClassName(object)) };
        name.to_string_lossy().into_owned()
    }

    pub(super) fn is_panel(ns_window: *mut AnyObject) -> bool {
        let Some(panel_cls) = AnyClass::get(c"NSPanel") else {
            return false;
        };
        if ns_window.is_null() {
            return false;
        }
        let is_kind: Bool = unsafe { msg_send![ns_window, isKindOfClass: panel_cls] };
        is_kind.as_bool()
    }

    /// Registers `BotSeatTaoPanel` and hooks `+[TaoWindow alloc]`. Returns `None` (leaving
    /// Tao untouched) if Tao's window class is not registered yet or the hook cannot be added.
    fn install() -> Option<PanelAlloc> {
        let tao_window = AnyClass::get(c"TaoWindow")?;
        let ns_panel = AnyClass::get(c"NSPanel")?;

        let mut builder = ClassBuilder::new(c"BotSeatTaoPanel", ns_panel)?;
        // Same name and type as Tao's ivar: Tao reads/writes it by name on every window.
        builder.add_ivar::<Bool>(c"focusable");
        let panel = builder.register();

        // Copy TaoWindow's own overrides (canBecomeKeyWindow, sendEvent:), except
        // `canBecomeMainWindow`: an NSPanel must never become the application's main window
        // (inheriting NSPanel's `NO` prevents AppKit from activating the app / switching Spaces).
        let can_become_main = sel!(canBecomeMainWindow);
        for method in tao_window.instance_methods().iter() {
            if method.name() == can_become_main {
                continue;
            }
            unsafe {
                ffi::class_addMethod(
                    ptr::from_ref(panel).cast_mut(),
                    method.name(),
                    method.implementation(),
                    ffi::method_getTypeEncoding(*method),
                );
            }
        }

        // TaoWindow inherits +alloc; capture it before adding the override on its metaclass.
        let original: Imp = tao_window.class_method(sel!(alloc))?.implementation();
        let original_alloc: AllocFn = unsafe { std::mem::transmute::<Imp, AllocFn>(original) };
        let hook: AllocFn = tao_window_alloc;
        let added = unsafe {
            ffi::class_addMethod(
                ptr::from_ref(tao_window.metaclass()).cast_mut(),
                sel!(alloc),
                std::mem::transmute::<AllocFn, Imp>(hook),
                c"@16@0:8".as_ptr(),
            )
        };
        added.as_bool().then_some(PanelAlloc {
            tao_window,
            panel,
            original_alloc,
        })
    }

    unsafe extern "C-unwind" fn tao_window_alloc(cls: &AnyClass, cmd: Sel) -> *mut AnyObject {
        // Between adding the hook and PANEL_ALLOC being set, allocate normally.
        let Some(Some(state)) = PANEL_ALLOC.get() else {
            return fallback_alloc(cls, cmd);
        };
        let as_panel =
            ptr::eq(cls, state.tao_window) && ALLOC_AS_PANEL.with(|flag| flag.replace(false));
        let target = if as_panel { state.panel } else { cls };
        unsafe { (state.original_alloc)(target, cmd) }
    }

    /// Only reachable while the hook is being installed: allocate through NSWindow's
    /// inherited `+alloc`.
    fn fallback_alloc(cls: &AnyClass, cmd: Sel) -> *mut AnyObject {
        let Some(method) = AnyClass::get(c"NSWindow").and_then(|c| c.class_method(cmd)) else {
            return ptr::null_mut();
        };
        let alloc: AllocFn =
            unsafe { std::mem::transmute::<Imp, AllocFn>(method.implementation()) };
        unsafe { alloc(cls, cmd) }
    }
}
