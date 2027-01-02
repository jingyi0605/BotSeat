//! Native macOS `HostScreenPlatform` backend (`FP-090`):
//! - TCC permissions (`CGPreflightScreenCaptureAccess` / `AXIsProcessTrusted`)
//! - CoreGraphics displays (`CGGetActiveDisplayList`) and capture (`screencapture`, respecting `NSWindowSharingNone`)
//! - Visible window listing (`CGWindowListCopyWindowInfo`) for pre-encode privacy masking
//! - Drive input injection (`CGEvent`) tagged with `BOTSEAT_INJECTION_TAG` + `release_all_inputs`
//! - Passive global `CGEventTap` non-injected user input monitor (`Esc×2` / 24pt takeover / key & click)
//! - Background Accessibility (`AXUIElement` FFI + `NSWorkspace`) with strict password-field redaction.

use std::ffi::{CStr, c_char, c_void};
use std::io::Cursor;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenBounds, TargetInspection,
};
use botseat_host_bridge::screen::{
    PrivacyWindowRect, RawRgbaFrame, ScreenPermissionsSnapshot, UserInputEvent,
};
use tokio::sync::mpsc;

/// Exclusive user-data tag stamped on every bot-injected `CGEvent` so our passive `CGEventTap`
/// reliably distinguishes real user input from synthetic Drive actions.
pub const BOTSEAT_INJECTION_TAG: i64 = 0x4253_4853_4352_4E01_u64 as i64;

type CGDirectDisplayID = u32;
type CGEventRef = *mut c_void;
type CGEventSourceRef = *mut c_void;
type CGEventTapProxy = *mut c_void;
type CFMachPortRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type AXUIElementRef = *mut c_void;

type CGEventTapCallBack = extern "C" fn(
    proxy: CGEventTapProxy,
    event_type: u32,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;
const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

const KC_ESCAPE: u16 = 53;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut CGDirectDisplayID,
        display_count: *mut u32,
    ) -> i32;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> *const c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *const c_void);
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;

    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
    ) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventPost(tap: u32, event: CGEventRef);

    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFStringRef;
    static kCFBooleanTrue: CFBooleanRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: bool,
    ) -> CFStringRef;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> bool;
    fn CFMachPortCreateRunLoopSource(
        allocator: CFTypeRef,
        port: CFMachPortRef,
        order: isize,
    ) -> CFRunLoopSourceRef;
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: CFRunLoopRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyElementAtPosition(
        application: AXUIElementRef,
        x: f32,
        y: f32,
        element: *mut AXUIElementRef,
    ) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> i32;
    fn AXValueGetValue(value: CFTypeRef, the_type: u32, value_ptr: *mut c_void) -> bool;
}

const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;

unsafe fn cf_string(s: &str) -> CFStringRef {
    unsafe {
        CFStringCreateWithBytes(
            ptr::null(),
            s.as_ptr(),
            s.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
            false,
        )
    }
}

unsafe fn cf_string_to_rust(cf: CFTypeRef) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(cf) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = vec![0u8; 4096];
        if CFStringGetCString(
            cf,
            buf.as_mut_ptr() as *mut c_char,
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        ) {
            let cstr = CStr::from_ptr(buf.as_ptr() as *const c_char);
            return Some(cstr.to_string_lossy().into_owned());
        }
    }
    None
}

unsafe fn cf_number_i32(cf: CFTypeRef) -> Option<i32> {
    if cf.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(cf) != CFNumberGetTypeID() {
            return None;
        }
        let mut val: i32 = 0;
        if CFNumberGetValue(
            cf,
            K_CF_NUMBER_SINT32_TYPE,
            &mut val as *mut i32 as *mut c_void,
        ) {
            return Some(val);
        }
    }
    None
}

unsafe fn cf_dict_get_str(dict: CFDictionaryRef, key: &str) -> Option<String> {
    unsafe {
        let k = cf_string(key);
        if k.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, k);
        CFRelease(k);
        cf_string_to_rust(val)
    }
}

unsafe fn cf_dict_get_i32(dict: CFDictionaryRef, key: &str) -> Option<i32> {
    unsafe {
        let k = cf_string(key);
        if k.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, k);
        CFRelease(k);
        cf_number_i32(val)
    }
}

unsafe fn cf_dict_get_rect(dict: CFDictionaryRef, key: &str) -> Option<ScreenBounds> {
    unsafe {
        let k = cf_string(key);
        if k.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, k);
        CFRelease(k);
        if val.is_null() || CFGetTypeID(val) != CFDictionaryGetTypeID() {
            return None;
        }
        let mut rect = CGRect::default();
        if CGRectMakeWithDictionaryRepresentation(val, &mut rect) {
            return Some(ScreenBounds {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width,
                height: rect.size.height,
            });
        }
        // Fallback: manual X/Y/Width/Height lookup
        let read_f64 = |name: &str| -> Option<f64> {
            let kn = cf_string(name);
            let vn = CFDictionaryGetValue(val, kn);
            CFRelease(kn);
            if vn.is_null() || CFGetTypeID(vn) != CFNumberGetTypeID() {
                return None;
            }
            let mut out = 0.0f64;
            CFNumberGetValue(
                vn,
                K_CF_NUMBER_FLOAT64_TYPE,
                &mut out as *mut f64 as *mut c_void,
            )
            .then_some(out)
        };
        Some(ScreenBounds {
            x: read_f64("X")?,
            y: read_f64("Y")?,
            width: read_f64("Width")?,
            height: read_f64("Height")?,
        })
    }
}

pub fn is_screen_supported() -> bool {
    true
}

pub fn check_permissions() -> ScreenPermissionsSnapshot {
    unsafe {
        ScreenPermissionsSnapshot {
            screen_recording: CGPreflightScreenCaptureAccess(),
            accessibility: AXIsProcessTrusted(),
        }
    }
}

