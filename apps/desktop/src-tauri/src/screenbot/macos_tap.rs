use tauri::AppHandle;

use super::shortcut::{ChordModifier, ListenerMode};

/// Probes macOS Input Monitoring permission (`CGPreflightListenEventAccess`).
/// Returns `false` on non-macOS platforms where standard global shortcuts are used instead.
pub fn has_input_monitoring_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGPreflightListenEventAccess() -> bool;
        }
        unsafe { CGPreflightListenEventAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Requests macOS Input Monitoring permission or opens Privacy settings if already denied.
pub fn request_input_monitoring_permission(check_only: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGPreflightListenEventAccess() -> bool;
            fn CGRequestListenEventAccess() -> bool;
        }
        if unsafe { CGPreflightListenEventAccess() } {
            return true;
        }
        if check_only {
            return false;
        }
        let granted = unsafe { CGRequestListenEventAccess() };
        if !granted {
            let _ = std::process::Command::new("open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
                .spawn();
        }
        granted
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = check_only;
        false
    }
}

/// Resolves the active listener mode:
/// - macOS with Input Monitoring -> passive `CGEventTap` (`tap`)
/// - macOS without Input Monitoring -> low-frequency `CGEventSourceKeyState` poll fallback (`poll`)
/// - Windows/Linux (or macOS accelerator mode) -> standard global accelerator (`shortcut`)
pub fn resolve_listener_mode(is_chord: bool) -> ListenerMode {
    #[cfg(target_os = "macos")]
    {
        if is_chord {
            if has_input_monitoring_permission() {
                ListenerMode::Tap
            } else {
                ListenerMode::Poll
            }
        } else {
            ListenerMode::Shortcut
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = is_chord;
        ListenerMode::Shortcut
    }
}

/// Deterministic state machine for detecting left+right double-modifier chords
/// (e.g. Left Command + Right Command held simultaneously) plus independent `Fn` dictation key.
#[derive(Debug, Default)]
pub struct ModifierChordDetector {
    pub left_down: bool,
    pub right_down: bool,
    pub chord_fired: bool,
    pub fn_down: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordEvent {
    None,
    TriggerScreenBot,
    FnPressed,
    FnReleased,
}

impl ModifierChordDetector {
    pub fn on_modifier_change(
        &mut self,
        target: ChordModifier,
        modifier: ChordModifier,
        is_right: bool,
        down: bool,
    ) -> ChordEvent {
        if modifier != target {
            return ChordEvent::None;
        }
        if is_right {
            self.right_down = down;
        } else {
            self.left_down = down;
        }

        if self.left_down && self.right_down {
            if !self.chord_fired {
                self.chord_fired = true;
                return ChordEvent::TriggerScreenBot;
            }
        } else if !self.left_down && !self.right_down {
            self.chord_fired = false;
        }
        ChordEvent::None
    }

    pub fn on_fn_change(&mut self, down: bool) -> ChordEvent {
        if down == self.fn_down {
            return ChordEvent::None;
        }
        self.fn_down = down;
        if down {
            ChordEvent::FnPressed
        } else {
            ChordEvent::FnReleased
        }
    }
}

/// Spawns the macOS native background listener for double-modifier chords (e.g. DoubleCommand)
/// and independent `Fn` dictation hold:
/// - When Input Monitoring is granted: installs a real passive `CGEventTapCreate(ListenOnly, FlagsChanged)`
///   on a dedicated `CFRunLoop`.
/// - When Input Monitoring is not granted: smoothly degrades to a 50 ms `CGEventSourceKeyState`
///   polling loop checking Left/Right modifier keycodes and `Fn`.
pub fn start_macos_chord_listener(app: AppHandle) {
    #[cfg(target_os = "macos")]
    {
        std::thread::Builder::new()
            .name("botseat-screenbot-listener".to_string())
            .spawn(move || {
                macos_impl::run_listener_loop(app);
            })
            .ok();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::Duration;

    use tauri::{AppHandle, Emitter, Manager};

    use super::{ChordEvent, ModifierChordDetector, has_input_monitoring_permission};
    use crate::screenbot::shortcut::{ChordModifier, ScreenBotShortcut};
    use crate::screenbot::{ScreenBotController, trigger_capture_internal};
    use crate::window::SCREENBOT_WINDOW_LABEL;

    // macOS hardware virtual keycodes for left/right modifiers and Fn
    const KC_LEFT_CMD: u16 = 55;
    const KC_RIGHT_CMD: u16 = 54;
    const KC_LEFT_OPT: u16 = 58;
    const KC_RIGHT_OPT: u16 = 61;
    const KC_LEFT_SHIFT: u16 = 56;
    const KC_RIGHT_SHIFT: u16 = 60;
    const KC_LEFT_CTRL: u16 = 59;
    const KC_RIGHT_CTRL: u16 = 62;
    const KC_FN: u16 = 63;

    const K_CG_SESSION_EVENT_TAP: u32 = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
    const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
    const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFFFFFE;
    const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFFFFFF;
    const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;

    type CGEventTapProxy = *mut c_void;
    type CGEventRef = *mut c_void;
    type CFMachPortRef = *mut c_void;
    type CFRunLoopSourceRef = *mut c_void;
    type CFRunLoopRef = *mut c_void;
    type CFStringRef = *const c_void;
    type CGEventTapCallBack = extern "C" fn(
        proxy: CGEventTapProxy,
        event_type: u32,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: CGEventTapCallBack,
            user_info: *mut c_void,
        ) -> CFMachPortRef;
        fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
        fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
        fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: CFStringRef;
        fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: CFMachPortRef,
            order: isize,
        ) -> CFRunLoopSourceRef;
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopRun();
        fn CFRelease(cf: *const c_void);
    }

    fn keycodes_for(modifier: ChordModifier) -> (u16, u16) {
        match modifier {
            ChordModifier::Command => (KC_LEFT_CMD, KC_RIGHT_CMD),
            ChordModifier::Option => (KC_LEFT_OPT, KC_RIGHT_OPT),
            ChordModifier::Shift => (KC_LEFT_SHIFT, KC_RIGHT_SHIFT),
            ChordModifier::Control => (KC_LEFT_CTRL, KC_RIGHT_CTRL),
        }
    }

    use std::sync::atomic::{AtomicBool, Ordering};

    static FN_FORWARDED_TO_MAIN: AtomicBool = AtomicBool::new(false);

    fn fn_dictation_bound(app: &AppHandle) -> bool {
        app.try_state::<crate::shortcuts::ShortcutsStore>()
            .is_some_and(|store| store.dictation_uses_fn())
    }

    fn dispatch_event(app: &AppHandle, ev: ChordEvent) {
        match ev {
            ChordEvent::TriggerScreenBot => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = trigger_capture_internal(&handle).await;
                });
            }
            ChordEvent::FnPressed | ChordEvent::FnReleased => {
                let pressed = matches!(ev, ChordEvent::FnPressed);
                let screenbot_watching = app
                    .try_state::<ScreenBotController>()
                    .is_some_and(|c| c.current_shortcut_config().watch_fn);
                if screenbot_watching
                    && let Some(win) = app.get_webview_window(SCREENBOT_WINDOW_LABEL)
                {
                    let _ = win.emit("screenbot:fn", serde_json::json!({ "pressed": pressed }));
                }
                // Standalone Fn dictation in the main window (Spec 012.1 requirement 5):
                // forward presses only when bound and focused; always forward matching release
                // even if focus shifted mid-hold so the dictation gesture never sticks.
                let fn_bound = fn_dictation_bound(app);
                if pressed {
                    if fn_bound
                        && let Some(main) = app.get_webview_window(crate::window::MAIN_WINDOW_LABEL)
                        && main.is_focused().unwrap_or(false)
                    {
                        FN_FORWARDED_TO_MAIN.store(true, Ordering::SeqCst);
                        let _ = main.emit("dictation:fn", serde_json::json!({ "pressed": true }));
                    }
                } else if FN_FORWARDED_TO_MAIN.swap(false, Ordering::SeqCst)
                    && let Some(main) = app.get_webview_window(crate::window::MAIN_WINDOW_LABEL)
                {
                    let _ = main.emit("dictation:fn", serde_json::json!({ "pressed": false }));
                }
            }
            ChordEvent::None => {}
        }
    }

    struct TapContext {
        app: AppHandle,
        tap_port: CFMachPortRef,
        detector: Mutex<ModifierChordDetector>,
    }

    extern "C" fn event_tap_callback(
        _proxy: CGEventTapProxy,
        event_type: u32,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef {
        if user_info.is_null() {
            return event;
        }
        let ctx = unsafe { &*(user_info as *const TapContext) };

        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            unsafe { CGEventTapEnable(ctx.tap_port, true) };
            return event;
        }
        if event_type != K_CG_EVENT_FLAGS_CHANGED {
            return event;
        }

        let Some(controller) = ctx.app.try_state::<ScreenBotController>() else {
            return event;
        };
        let cfg = controller.current_shortcut_config();
        let keycode =
            unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) } as u16;

        let Ok(mut det) = ctx.detector.lock() else {
            return event;
        };

        if let ScreenBotShortcut::Chord { modifier } = cfg.shortcut {
            let (left_kc, right_kc) = keycodes_for(modifier);
            if keycode == left_kc || keycode == right_kc {
                let left_down = unsafe {
                    CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, left_kc)
                };
                let right_down = unsafe {
                    CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, right_kc)
                };
                let ev1 = det.on_modifier_change(modifier, modifier, false, left_down);
                let ev2 = det.on_modifier_change(modifier, modifier, true, right_down);
                drop(det);
                if ev1 != ChordEvent::None {
                    dispatch_event(&ctx.app, ev1);
                } else if ev2 != ChordEvent::None {
                    dispatch_event(&ctx.app, ev2);
                }
                return event;
            }
        }

        if (cfg.watch_fn || fn_dictation_bound(&ctx.app)) && keycode == KC_FN {
            let fn_down =
                unsafe { CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, KC_FN) };
            let ev = det.on_fn_change(fn_down);
            drop(det);
            dispatch_event(&ctx.app, ev);
        }

        event
    }

    fn try_run_event_tap(app: &AppHandle) -> bool {
        let ctx = Box::new(TapContext {
            app: app.clone(),
            tap_port: std::ptr::null_mut(),
            detector: Mutex::new(ModifierChordDetector::default()),
        });
        let ctx_ptr = Box::into_raw(ctx);
        let mask: u64 = 1u64 << K_CG_EVENT_FLAGS_CHANGED;
        let tap = unsafe {
            CGEventTapCreate(
                K_CG_SESSION_EVENT_TAP,
                K_CG_HEAD_INSERT_EVENT_TAP,
                K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                mask,
                event_tap_callback,
                ctx_ptr as *mut c_void,
            )
        };
        if !tap.is_null() {
            unsafe {
                (*ctx_ptr).tap_port = tap;
                let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                if !source.is_null() {
                    let rl = CFRunLoopGetCurrent();
                    CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                    CGEventTapEnable(tap, true);
                    tracing::info!("ScreenBot macOS passive CGEventTap listener active");
                    CFRunLoopRun();
                    CFRelease(source);
                }
                CFRelease(tap);
                drop(Box::from_raw(ctx_ptr));
            }
            return true;
        }
        unsafe {
            drop(Box::from_raw(ctx_ptr));
        }
        false
    }

    pub fn run_listener_loop(app: AppHandle) {
        if has_input_monitoring_permission() && try_run_event_tap(&app) {
            return;
        }

        // Low-frequency 50ms modifier poll fallback when Input Monitoring is not granted;
        // dynamically upgrades to passive CGEventTap if user grants permission later!
        tracing::info!("ScreenBot macOS modifier poll fallback active (50ms)");
        let mut detector = ModifierChordDetector::default();
        let mut perm_check_ticks: u32 = 0;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            perm_check_ticks = perm_check_ticks.wrapping_add(1);
            if perm_check_ticks % 40 == 0
                && has_input_monitoring_permission()
                && try_run_event_tap(&app)
            {
                return;
            }
            let Some(controller) = app.try_state::<ScreenBotController>() else {
                continue;
            };
            let cfg = controller.current_shortcut_config();
            if let ScreenBotShortcut::Chord { modifier } = cfg.shortcut {
                let (left_kc, right_kc) = keycodes_for(modifier);
                let left_down = unsafe {
                    CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, left_kc)
                };
                let right_down = unsafe {
                    CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, right_kc)
                };
                let ev1 = detector.on_modifier_change(modifier, modifier, false, left_down);
                let ev2 = detector.on_modifier_change(modifier, modifier, true, right_down);
                if ev1 != ChordEvent::None {
                    dispatch_event(&app, ev1);
                } else if ev2 != ChordEvent::None {
                    dispatch_event(&app, ev2);
                }
            }
            if cfg.watch_fn || fn_dictation_bound(&app) {
                let fn_down = unsafe {
                    CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, KC_FN)
                };
                let ev = detector.on_fn_change(fn_down);
                if ev != ChordEvent::None {
                    dispatch_event(&app, ev);
                }
            }
        }
    }
}