pub fn prompt_permission_guidance(permission: &str) {
    match permission {
        "screenRecording" | "screen_recording" => {
            // Trigger the one-time system prompt when not yet granted, then always open the
            // privacy pane so the button visibly responds and an existing grant can be reviewed.
            let _ = unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() };
            open_privacy_pane("Privacy_ScreenCapture");
        }
        "accessibility" => {
            let _ = unsafe {
                let keys = [kAXTrustedCheckOptionPrompt as CFTypeRef];
                let vals = [kCFBooleanTrue as CFTypeRef];
                let opts = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    ptr::null(),
                    ptr::null(),
                );
                if !opts.is_null() {
                    let res = AXIsProcessTrustedWithOptions(opts);
                    CFRelease(opts);
                    res
                } else {
                    AXIsProcessTrusted()
                }
            };
            open_privacy_pane("Privacy_Accessibility");
        }
        _ => {}
    }
}

fn open_privacy_pane(anchor: &str) {
    let _ = std::process::Command::new("open")
        .arg(format!(
            "x-apple.systempreferences:com.apple.preference.security?{anchor}"
        ))
        .spawn();
}

pub fn list_displays() -> Result<Vec<DisplayInfo>, CoreError> {
    let mut ids = [0u32; 16];
    let mut count: u32 = 0;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err != 0 || count == 0 {
        return Err(CoreError::unavailable(
            "display_list_failed",
            format!("CGGetActiveDisplayList failed (err={err}, count={count})"),
        ));
    }
    let main_id = unsafe { CGMainDisplayID() };
    let mut out = Vec::with_capacity(count as usize);
    for &did in &ids[..count as usize] {
        let bounds = unsafe { CGDisplayBounds(did) };
        let mode = unsafe { CGDisplayCopyDisplayMode(did) };
        let pix_w = if !mode.is_null() {
            let w = unsafe { CGDisplayModeGetPixelWidth(mode) } as f64;
            unsafe { CGDisplayModeRelease(mode) };
            w
        } else {
            (unsafe { CGDisplayPixelsWide(did) }) as f64
        };
        let scale = if bounds.size.width > 0.0 && pix_w > 0.0 {
            (pix_w / bounds.size.width).clamp(1.0, 4.0)
        } else {
            1.0
        };
        out.push(DisplayInfo {
            id: did.to_string(),
            name: if did == main_id {
                "Primary Display".to_owned()
            } else {
                format!("Display {did}")
            },
            primary: did == main_id,
            bounds: ScreenBounds {
                x: bounds.origin.x,
                y: bounds.origin.y,
                width: bounds.size.width,
                height: bounds.size.height,
            },
            scale_factor: scale,
        });
    }
    // Primary display first, then deterministic ID order
    out.sort_by(|a, b| b.primary.cmp(&a.primary).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub fn capture_display_rgba(display_id: &str) -> Result<RawRgbaFrame, CoreError> {
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return Err(CoreError::validation(
            "permission_missing",
            "macOS Screen Recording permission is not granted",
        ));
    }

    let displays = list_displays()?;
    let (idx, target) = displays
        .iter()
        .enumerate()
        .find(|(_, d)| d.id == display_id || (display_id == "primary" && d.primary))
        .or_else(|| displays.iter().enumerate().find(|(_, d)| d.primary))
        .or_else(|| displays.iter().enumerate().next())
        .ok_or_else(|| {
            CoreError::validation(
                "display_not_found",
                format!("Display '{display_id}' not found on macOS host"),
            )
        })?;

    let tmp = std::env::temp_dir().join(format!("botseat-hostscreen-{}.png", uuid::Uuid::new_v4()));

    // Use `-D <1-based-index>` for the target display; falls back to `-R x,y,w,h` if needed.
    // `screencapture` honors `NSWindowSharingNone`, keeping our control border and confirm window out of captures.
    let display_arg = (idx + 1).to_string();
    let status = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-D", &display_arg, "-t", "png"])
        .arg(&tmp)
        .status()
        .map_err(|e| {
            CoreError::unavailable("screen_capture_failed", format!("screencapture spawn: {e}"))
        })?;

    if !status.success() || !tmp.exists() {
        let rect_arg = format!(
            "{},{},{},{}",
            target.bounds.x.round() as i32,
            target.bounds.y.round() as i32,
            target.bounds.width.round() as i32,
            target.bounds.height.round() as i32
        );
        let fallback = std::process::Command::new("/usr/sbin/screencapture")
            .args(["-x", "-R", &rect_arg, "-t", "png"])
            .arg(&tmp)
            .status();
        if !fallback.is_ok_and(|s| s.success()) || !tmp.exists() {
            let _ = std::fs::remove_file(&tmp);
            return Err(CoreError::unavailable(
                "screen_capture_failed",
                "macOS screencapture failed to produce display frame",
            ));
        }
    }

    let bytes = std::fs::read(&tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        CoreError::unavailable("screen_capture_failed", format!("Read capture PNG: {e}"))
    })?;
    let _ = std::fs::remove_file(&tmp);

    let decoded = image::load(Cursor::new(&bytes), image::ImageFormat::Png)
        .map_err(|e| {
            CoreError::unavailable("screen_capture_failed", format!("Decode capture PNG: {e}"))
        })?
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    RawRgbaFrame::new(width, height, decoded.into_raw())
}

pub fn list_visible_windows(display_id: &str) -> Result<Vec<PrivacyWindowRect>, CoreError> {
    let displays = list_displays().unwrap_or_default();
    let display_bounds = displays
        .iter()
        .find(|d| d.id == display_id)
        .or_else(|| displays.first())
        .map(|d| d.bounds);

    let app_bundles = running_app_bundle_map();
    let mut out = Vec::new();
    unsafe {
        let list = CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        );
        if list.is_null() {
            return Ok(out);
        }
        let count = CFArrayGetCount(list);
        for i in 0..count {
            let entry = CFArrayGetValueAtIndex(list, i);
            if entry.is_null() || CFGetTypeID(entry) != CFDictionaryGetTypeID() {
                continue;
            }
            let Some(bounds) = cf_dict_get_rect(entry, "kCGWindowBounds") else {
                continue;
            };
            if bounds.width <= 1.0 || bounds.height <= 1.0 {
                continue;
            }
            if let Some(db) = display_bounds {
                let intersects = bounds.x < db.x + db.width
                    && bounds.x + bounds.width > db.x
                    && bounds.y < db.y + db.height
                    && bounds.y + bounds.height > db.y;
                if !intersects {
                    continue;
                }
            }
            let owner_name = cf_dict_get_str(entry, "kCGWindowOwnerName");
            let window_title = cf_dict_get_str(entry, "kCGWindowName");
            let pid = cf_dict_get_i32(entry, "kCGWindowOwnerPID").map(|p| p as u32);
            let bundle_id = pid.and_then(|p| app_bundles.get(&p).cloned());
            out.push(PrivacyWindowRect {
                bundle_id,
                process_name: owner_name,
                window_title,
                bounds,
            });
        }
        CFRelease(list);
    }
    Ok(out)
}

fn running_app_bundle_map() -> std::collections::HashMap<u32, String> {
    let mut map = std::collections::HashMap::new();
    if let Ok(apps) = list_running_apps() {
        for (_, bundle, pid) in apps {
            if let Some(b) = bundle {
                map.insert(pid, b);
            }
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Global non-injected input monitor (`CGEventTapCreate` ListenOnly)
// ---------------------------------------------------------------------------

struct MonitorShared {
    tx: mpsc::UnboundedSender<UserInputEvent>,
    started: Instant,
    last_mouse: Mutex<Option<(f64, f64)>>,
    tap_port: Mutex<usize>,
}

pub struct InputMonitorHandle {
    stop_flag: Arc<AtomicBool>,
    run_loop_ptr: Arc<Mutex<usize>>,
}

unsafe impl Send for InputMonitorHandle {}
unsafe impl Sync for InputMonitorHandle {}

extern "C" fn screen_input_tap_callback(
    _proxy: CGEventTapProxy,
    event_type: u32,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef {
    if user_info.is_null() {
        return event;
    }
    let shared = unsafe { &*(user_info as *const MonitorShared) };

    if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
        || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
    {
        if let Ok(port_addr) = shared.tap_port.lock()
            && *port_addr != 0
        {
            unsafe {
                CGEventTapEnable(*port_addr as CFMachPortRef, true);
            }
        }
        return event;
    }

    if event.is_null() {
        return event;
    }

    // Ignore every synthetic event injected by BotSeat!
    let tag = unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) };
    if tag == BOTSEAT_INJECTION_TAG {
        return event;
    }

    let ts_ms = shared.started.elapsed().as_millis() as u64;
    match event_type {
        K_CG_EVENT_KEY_DOWN => {
            let kc =
                unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) } as u16;
            if kc == KC_ESCAPE {
                let _ = shared.tx.send(UserInputEvent::EscapeKey {
                    timestamp_ms: ts_ms,
                });
            } else {
                let _ = shared.tx.send(UserInputEvent::KeyPress {
                    timestamp_ms: ts_ms,
                });
            }
        }
        K_CG_EVENT_LEFT_MOUSE_DOWN | K_CG_EVENT_RIGHT_MOUSE_DOWN | K_CG_EVENT_OTHER_MOUSE_DOWN => {
            let _ = shared.tx.send(UserInputEvent::MouseClick {
                timestamp_ms: ts_ms,
            });
        }
        K_CG_EVENT_MOUSE_MOVED | K_CG_EVENT_LEFT_MOUSE_DRAGGED => {
            let pt = unsafe { CGEventGetLocation(event) };
            if let Ok(mut last) = shared.last_mouse.lock() {
                if let Some((lx, ly)) = *last {
                    let dx = pt.x - lx;
                    let dy = pt.y - ly;
                    if dx.abs() > 0.5 || dy.abs() > 0.5 {
                        let _ = shared.tx.send(UserInputEvent::MouseMoveDelta {
                            dx,
                            dy,
                            timestamp_ms: ts_ms,
                        });
                    }
                }
                *last = Some((pt.x, pt.y));
            }
        }
        _ => {}
    }
    event
}

pub fn install_input_monitor(
    tx: mpsc::UnboundedSender<UserInputEvent>,
) -> Result<InputMonitorHandle, CoreError> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let run_loop_ptr = Arc::new(Mutex::new(0usize));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    let stop_clone = Arc::clone(&stop_flag);
    let rl_clone = Arc::clone(&run_loop_ptr);

    std::thread::Builder::new()
        .name("botseat-host-screen-monitor".to_owned())
        .spawn(move || {
            let shared = Box::new(MonitorShared {
                tx,
                started: Instant::now(),
                last_mouse: Mutex::new(None),
                tap_port: Mutex::new(0),
            });
            let shared_ptr = Box::into_raw(shared);

            let mask: u64 = (1u64 << K_CG_EVENT_KEY_DOWN)
                | (1u64 << K_CG_EVENT_LEFT_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_RIGHT_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_OTHER_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_MOUSE_MOVED)
                | (1u64 << K_CG_EVENT_LEFT_MOUSE_DRAGGED);

            unsafe {
                let tap = CGEventTapCreate(
                    K_CG_SESSION_EVENT_TAP,
                    K_CG_HEAD_INSERT_EVENT_TAP,
                    K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                    mask,
                    screen_input_tap_callback,
                    shared_ptr as *mut c_void,
                );
                if tap.is_null() {
                    let _ = ready_tx.send(Err(
                        "Failed to create macOS CGEventTap (grant Accessibility / Input Monitoring)"
                            .to_owned(),
                    ));
                    drop(Box::from_raw(shared_ptr));
                    return;
                }
                if let Ok(mut g) = (*shared_ptr).tap_port.lock() {
                    *g = tap as usize;
                }
                let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
                if source.is_null() {
                    CFRelease(tap);
                    let _ = ready_tx.send(Err("CFMachPortCreateRunLoopSource failed".to_owned()));
                    drop(Box::from_raw(shared_ptr));
                    return;
                }
                let rl = CFRunLoopGetCurrent();
                if let Ok(mut g) = rl_clone.lock() {
                    *g = rl as usize;
                }
                CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                let _ = ready_tx.send(Ok(()));

                if !stop_clone.load(Ordering::SeqCst) {
                    CFRunLoopRun();
                }

                CGEventTapEnable(tap, false);
                CFRelease(source);
                CFRelease(tap);
                if let Ok(mut g) = rl_clone.lock() {
                    *g = 0;
                }
                drop(Box::from_raw(shared_ptr));
            }
        })
        .map_err(|e| CoreError::unavailable("input_monitor_failed", e.to_string()))?;

    match ready_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => Ok(InputMonitorHandle {
            stop_flag,
            run_loop_ptr,
        }),
        Ok(Err(msg)) => Err(CoreError::validation("permission_missing", msg)),
        Err(_) => Err(CoreError::unavailable(
            "input_monitor_failed",
            "Timed out installing macOS CGEventTap monitor",
        )),
    }
}

pub fn uninstall_input_monitor(handle: InputMonitorHandle) {
    handle.stop_flag.store(true, Ordering::SeqCst);
    if let Ok(addr) = handle.run_loop_ptr.lock()
        && *addr != 0
    {
        unsafe {
            CFRunLoopStop(*addr as CFRunLoopRef);
        }
    }
}

// ---------------------------------------------------------------------------
// Drive input injection (tagged with `BOTSEAT_INJECTION_TAG`)
// ---------------------------------------------------------------------------

fn modifiers_to_flags(modifiers: &[String]) -> u64 {
    let mut flags = 0u64;
    for m in modifiers {
        match m.trim().to_ascii_lowercase().as_str() {
            "shift" => flags |= K_CG_EVENT_FLAG_MASK_SHIFT,
            "ctrl" | "control" => flags |= K_CG_EVENT_FLAG_MASK_CONTROL,
            "alt" | "opt" | "option" => flags |= K_CG_EVENT_FLAG_MASK_ALTERNATE,
            "cmd" | "command" | "meta" | "super" => flags |= K_CG_EVENT_FLAG_MASK_COMMAND,
            _ => {}
        }
    }
    flags
}

fn post_tagged_event(ev: CGEventRef) {
    if ev.is_null() {
        return;
    }
    unsafe {
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, BOTSEAT_INJECTION_TAG);
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev);
    }
}

pub fn drive_click(
    global_x: f64,
    global_y: f64,
    button: &str,
    count: u32,
    modifiers: &[String],
) -> Result<(), CoreError> {
    let (down_type, up_type, btn) = match button.trim().to_ascii_lowercase().as_str() {
        "right" => (
            K_CG_EVENT_RIGHT_MOUSE_DOWN,
            K_CG_EVENT_RIGHT_MOUSE_UP,
            K_CG_MOUSE_BUTTON_RIGHT,
        ),
        "middle" => (
            K_CG_EVENT_OTHER_MOUSE_DOWN,
            K_CG_EVENT_OTHER_MOUSE_UP,
            K_CG_MOUSE_BUTTON_CENTER,
        ),
        _ => (
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            K_CG_EVENT_LEFT_MOUSE_UP,
            K_CG_MOUSE_BUTTON_LEFT,
        ),
    };
    let pt = CGPoint {
        x: global_x,
        y: global_y,
    };
    let flags = modifiers_to_flags(modifiers);
    let clicks = count.clamp(1, 3);
    for idx in 1..=clicks {
        unsafe {
            let down = CGEventCreateMouseEvent(ptr::null_mut(), down_type, pt, btn);
            if !down.is_null() {
                CGEventSetIntegerValueField(down, K_CG_MOUSE_EVENT_CLICK_STATE, idx as i64);
                if flags != 0 {
                    CGEventSetFlags(down, flags);
                }
                post_tagged_event(down);
            }
            std::thread::sleep(Duration::from_millis(12));
            let up = CGEventCreateMouseEvent(ptr::null_mut(), up_type, pt, btn);
            if !up.is_null() {
                CGEventSetIntegerValueField(up, K_CG_MOUSE_EVENT_CLICK_STATE, idx as i64);
                if flags != 0 {
                    CGEventSetFlags(up, flags);
                }
                post_tagged_event(up);
            }
        }
        if idx < clicks {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    Ok(())
}

pub fn drive_move(global_x: f64, global_y: f64) -> Result<(), CoreError> {
    let pt = CGPoint {
        x: global_x,
        y: global_y,
    };
    unsafe {
        let ev = CGEventCreateMouseEvent(
            ptr::null_mut(),
            K_CG_EVENT_MOUSE_MOVED,
            pt,
            K_CG_MOUSE_BUTTON_LEFT,
        );
        post_tagged_event(ev);
    }
    Ok(())
}

pub fn drive_drag(points: &[(f64, f64)], hold_duration_ms: u64) -> Result<(), CoreError> {
    if points.len() < 2 {
        return Err(CoreError::validation(
            "invalid_arguments",
            "drag requires at least 2 points",
        ));
    }
    let start = CGPoint {
        x: points[0].0,
        y: points[0].1,
    };
    unsafe {
        let down = CGEventCreateMouseEvent(
            ptr::null_mut(),
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            start,
            K_CG_MOUSE_BUTTON_LEFT,
        );
        post_tagged_event(down);
    }
    if hold_duration_ms > 0 {
        std::thread::sleep(Duration::from_millis(hold_duration_ms.min(5_000)));
    }
    for &(px, py) in &points[1..] {
        let pt = CGPoint { x: px, y: py };
        unsafe {
            let drag = CGEventCreateMouseEvent(
                ptr::null_mut(),
                K_CG_EVENT_LEFT_MOUSE_DRAGGED,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
            );
            post_tagged_event(drag);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    let end = points[points.len() - 1];
    unsafe {
        let up = CGEventCreateMouseEvent(
            ptr::null_mut(),
            K_CG_EVENT_LEFT_MOUSE_UP,
            CGPoint { x: end.0, y: end.1 },
            K_CG_MOUSE_BUTTON_LEFT,
        );
        post_tagged_event(up);
    }
    Ok(())
}

pub fn drive_type(text: &str) -> Result<(), CoreError> {
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            drive_key("Return", &[])?;
            continue;
        }
        if ch == '\t' {
            drive_key("Tab", &[])?;
            continue;
        }
        let mut utf16 = [0u16; 2];
        let slice = ch.encode_utf16(&mut utf16);
        unsafe {
            let down = CGEventCreateKeyboardEvent(ptr::null_mut(), 0, true);
            if !down.is_null() {
                CGEventKeyboardSetUnicodeString(down, slice.len(), slice.as_ptr());
                post_tagged_event(down);
            }
            let up = CGEventCreateKeyboardEvent(ptr::null_mut(), 0, false);
            if !up.is_null() {
                CGEventKeyboardSetUnicodeString(up, slice.len(), slice.as_ptr());
                post_tagged_event(up);
            }
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    Ok(())
}

fn map_macos_keycode(key: &str) -> Option<u16> {
    match key.trim().to_ascii_lowercase().as_str() {
        "a" => Some(0),
        "s" => Some(1),
        "d" => Some(2),
        "f" => Some(3),
        "h" => Some(4),
        "g" => Some(5),
        "z" => Some(6),
        "x" => Some(7),
        "c" => Some(8),
        "v" => Some(9),
        "b" => Some(11),
        "q" => Some(12),
        "w" => Some(13),
        "e" => Some(14),
        "r" => Some(15),
        "y" => Some(16),
        "t" => Some(17),
        "1" => Some(18),
        "2" => Some(19),
        "3" => Some(20),
        "4" => Some(21),
        "6" => Some(22),
        "5" => Some(23),
        "=" | "equal" => Some(24),
        "9" => Some(25),
        "7" => Some(26),
        "-" | "minus" => Some(27),
        "8" => Some(28),
        "0" => Some(29),
        "]" => Some(30),
        "o" => Some(31),
        "u" => Some(32),
        "[" => Some(33),
        "i" => Some(34),
        "p" => Some(35),
        "return" | "enter" => Some(36),
        "l" => Some(37),
        "j" => Some(38),
        "'" => Some(39),
        "k" => Some(40),
        ";" => Some(41),
        "\\" => Some(42),
        "," => Some(43),
        "/" => Some(44),
        "n" => Some(45),
        "m" => Some(46),
        "." => Some(47),
        "tab" => Some(48),
        "space" | " " => Some(49),
        "`" => Some(50),
        "backspace" | "delete" => Some(51),
        "escape" | "esc" => Some(53),
        "f1" => Some(122),
        "f2" => Some(120),
        "f3" => Some(99),
        "f4" => Some(118),
        "f5" => Some(96),
        "f6" => Some(97),
        "f7" => Some(98),
        "f8" => Some(100),
        "f9" => Some(101),
        "f10" => Some(109),
        "f11" => Some(103),
        "f12" => Some(111),
        "home" => Some(115),
        "pageup" => Some(116),
        "forwarddelete" => Some(117),
        "end" => Some(119),
        "pagedown" => Some(121),
        "left" | "arrowleft" => Some(123),
        "right" | "arrowright" => Some(124),
        "down" | "arrowdown" => Some(125),
        "up" | "arrowup" => Some(126),
        _ => None,
    }
}

pub fn drive_key(key: &str, modifiers: &[String]) -> Result<(), CoreError> {
    let flags = modifiers_to_flags(modifiers);
    if let Some(kc) = map_macos_keycode(key) {
        unsafe {
            let down = CGEventCreateKeyboardEvent(ptr::null_mut(), kc, true);
            if !down.is_null() {
                if flags != 0 {
                    CGEventSetFlags(down, flags);
                }
                post_tagged_event(down);
            }
            std::thread::sleep(Duration::from_millis(12));
            let up = CGEventCreateKeyboardEvent(ptr::null_mut(), kc, false);
            if !up.is_null() {
                if flags != 0 {
                    CGEventSetFlags(up, flags);
                }
                post_tagged_event(up);
            }
        }
        return Ok(());
    }
    if key.chars().count() == 1 {
        return drive_type(key);
    }
    Err(CoreError::validation(
        "invalid_key",
        format!("Unsupported macOS key '{key}'"),
    ))
}

pub fn drive_scroll(
    global_x: f64,
    global_y: f64,
    direction: &str,
    amount: i32,
) -> Result<(), CoreError> {
    let _ = drive_move(global_x, global_y);
    let pixels = amount.clamp(1, 50) * 24;
    let (dy, dx) = match direction.trim().to_ascii_lowercase().as_str() {
        "up" => (pixels, 0),
        "down" => (-pixels, 0),
        "left" => (0, pixels),
        "right" => (0, -pixels),
        _ => (-pixels, 0),
    };
    unsafe {
        let ev =
            CGEventCreateScrollWheelEvent(ptr::null_mut(), K_CG_SCROLL_EVENT_UNIT_PIXEL, 2, dy, dx);
        post_tagged_event(ev);
    }
    Ok(())
}

fn current_pointer_position() -> Option<CGPoint> {
    unsafe {
        let snapshot = CGEventCreate(ptr::null_mut());
        if snapshot.is_null() {
            return None;
        }
        let position = CGEventGetLocation(snapshot);
        CFRelease(snapshot);
        Some(position)
    }
}

fn release_mouse_buttons_at(position: CGPoint, mut post: impl FnMut(CGEventRef)) {
    for (ev_type, btn) in [
        (K_CG_EVENT_LEFT_MOUSE_UP, K_CG_MOUSE_BUTTON_LEFT),
        (K_CG_EVENT_RIGHT_MOUSE_UP, K_CG_MOUSE_BUTTON_RIGHT),
        (K_CG_EVENT_OTHER_MOUSE_UP, K_CG_MOUSE_BUTTON_CENTER),
    ] {
        unsafe {
            let ev = CGEventCreateMouseEvent(ptr::null_mut(), ev_type, position, btn);
            post(ev);
        }
    }
}

pub fn release_all_inputs() {
    // Quartz mouse-up events reposition the pointer. Never guess a fallback location.
    if let Some(position) = current_pointer_position() {
        release_mouse_buttons_at(position, post_tagged_event);
    }
    for kc in [55u16, 54, 56, 60, 58, 61, 59, 62] {
        unsafe {
            let ev = CGEventCreateKeyboardEvent(ptr::null_mut(), kc, false);
            post_tagged_event(ev);
        }
    }
}

// ---------------------------------------------------------------------------
// Background Accessibility (`AXUIElement` FFI + `NSWorkspace`)
// ---------------------------------------------------------------------------

unsafe fn ax_copy_str(el: AXUIElementRef, attr: &str) -> Option<String> {
    unsafe {
        let k = cf_string(attr);
        if k.is_null() {
            return None;
        }
        let mut val: CFTypeRef = ptr::null();
        let err = AXUIElementCopyAttributeValue(el, k, &mut val);
        CFRelease(k);
        if err != 0 || val.is_null() {
            return None;
        }
        let out = cf_string_to_rust(val);
        CFRelease(val);
        out
    }
}

unsafe fn ax_copy_bounds(el: AXUIElementRef) -> Option<ScreenBounds> {
    unsafe {
        let k_pos = cf_string("AXPosition");
        let k_size = cf_string("AXSize");
        let mut pos_val: CFTypeRef = ptr::null();
        let mut size_val: CFTypeRef = ptr::null();
        let e1 = AXUIElementCopyAttributeValue(el, k_pos, &mut pos_val);
        let e2 = AXUIElementCopyAttributeValue(el, k_size, &mut size_val);
        CFRelease(k_pos);
        CFRelease(k_size);

        let mut pt = CGPoint::default();
        let mut sz = CGSize::default();
        let ok1 = e1 == 0
            && !pos_val.is_null()
            && AXValueGetValue(
                pos_val,
                K_AX_VALUE_CGPOINT_TYPE,
                &mut pt as *mut CGPoint as *mut c_void,
            );
        let ok2 = e2 == 0
            && !size_val.is_null()
            && AXValueGetValue(
                size_val,
                K_AX_VALUE_CGSIZE_TYPE,
                &mut sz as *mut CGSize as *mut c_void,
            );
        if !pos_val.is_null() {
            CFRelease(pos_val);
        }
        if !size_val.is_null() {
            CFRelease(size_val);
        }
        (ok1 && ok2).then_some(ScreenBounds {
            x: pt.x,
            y: pt.y,
            width: sz.width,
            height: sz.height,
        })
    }
}

fn is_secure_ax_role(role: Option<&str>, subrole: Option<&str>) -> bool {
    matches!(role, Some("AXSecureTextField"))
        || matches!(subrole, Some("AXSecureTextField"))
        || role
            .map(|r| r.to_ascii_lowercase().contains("secure"))
            .unwrap_or(false)
}

unsafe fn resolve_ax_element(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
) -> Result<AXUIElementRef, CoreError> {
    if !unsafe { AXIsProcessTrusted() } {
        return Err(CoreError::validation(
            "permission_missing",
            "macOS Accessibility permission is not granted",
        ));
    }

    if let Some((gx, gy)) = global_pos {
        unsafe {
            let sys = AXUIElementCreateSystemWide();
            let mut el: AXUIElementRef = ptr::null_mut();
            let err = AXUIElementCopyElementAtPosition(sys, gx as f32, gy as f32, &mut el);
            CFRelease(sys);
            if err == 0 && !el.is_null() {
                return Ok(el);
            }
        }
    }

    if let Some(t) = target {
        let pid = resolve_target_pid(t.app.as_deref(), t.bundle_id.as_deref(), t.pid)?;
        unsafe {
            let app_el = AXUIElementCreateApplication(pid as i32);
            if let Some(found) = find_matching_ax_child(app_el, t, 0) {
                CFRelease(app_el);
                return Ok(found);
            }
            CFRelease(app_el);
        }
    }

    Err(CoreError::not_found(
        "ax_target_not_found",
        "Matching accessibility control was not found (Background mode does not downgrade to Drive)",
    ))
}

unsafe fn find_matching_ax_child(
    root: AXUIElementRef,
    target: &HostScreenAxTarget,
    depth: usize,
) -> Option<AXUIElementRef> {
    if depth > 6 || root.is_null() {
        return None;
    }
    unsafe {
        let role = ax_copy_str(root, "AXRole");
        let subrole = ax_copy_str(root, "AXSubrole");
        let title = if is_secure_ax_role(role.as_deref(), subrole.as_deref()) {
            None
        } else {
            ax_copy_str(root, "AXTitle").or_else(|| ax_copy_str(root, "AXDescription"))
        };
        let identifier = ax_copy_str(root, "AXIdentifier");

        let role_ok = target
            .role
            .as_deref()
            .is_none_or(|r| role.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(r)));
        let title_ok = target.title.as_deref().is_none_or(|want| {
            title
                .as_deref()
                .is_some_and(|x| x.to_ascii_lowercase().contains(&want.to_ascii_lowercase()))
        });
        let id_ok = target.identifier.as_deref().is_none_or(|want| {
            identifier
                .as_deref()
                .is_some_and(|x| x.eq_ignore_ascii_case(want))
        });

        let has_selector =
            target.role.is_some() || target.title.is_some() || target.identifier.is_some();
        if has_selector && role_ok && title_ok && id_ok {
            // Retain by returning a fresh copy via parent lookup? Easier: CFRetain not needed if caller releases;
            // we use `CFRetain` below so `app_el` release stays balanced!
            #[link(name = "CoreFoundation", kind = "framework")]
            unsafe extern "C" {
                fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
            }
            return Some(CFRetain(root) as AXUIElementRef);
        }

        let k_children = cf_string("AXChildren");
        let mut children_val: CFTypeRef = ptr::null();
        let err = AXUIElementCopyAttributeValue(root, k_children, &mut children_val);
        CFRelease(k_children);
        if err != 0 || children_val.is_null() || CFGetTypeID(children_val) != CFArrayGetTypeID() {
            if !children_val.is_null() {
                CFRelease(children_val);
            }
            return None;
        }
        let count = CFArrayGetCount(children_val).min(64);
        let mut found = None;
        for i in 0..count {
            let child = CFArrayGetValueAtIndex(children_val, i) as AXUIElementRef;
            if let Some(hit) = find_matching_ax_child(child, target, depth + 1) {
                found = Some(hit);
                break;
            }
        }
        CFRelease(children_val);
        found
    }
}

pub fn inspect_target(
    global_pos: Option<(f64, f64)>,
    ax_target: Option<&HostScreenAxTarget>,
) -> Result<Option<TargetInspection>, CoreError> {
    if !unsafe { AXIsProcessTrusted() } {
        return Ok(None);
    }
    let el = match unsafe { resolve_ax_element(global_pos, ax_target) } {
        Ok(e) => e,
        Err(_) => return Ok(None),
    };
    let inspection = unsafe {
        let role = ax_copy_str(el, "AXRole");
        let subrole = ax_copy_str(el, "AXSubrole");
        let is_pwd = is_secure_ax_role(role.as_deref(), subrole.as_deref());
        // NEVER read AXValue on password fields (and strip title/identifier on secure fields)
        let title = if is_pwd {
            None
        } else {
            ax_copy_str(el, "AXTitle")
        };
        let description = if is_pwd {
            None
        } else {
            ax_copy_str(el, "AXDescription")
        };
        let identifier = if is_pwd {
            None
        } else {
            ax_copy_str(el, "AXIdentifier")
        };
        let mut pid: i32 = 0;
        let _ = AXUIElementGetPid(el, &mut pid);
        CFRelease(el);

        let apps = list_running_apps().unwrap_or_default();
        let (app_name, bundle_id) = apps
            .into_iter()
            .find(|(_, _, p)| *p == pid as u32)
            .map(|(n, b, _)| (Some(n), b))
            .unwrap_or((None, None));

        TargetInspection {
            role,
            subrole,
            title,
            description,
            identifier,
            app_name,
            bundle_id,
            secure: is_pwd,
        }
    };
    Ok(Some(inspection))
}

pub fn ax_press(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    unsafe {
        let el = resolve_ax_element(global_pos, target)?;
        let action = cf_string("AXPress");
        let err = AXUIElementPerformAction(el, action);
        CFRelease(action);
        CFRelease(el);
        if err != 0 {
            return Err(CoreError::conflict(
                "ax_action_failed",
                format!("AXPress failed with error code {err}"),
            ));
        }
    }
    Ok(())
}

pub fn ax_focus(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    unsafe {
        let el = resolve_ax_element(global_pos, target)?;
        let attr = cf_string("AXFocused");
        let err = AXUIElementSetAttributeValue(el, attr, kCFBooleanTrue);
        CFRelease(attr);
        CFRelease(el);
        if err != 0 {
            return Err(CoreError::conflict(
                "ax_action_failed",
                format!("AXFocused failed with error code {err}"),
            ));
        }
    }
    Ok(())
}

pub fn ax_insert_text(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
    text: &str,
    replace: bool,
) -> Result<(), CoreError> {
    unsafe {
        let el = resolve_ax_element(global_pos, target)?;
        let role = ax_copy_str(el, "AXRole");
        let subrole = ax_copy_str(el, "AXSubrole");
        let next_text = if replace || is_secure_ax_role(role.as_deref(), subrole.as_deref()) {
            text.to_owned()
        } else {
            let existing = ax_copy_str(el, "AXValue").unwrap_or_default();
            format!("{existing}{text}")
        };
        let attr = cf_string("AXValue");
        let val = cf_string(&next_text);
        let err = AXUIElementSetAttributeValue(el, attr, val);
        CFRelease(val);
        CFRelease(attr);
        CFRelease(el);
        if err != 0 {
            return Err(CoreError::conflict(
                "ax_action_failed",
                format!("AXValue write failed with error code {err}"),
            ));
        }
    }
    Ok(())
}

fn resolve_target_pid(
    app: Option<&str>,
    bundle_id: Option<&str>,
    pid: Option<u32>,
) -> Result<u32, CoreError> {
    if let Some(p) = pid {
        return Ok(p);
    }
    let apps = list_running_apps()?;
    if let Some(bid) = bundle_id {
        if let Some((_, _, p)) = apps
            .iter()
            .find(|(_, b, _)| b.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(bid)))
        {
            return Ok(*p);
        }
    }
    if let Some(name) = app {
        let lower = name.to_ascii_lowercase();
        if let Some((_, _, p)) = apps.iter().find(|(n, _, _)| {
            n.to_ascii_lowercase() == lower || n.to_ascii_lowercase().contains(&lower)
        }) {
            return Ok(*p);
        }
    }
    Err(CoreError::not_found(
        "app_not_found",
        "No matching running macOS application found",
    ))
}

pub fn focus_app(
    app: Option<&str>,
    bundle_id: Option<&str>,
    pid: Option<u32>,
) -> Result<(), CoreError> {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

    let target_pid = resolve_target_pid(app, bundle_id, pid)?;
    let Some(running) =
        NSRunningApplication::runningApplicationWithProcessIdentifier(target_pid as i32)
    else {
        return Err(CoreError::not_found(
            "app_not_found",
            format!("Process {target_pid} is not a running GUI application"),
        ));
    };
    #[allow(deprecated)]
    let ok = running.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    if !ok {
        return Err(CoreError::conflict(
            "focus_app_failed",
            "Failed to bring target application to front",
        ));
    }
    Ok(())
}

pub fn list_ax_items(
    app: Option<&str>,
    bundle_id: Option<&str>,
    pid: Option<u32>,
    max_items: usize,
) -> Result<Vec<AxListItem>, CoreError> {
    if !unsafe { AXIsProcessTrusted() } {
        return Err(CoreError::validation(
            "permission_missing",
            "macOS Accessibility permission is not granted",
        ));
    }
    let cap = max_items.min(40);
    let target_pid = if app.is_some() || bundle_id.is_some() || pid.is_some() {
        resolve_target_pid(app, bundle_id, pid)?
    } else {
        use objc2_app_kit::NSWorkspace;
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier() as u32)
            .ok_or_else(|| CoreError::not_found("app_not_found", "No frontmost macOS app"))?
    };

    let mut out = Vec::new();
    unsafe {
        let app_el = AXUIElementCreateApplication(target_pid as i32);
        collect_ax_items_dfs(app_el, cap, 0, &mut out);
        CFRelease(app_el);
    }
    Ok(out)
}

unsafe fn collect_ax_items_dfs(
    el: AXUIElementRef,
    cap: usize,
    depth: usize,
    out: &mut Vec<AxListItem>,
) {
    if el.is_null() || out.len() >= cap || depth > 5 {
        return;
    }
    unsafe {
        let role = ax_copy_str(el, "AXRole").unwrap_or_default();
        let subrole = ax_copy_str(el, "AXSubrole");
        let is_secure = is_secure_ax_role(Some(&role), subrole.as_deref());
        let interactive = matches!(
            role.as_str(),
            "AXButton"
                | "AXTextField"
                | "AXSecureTextField"
                | "AXTextArea"
                | "AXCheckBox"
                | "AXRadioButton"
                | "AXPopUpButton"
                | "AXMenuButton"
                | "AXLink"
                | "AXTab"
                | "AXComboBox"
        );
        if interactive {
            let idx = out.len();
            out.push(AxListItem {
                idx,
                role: role.clone(),
                title: if is_secure {
                    None
                } else {
                    ax_copy_str(el, "AXTitle").or_else(|| ax_copy_str(el, "AXDescription"))
                },
                identifier: if is_secure {
                    None
                } else {
                    ax_copy_str(el, "AXIdentifier")
                },
                secure: is_secure,
                bounds: ax_copy_bounds(el).unwrap_or(ScreenBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                }),
            });
            if out.len() >= cap {
                return;
            }
        }
        let k_children = cf_string("AXChildren");
        let mut children_val: CFTypeRef = ptr::null();
        let err = AXUIElementCopyAttributeValue(el, k_children, &mut children_val);
        CFRelease(k_children);
        if err == 0 && !children_val.is_null() && CFGetTypeID(children_val) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(children_val).min(48);
            for i in 0..count {
                if out.len() >= cap {
                    break;
                }
                let child = CFArrayGetValueAtIndex(children_val, i) as AXUIElementRef;
                collect_ax_items_dfs(child, cap, depth + 1, out);
            }
        }
        if !children_val.is_null() {
            CFRelease(children_val);
        }
    }
}

pub fn list_running_apps() -> Result<Vec<(String, Option<String>, u32)>, CoreError> {
    use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};

    let ws = NSWorkspace::sharedWorkspace();
    let apps = ws.runningApplications();
    let mut out = Vec::new();
    for app in apps.iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let pid = app.processIdentifier();
        if pid <= 0 {
            continue;
        }
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("pid-{pid}"));
        let bundle_id = app.bundleIdentifier().map(|s| s.to_string());
        out.push((name, bundle_id, pid as u32));
        if out.len() >= 30 {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_releases_preserve_global_pointer_coordinates() {
        let current = current_pointer_position().expect("CoreGraphics pointer snapshot");
        for position in [
            current,
            CGPoint {
                x: -320.0,
                y: 480.0,
            },
        ] {
            let mut count = 0;
            release_mouse_buttons_at(position, |event| {
                assert!(!event.is_null());
                // Inspect real Quartz events without injecting them into the user's session.
                let location = unsafe {
                    let location = CGEventGetLocation(event);
                    CFRelease(event);
                    location
                };
                assert_eq!((location.x, location.y), (position.x, position.y));
                count += 1;
            });
            assert_eq!(count, 3);
        }
    }

    #[test]
    fn macos_native_displays_windows_permissions_and_optional_capture() {
        let perms = check_permissions();
        eprintln!(
            "[macOS-live] TCC permissions: screen_recording={}, accessibility={}",
            perms.screen_recording, perms.accessibility
        );

        let displays = list_displays().expect("CGGetActiveDisplayList should succeed on macOS");
        assert!(
            !displays.is_empty(),
            "macOS host must report at least one active display"
        );
        let primary = displays.iter().find(|d| d.primary).unwrap_or(&displays[0]);
        eprintln!(
            "[macOS-live] primary display: id={} bounds={}x{} scale={}",
            primary.id, primary.bounds.width, primary.bounds.height, primary.scale_factor
        );
        assert!(primary.bounds.width > 0.0 && primary.bounds.height > 0.0);

        let windows = list_visible_windows(&primary.id)
            .expect("CGWindowListCopyWindowInfo should succeed on macOS");
        eprintln!(
            "[macOS-live] visible windows on primary display: {}",
            windows.len()
        );

        let apps = list_running_apps().expect("NSWorkspace runningApplications should succeed");
        eprintln!("[macOS-live] running regular apps: {}", apps.len());

        if perms.accessibility {
            let inspected = inspect_target(Some((100.0, 100.0)), None).expect(
                "AXUIElementCopyElementAtPosition should succeed when Accessibility TCC is granted",
            );
            eprintln!("[macOS-live] real AX inspect_target(100,100): {inspected:?}");
        }

        if perms.screen_recording {
            let frame = capture_display_rgba(&primary.id)
                .expect("screencapture should succeed when Screen Recording TCC is granted");
            eprintln!(
                "[macOS-live] real capture_display_rgba: {}x{} ({} bytes)",
                frame.width,
                frame.height,
                frame.rgba.len()
            );
            assert!(frame.width > 0 && frame.height > 0);
            assert_eq!(
                frame.rgba.len(),
                (frame.width as usize) * (frame.height as usize) * 4
            );
        } else {
            eprintln!(
                "[macOS-live] Screen Recording TCC is not granted to test runner process; skipping pixel capture assertion"
            );
        }
    }
}
