//! Native Windows `HostScreenPlatform` backend (`FP-090`, `Spec 013.3`):
//! - Display enumeration (`EnumDisplayMonitors` + `GetMonitorInfoW` + `GetDpiForMonitor` HiDPI scale)
//! - Native capture (Win32 GDI `BitBlt` / `GetDIBits`, honoring `WDA_EXCLUDEFROMCAPTURE`)
//! - Visible window listing (`EnumWindows`) for pre-encode privacy masking
//! - Drive input injection (`SendInput`) tagged with `BOTSEAT_INJECTION_TAG`, OEM + `VkKeyScanW`
//!   shortcut resolution, and `release_all_inputs`
//! - Low-level hooks (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`) filtering injected events for `Esc×2` / 24pt takeover
//! - Background UI Automation (`IUIAutomation` COM) supporting both coordinate and `HostScreenAxTarget`
//!   selectors, `Invoke`/`Toggle`/`SelectionItem`/`ExpandCollapse`/`Value` patterns, and strict
//!   password-field (`IsPassword` / `ES_PASSWORD`) redaction.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenBounds, TargetInspection,
};
use botseat_host_bridge::screen::{
    PrivacyWindowRect, RawRgbaFrame, ScreenPermissionsSnapshot, UserInputEvent,
};
use tokio::sync::mpsc;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Collapsed, IUIAutomation, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    UIA_ButtonControlTypeId, UIA_CONTROLTYPE_ID, UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_ExpandCollapsePatternId, UIA_HyperlinkControlTypeId, UIA_InvokePatternId,
    UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_SelectionItemPatternId, UIA_SplitButtonControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_TogglePatternId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
    UIA_WindowControlTypeId,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_END, VK_ESCAPE, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10,
    VK_F11, VK_F12, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_OEM_1, VK_OEM_2, VK_OEM_3,
    VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VkKeyScanW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, ES_PASSWORD, EnumWindows, GWL_STYLE, GetClassNameW,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HHOOK, IsWindowVisible,
    KBDLLHOOKSTRUCT, MONITORINFOF_PRIMARY, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SendMessageW,
    SetForegroundWindow, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN,
    WM_SETTEXT, WindowFromPoint,
};
use windows::core::{BOOL, BSTR, Interface};

pub const BOTSEAT_INJECTION_TAG: usize = 0x4253_4853_4352_4E01;

const UIA_MAX_DEPTH: usize = 8;
const UIA_MAX_VISITED: usize = 600;

pub fn is_screen_supported() -> bool {
    true
}

pub fn check_permissions() -> ScreenPermissionsSnapshot {
    ScreenPermissionsSnapshot {
        screen_recording: true,
        accessibility: true,
    }
}

pub fn prompt_permission_guidance(_permission: &str) {}

pub fn list_displays() -> Result<Vec<DisplayInfo>, CoreError> {
    let mut collected: Vec<DisplayInfo> = Vec::new();
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<DisplayInfo>) };
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut MONITORINFO) }.as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
            let name_len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let name = OsString::from_wide(&info.szDevice[..name_len])
                .to_string_lossy()
                .into_owned();
            let id = if name.is_empty() {
                format!("display-{}", out.len() + 1)
            } else {
                name
            };
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let scale_factor =
                if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
                    .is_ok()
                    && dpi_x > 0
                {
                    (dpi_x as f64 / 96.0).clamp(1.0, 4.0)
                } else {
                    1.0
                };
            out.push(DisplayInfo {
                id: id.clone(),
                name: if primary {
                    "Primary Display".to_owned()
                } else {
                    id
                },
                primary,
                bounds: ScreenBounds {
                    x: r.left as f64,
                    y: r.top as f64,
                    width: (r.right - r.left).max(1) as f64,
                    height: (r.bottom - r.top).max(1) as f64,
                },
                scale_factor,
            });
        }
        BOOL(1)
    }

    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut collected as *mut Vec<DisplayInfo> as isize),
        )
    };
    if !ok.as_bool() || collected.is_empty() {
        return Err(CoreError::unavailable(
            "display_list_failed",
            "Win32 EnumDisplayMonitors returned no active displays",
        ));
    }
    collected.sort_by(|a, b| b.primary.cmp(&a.primary).then_with(|| a.id.cmp(&b.id)));
    Ok(collected)
}

pub fn capture_display_rgba(display_id: &str) -> Result<RawRgbaFrame, CoreError> {
    let displays = list_displays()?;
    let target = displays
        .iter()
        .find(|d| d.id == display_id || (display_id == "primary" && d.primary))
        .or_else(|| displays.first())
        .ok_or_else(|| {
            CoreError::validation(
                "display_not_found",
                format!("Display '{display_id}' not found on Windows host"),
            )
        })?;

    let x = target.bounds.x.round() as i32;
    let y = target.bounds.y.round() as i32;
    let w = target.bounds.width.round().max(1.0) as i32;
    let h = target.bounds.height.round().max(1.0) as i32;

    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(CoreError::unavailable(
                "screen_capture_failed",
                "Win32 GetDC(NULL) failed",
            ));
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        if hdc_mem.is_invalid() || hbm.is_invalid() {
            if !hbm.is_invalid() {
                let _ = DeleteObject(hbm.into());
            }
            if !hdc_mem.is_invalid() {
                let _ = DeleteDC(hdc_mem);
            }
            let _ = ReleaseDC(None, hdc_screen);
            return Err(CoreError::unavailable(
                "screen_capture_failed",
                "Win32 CreateCompatibleBitmap failed",
            ));
        }

        let old = SelectObject(hdc_mem, hbm.into());
        let blit_res = BitBlt(hdc_mem, 0, 0, w, h, Some(hdc_screen), x, y, SRCCOPY);
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = if blit_res.is_ok() {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                Some(rgba.as_mut_ptr() as *mut _),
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

        if lines == 0 {
            return Err(CoreError::unavailable(
                "screen_capture_failed",
                "Win32 BitBlt/GetDIBits capture failed",
            ));
        }
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        RawRgbaFrame::new(w as u32, h as u32, rgba)
    }
}

fn read_window_title(hwnd: HWND) -> Option<String> {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return None;
    }
    Some(
        OsString::from_wide(&buf[..n as usize])
            .to_string_lossy()
            .into_owned(),
    )
}

fn read_process_name(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
    if ok.is_err() || len == 0 {
        return None;
    }
    let full = OsString::from_wide(&buf[..len as usize])
        .to_string_lossy()
        .into_owned();
    std::path::Path::new(&full)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
}

pub fn list_visible_windows(display_id: &str) -> Result<Vec<PrivacyWindowRect>, CoreError> {
    let displays = list_displays().unwrap_or_default();
    let display_bounds = displays
        .iter()
        .find(|d| d.id == display_id)
        .or_else(|| displays.first())
        .map(|d| d.bounds);

    struct Ctx {
        db: Option<ScreenBounds>,
        out: Vec<PrivacyWindowRect>,
    }

    unsafe extern "system" fn enum_win(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut Ctx) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
            return BOOL(1);
        }
        let w = (r.right - r.left) as f64;
        let h = (r.bottom - r.top) as f64;
        if w <= 1.0 || h <= 1.0 {
            return BOOL(1);
        }
        let bounds = ScreenBounds {
            x: r.left as f64,
            y: r.top as f64,
            width: w,
            height: h,
        };
        if let Some(db) = ctx.db {
            let intersects = bounds.x < db.x + db.width
                && bounds.x + bounds.width > db.x
                && bounds.y < db.y + db.height
                && bounds.y + bounds.height > db.y;
            if !intersects {
                return BOOL(1);
            }
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        ctx.out.push(PrivacyWindowRect {
            bundle_id: None,
            process_name: (pid > 0).then(|| read_process_name(pid)).flatten(),
            window_title: read_window_title(hwnd),
            bounds,
        });
        BOOL(1)
    }

    let mut ctx = Ctx {
        db: display_bounds,
        out: Vec::new(),
    };
    let _ = unsafe { EnumWindows(Some(enum_win), LPARAM(&mut ctx as *mut Ctx as isize)) };
    Ok(ctx.out)
}

// ---------------------------------------------------------------------------
// Global low-level hook input monitor (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`)
// ---------------------------------------------------------------------------

struct HookGlobalState {
    tx: mpsc::UnboundedSender<UserInputEvent>,
    started: Instant,
    last_mouse: Option<(f64, f64)>,
}

static HOOK_STATE: OnceLock<Mutex<Option<HookGlobalState>>> = OnceLock::new();

fn hook_state_cell() -> &'static Mutex<Option<HookGlobalState>> {
    HOOK_STATE.get_or_init(|| Mutex::new(None))
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && wparam.0 as u32 == WM_KEYDOWN {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if info.dwExtraInfo != BOTSEAT_INJECTION_TAG
            && let Ok(guard) = hook_state_cell().lock()
            && let Some(ref st) = *guard
        {
            let ts_ms = st.started.elapsed().as_millis() as u64;
            if info.vkCode == VK_ESCAPE.0 as u32 {
                let _ = st.tx.send(UserInputEvent::EscapeKey {
                    timestamp_ms: ts_ms,
                });
            } else {
                let _ = st.tx.send(UserInputEvent::KeyPress {
                    timestamp_ms: ts_ms,
                });
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn low_level_mouse_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if info.dwExtraInfo != BOTSEAT_INJECTION_TAG
            && let Ok(mut guard) = hook_state_cell().lock()
            && let Some(ref mut st) = *guard
        {
            let ts_ms = st.started.elapsed().as_millis() as u64;
            match wparam.0 as u32 {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                    let _ = st.tx.send(UserInputEvent::MouseClick {
                        timestamp_ms: ts_ms,
                    });
                }
                WM_MOUSEMOVE => {
                    let x = info.pt.x as f64;
                    let y = info.pt.y as f64;
                    if let Some((lx, ly)) = st.last_mouse {
                        let dx = x - lx;
                        let dy = y - ly;
                        if dx.abs() > 0.5 || dy.abs() > 0.5 {
                            let _ = st.tx.send(UserInputEvent::MouseMoveDelta {
                                dx,
                                dy,
                                timestamp_ms: ts_ms,
                            });
                        }
                    }
                    st.last_mouse = Some((x, y));
                }
                _ => {}
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub struct InputMonitorHandle {
    stop: Arc<AtomicBool>,
    thread_id: u32,
}

pub fn install_input_monitor(
    tx: mpsc::UnboundedSender<UserInputEvent>,
) -> Result<InputMonitorHandle, CoreError> {
    if let Ok(mut g) = hook_state_cell().lock() {
        *g = Some(HookGlobalState {
            tx,
            started: Instant::now(),
            last_mouse: None,
        });
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    let (tid_tx, tid_rx) = std::sync::mpsc::channel::<Result<u32, String>>();

    std::thread::Builder::new()
        .name("botseat-win-screen-monitor".to_owned())
        .spawn(move || unsafe {
            let tid = windows::Win32::System::Threading::GetCurrentThreadId();
            let k_hook: HHOOK =
                match SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = tid_tx.send(Err(format!("WH_KEYBOARD_LL failed: {e}")));
                        return;
                    }
                };
            let m_hook: HHOOK =
                match SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), None, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = UnhookWindowsHookEx(k_hook);
                        let _ = tid_tx.send(Err(format!("WH_MOUSE_LL failed: {e}")));
                        return;
                    }
                };
            let _ = tid_tx.send(Ok(tid));
            let mut msg = MSG::default();
            while !stop_clone.load(Ordering::SeqCst) && GetMessageW(&mut msg, None, 0, 0).as_bool()
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(m_hook);
            let _ = UnhookWindowsHookEx(k_hook);
        })
        .map_err(|e| CoreError::unavailable("input_monitor_failed", e.to_string()))?;

    match tid_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(thread_id)) => Ok(InputMonitorHandle { stop, thread_id }),
        Ok(Err(msg)) => {
            if let Ok(mut g) = hook_state_cell().lock() {
                *g = None;
            }
            Err(CoreError::unavailable("input_monitor_failed", msg))
        }
        Err(_) => {
            if let Ok(mut g) = hook_state_cell().lock() {
                *g = None;
            }
            Err(CoreError::unavailable(
                "input_monitor_failed",
                "Timed out installing Windows input hooks",
            ))
        }
    }
}

pub fn uninstall_input_monitor(handle: InputMonitorHandle) {
    handle.stop.store(true, Ordering::SeqCst);
    if let Ok(mut g) = hook_state_cell().lock() {
        *g = None;
    }
    unsafe {
        let _ = PostThreadMessageW(handle.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
    }
}

// ---------------------------------------------------------------------------
// Drive input injection (`SendInput` tagged with `BOTSEAT_INJECTION_TAG`)
// ---------------------------------------------------------------------------

fn to_abs_virtual_coords(x: f64, y: f64) -> (i32, i32) {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) } as f64;
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) } as f64;
    let vw = (unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) } as f64 - 1.0).max(1.0);
    let vh = (unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) } as f64 - 1.0).max(1.0);
    let nx = (((x - vx) * 65535.0) / vw).round() as i32;
    let ny = (((y - vy) * 65535.0) / vh).round() as i32;
    (nx, ny)
}

fn send_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: BOTSEAT_INJECTION_TAG,
            },
        },
    };
    unsafe {
        let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_vk(vk: VIRTUAL_KEY, down: bool) {
    let inp = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if down {
                    KEYBD_EVENT_FLAGS(0)
                } else {
                    KEYEVENTF_KEYUP
                },
                time: 0,
                dwExtraInfo: BOTSEAT_INJECTION_TAG,
            },
        },
    };
    unsafe {
        let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

fn modifier_vks(modifiers: &[String]) -> Vec<VIRTUAL_KEY> {
    let mut out = Vec::new();
    for m in modifiers {
        let vk = match m.trim().to_ascii_lowercase().as_str() {
            "shift" => Some(VK_SHIFT),
            "ctrl" | "control" => Some(VK_CONTROL),
            "alt" | "option" | "opt" => Some(VK_MENU),
            "cmd" | "command" | "meta" | "super" | "win" => Some(VK_LWIN),
            _ => None,
        };
        if let Some(k) = vk
            && !out.contains(&k)
        {
            out.push(k);
        }
    }
    out
}

pub fn drive_move(global_x: f64, global_y: f64) -> Result<(), CoreError> {
    let (nx, ny) = to_abs_virtual_coords(global_x, global_y);
    send_mouse_input(
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    );
    Ok(())
}

pub fn drive_click(
    global_x: f64,
    global_y: f64,
    button: &str,
    count: u32,
    modifiers: &[String],
) -> Result<(), CoreError> {
    let (down, up) = match button.trim().to_ascii_lowercase().as_str() {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let mods = modifier_vks(modifiers);
    for &vk in &mods {
        send_vk(vk, true);
    }
    drive_move(global_x, global_y)?;
    let (nx, ny) = to_abs_virtual_coords(global_x, global_y);
    for idx in 0..count.clamp(1, 3) {
        send_mouse_input(
            nx,
            ny,
            0,
            down | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
        std::thread::sleep(Duration::from_millis(12));
        send_mouse_input(
            nx,
            ny,
            0,
            up | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
        if idx + 1 < count {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    for &vk in mods.iter().rev() {
        send_vk(vk, false);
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
    let (sx, sy) = to_abs_virtual_coords(points[0].0, points[0].1);
    send_mouse_input(
        sx,
        sy,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    );
    if hold_duration_ms > 0 {
        std::thread::sleep(Duration::from_millis(hold_duration_ms.min(5_000)));
    }
    for &(px, py) in &points[1..] {
        let (nx, ny) = to_abs_virtual_coords(px, py);
        send_mouse_input(
            nx,
            ny,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
        std::thread::sleep(Duration::from_millis(16));
    }
    let last = points[points.len() - 1];
    let (ex, ey) = to_abs_virtual_coords(last.0, last.1);
    send_mouse_input(
        ex,
        ey,
        0,
        MOUSEEVENTF_LEFTUP | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    );
    Ok(())
}

pub fn drive_type(text: &str) -> Result<(), CoreError> {
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            send_vk(VK_RETURN, true);
            send_vk(VK_RETURN, false);
            continue;
        }
        let mut buf = [0u16; 2];
        for unit in ch.encode_utf16(&mut buf).iter().copied() {
            let down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: BOTSEAT_INJECTION_TAG,
                    },
                },
            };
            let up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: BOTSEAT_INJECTION_TAG,
                    },
                },
            };
            unsafe {
                let _ = SendInput(&[down, up], std::mem::size_of::<INPUT>() as i32);
            }
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    Ok(())
}

fn map_windows_vk(key: &str) -> Option<VIRTUAL_KEY> {
    let trimmed = key.trim();
    if trimmed.len() == 1 {
        let b = trimmed.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return Some(VIRTUAL_KEY(b.to_ascii_uppercase() as u16));
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "return" | "enter" => Some(VK_RETURN),
        "escape" | "esc" => Some(VK_ESCAPE),
        "tab" => Some(VK_TAB),
        "space" => Some(VK_SPACE),
        "backspace" => Some(VK_BACK),
        "delete" | "forwarddelete" => Some(VK_DELETE),
        "up" | "arrowup" => Some(VK_UP),
        "down" | "arrowdown" => Some(VK_DOWN),
        "left" | "arrowleft" => Some(VK_LEFT),
        "right" | "arrowright" => Some(VK_RIGHT),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "pageup" => Some(VK_PRIOR),
        "pagedown" => Some(VK_NEXT),
        "f1" => Some(VK_F1),
        "f2" => Some(VK_F2),
        "f3" => Some(VK_F3),
        "f4" => Some(VK_F4),
        "f5" => Some(VK_F5),
        "f6" => Some(VK_F6),
        "f7" => Some(VK_F7),
        "f8" => Some(VK_F8),
        "f9" => Some(VK_F9),
        "f10" => Some(VK_F10),
        "f11" => Some(VK_F11),
        "f12" => Some(VK_F12),
        "-" | "minus" => Some(VK_OEM_MINUS),
        "=" | "equal" | "equals" => Some(VK_OEM_PLUS),
        "[" => Some(VK_OEM_4),
        "]" => Some(VK_OEM_6),
        ";" => Some(VK_OEM_1),
        "'" => Some(VK_OEM_7),
        "," => Some(VK_OEM_COMMA),
        "." => Some(VK_OEM_PERIOD),
        "/" => Some(VK_OEM_2),
        "`" => Some(VK_OEM_3),
        "\\" => Some(VK_OEM_5),
        _ => None,
    }
}

/// Resolve a key name or single character into `(VIRTUAL_KEY, extra_modifiers)` using explicit
/// virtual-key mapping first and Win32 `VkKeyScanW` as a layout-aware fallback so modifier
/// combinations (such as `Ctrl+-`, `Ctrl+/`, `Ctrl+[`, `Ctrl+Shift+P`) never lose modifiers.
fn resolve_windows_key(key: &str) -> Option<(VIRTUAL_KEY, Vec<VIRTUAL_KEY>)> {
    if let Some(vk) = map_windows_vk(key) {
        return Some((vk, Vec::new()));
    }
    let mut chars = key.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        let mut utf16 = [0u16; 2];
        let encoded = ch.encode_utf16(&mut utf16);
        if encoded.len() == 1 {
            let scan = unsafe { VkKeyScanW(encoded[0]) };
            let low = (scan & 0xFF) as u8;
            let high = ((scan >> 8) & 0xFF) as u8;
            if scan != -1 && low != 0xFF && high != 0xFF {
                let mut extra = Vec::new();
                if (high & 1) != 0 {
                    extra.push(VK_SHIFT);
                }
                if (high & 2) != 0 {
                    extra.push(VK_CONTROL);
                }
                if (high & 4) != 0 {
                    extra.push(VK_MENU);
                }
                return Some((VIRTUAL_KEY(u16::from(low)), extra));
            }
        }
    }
    None
}

pub fn drive_key(key: &str, modifiers: &[String]) -> Result<(), CoreError> {
    let mut mods = modifier_vks(modifiers);
    if let Some((vk, extra_mods)) = resolve_windows_key(key) {
        for em in extra_mods {
            if !mods.contains(&em) {
                mods.push(em);
            }
        }
        for &m in &mods {
            send_vk(m, true);
        }
        send_vk(vk, true);
        std::thread::sleep(Duration::from_millis(12));
        send_vk(vk, false);
        for &m in mods.iter().rev() {
            send_vk(m, false);
        }
        return Ok(());
    }
    if mods.is_empty() && key.chars().count() == 1 {
        return drive_type(key);
    }
    Err(CoreError::validation(
        "invalid_key",
        format!("Unsupported Windows key '{key}'"),
    ))
}

pub fn drive_scroll(
    global_x: f64,
    global_y: f64,
    direction: &str,
    amount: i32,
) -> Result<(), CoreError> {
    drive_move(global_x, global_y)?;
    let delta = amount.clamp(1, 50) * 120;
    let (flag, data) = match direction.trim().to_ascii_lowercase().as_str() {
        "up" => (MOUSEEVENTF_WHEEL, delta as u32),
        "down" => (MOUSEEVENTF_WHEEL, (-delta) as u32),
        "right" => (MOUSEEVENTF_HWHEEL, delta as u32),
        "left" => (MOUSEEVENTF_HWHEEL, (-delta) as u32),
        _ => (MOUSEEVENTF_WHEEL, (-delta) as u32),
    };
    send_mouse_input(0, 0, data, flag);
    Ok(())
}

pub fn release_all_inputs() {
    send_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP);
    send_mouse_input(0, 0, 0, MOUSEEVENTF_RIGHTUP);
    send_mouse_input(0, 0, 0, MOUSEEVENTF_MIDDLEUP);
    for vk in [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN] {
        send_vk(vk, false);
    }
}

// ---------------------------------------------------------------------------
// Background UI Automation (`IUIAutomation` COM) & window helpers
// ---------------------------------------------------------------------------

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, CoreError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized with another apartment model (e.g. STA): safe to use COM
            // without calling CoUninitialize on drop.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(CoreError::unavailable(
                "uia_init_failed",
                format!("Windows CoInitializeEx failed: {hr:?}"),
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct UiaSession {
    automation: IUIAutomation,
    _com: ComGuard,
}

impl UiaSession {
    fn new() -> Result<Self, CoreError> {
        let com = ComGuard::init()?;
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(
                |e| {
                    CoreError::unavailable(
                        "uia_init_failed",
                        format!("CUIAutomation create failed: {e}"),
                    )
                },
            )?;
        // Struct fields drop in declaration order, so `automation` is always released
        // before `_com` calls `CoUninitialize`.
        Ok(Self {
            automation,
            _com: com,
        })
    }
}

fn hwnd_class_name(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    (n > 0).then(|| {
        OsString::from_wide(&buf[..n as usize])
            .to_string_lossy()
            .into_owned()
    })
}

fn is_win32_edit_class(class_name: &str) -> bool {
    class_name.eq_ignore_ascii_case("edit") || class_name.to_ascii_lowercase().contains("richedit")
}

fn hwnd_is_password(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    // `ES_PASSWORD` (0x0020) collides with styles of other Win32 control classes
    // (e.g. `BS_LEFTTEXT`, `TVS_SHOWSELALWAYS`, `LVS_SORTDESCENDING`), so only check
    // it on actual Edit/RichEdit controls.
    let Some(class_name) = hwnd_class_name(hwnd) else {
        return false;
    };
    if !is_win32_edit_class(&class_name) {
        return false;
    }
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    (style & ES_PASSWORD as u32) != 0
}

#[allow(non_upper_case_globals)]
fn uia_control_type_name(ct: UIA_CONTROLTYPE_ID) -> &'static str {
    match ct {
        UIA_ButtonControlTypeId => "Button",
        UIA_EditControlTypeId => "Edit",
        UIA_DocumentControlTypeId => "Document",
        UIA_HyperlinkControlTypeId => "Hyperlink",
        UIA_MenuItemControlTypeId => "MenuItem",
        UIA_CheckBoxControlTypeId => "CheckBox",
        UIA_RadioButtonControlTypeId => "RadioButton",
        UIA_ComboBoxControlTypeId => "ComboBox",
        UIA_TabItemControlTypeId => "TabItem",
        UIA_SplitButtonControlTypeId => "SplitButton",
        UIA_ListItemControlTypeId => "ListItem",
        UIA_TreeItemControlTypeId => "TreeItem",
        UIA_TextControlTypeId => "Text",
        UIA_WindowControlTypeId => "Window",
        _ => "Control",
    }
}

#[allow(non_upper_case_globals)]
fn is_interactive_uia_type(ct: UIA_CONTROLTYPE_ID) -> bool {
    matches!(
        ct,
        UIA_ButtonControlTypeId
            | UIA_EditControlTypeId
            | UIA_DocumentControlTypeId
            | UIA_HyperlinkControlTypeId
            | UIA_MenuItemControlTypeId
            | UIA_CheckBoxControlTypeId
            | UIA_RadioButtonControlTypeId
            | UIA_ComboBoxControlTypeId
            | UIA_TabItemControlTypeId
            | UIA_SplitButtonControlTypeId
            | UIA_ListItemControlTypeId
            | UIA_TreeItemControlTypeId
    )
}

fn normalize_role_token(role: &str) -> String {
    let lower = role.trim().to_ascii_lowercase();
    let stripped = lower.strip_prefix("ax").unwrap_or(&lower);
    match stripped {
        "textfield" | "securetextfield" | "textbox" => "edit".to_owned(),
        "textarea" => "document".to_owned(),
        "link" => "hyperlink".to_owned(),
        "tab" => "tabitem".to_owned(),
        "popupbutton" | "menubutton" => "combobox".to_owned(),
        other => other.to_owned(),
    }
}

fn uia_is_password(el: &IUIAutomationElement) -> bool {
    if unsafe { el.CurrentIsPassword() }.is_ok_and(|b| b.as_bool()) {
        return true;
    }
    if let Ok(hwnd) = unsafe { el.CurrentNativeWindowHandle() }
        && !hwnd.is_invalid()
        && hwnd_is_password(hwnd)
    {
        return true;
    }
    false
}

fn uia_string_opt(res: windows::core::Result<BSTR>) -> Option<String> {
    let s = res.ok()?.to_string();
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn uia_bounds(el: &IUIAutomationElement) -> ScreenBounds {
    match unsafe { el.CurrentBoundingRectangle() } {
        Ok(r) => ScreenBounds {
            x: r.left as f64,
            y: r.top as f64,
            width: (r.right - r.left).max(0) as f64,
            height: (r.bottom - r.top).max(0) as f64,
        },
        Err(_) => ScreenBounds {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        },
    }
}

fn find_app_window(app: Option<&str>, pid: Option<u32>) -> Option<HWND> {
    struct FindCtx {
        want_pid: Option<u32>,
        want_name: Option<String>,
        exact_match: Option<HWND>,
        pid_fallback: Option<HWND>,
    }
    unsafe extern "system" fn find_win(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut FindCtx) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err()
            || (rect.right - rect.left) <= 1
            || (rect.bottom - rect.top) <= 1
        {
            return BOOL(1);
        }
        let mut p = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut p));
        }
        let name_matches = ctx.want_name.as_ref().is_some_and(|want| {
            let pname = read_process_name(p)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let title = read_window_title(hwnd)
                .unwrap_or_default()
                .to_ascii_lowercase();
            pname.contains(want) || title.contains(want)
        });

        match (ctx.want_pid, ctx.want_name.is_some()) {
            (Some(wp), true) => {
                if p == wp {
                    if name_matches {
                        ctx.exact_match = Some(hwnd);
                        return BOOL(0);
                    }
                    if ctx.pid_fallback.is_none() {
                        ctx.pid_fallback = Some(hwnd);
                    }
                }
            }
            (Some(wp), false) => {
                if p == wp {
                    ctx.exact_match = Some(hwnd);
                    return BOOL(0);
                }
            }
            (None, true) => {
                if name_matches {
                    ctx.exact_match = Some(hwnd);
                    return BOOL(0);
                }
            }
            (None, false) => {}
        }
        BOOL(1)
    }

    let mut ctx = FindCtx {
        want_pid: pid,
        want_name: app.map(|s| s.to_ascii_lowercase()),
        exact_match: None,
        pid_fallback: None,
    };
    let _ = unsafe { EnumWindows(Some(find_win), LPARAM(&mut ctx as *mut FindCtx as isize)) };
    ctx.exact_match.or(ctx.pid_fallback)
}

fn collect_uia_interactive_elements(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
    cap: usize,
) -> Vec<(IUIAutomationElement, AxListItem)> {
    let Ok(walker) = (unsafe { automation.ControlViewWalker() }) else {
        return Vec::new();
    };
    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root.clone(), 0));
    let mut visited = 0usize;
    let mut collected: Vec<(IUIAutomationElement, AxListItem)> = Vec::new();

    while let Some((el, depth)) = queue.pop_front() {
        if visited >= UIA_MAX_VISITED || collected.len() >= cap {
            break;
        }
        visited += 1;

        if let Ok(ct) = unsafe { el.CurrentControlType() }
            && is_interactive_uia_type(ct)
        {
            let bounds = uia_bounds(&el);
            if bounds.width > 0.0 && bounds.height > 0.0 {
                let is_pwd = uia_is_password(&el);
                let item = AxListItem {
                    idx: collected.len(),
                    role: uia_control_type_name(ct).to_owned(),
                    title: if is_pwd {
                        None
                    } else {
                        uia_string_opt(unsafe { el.CurrentName() })
                    },
                    identifier: if is_pwd {
                        None
                    } else {
                        uia_string_opt(unsafe { el.CurrentAutomationId() })
                    },
                    secure: is_pwd,
                    bounds,
                };
                collected.push((el.clone(), item));
                if collected.len() >= cap {
                    break;
                }
            }
        }

        if depth < UIA_MAX_DEPTH
            && let Ok(mut child) = (unsafe { walker.GetFirstChildElement(&el) })
        {
            let mut siblings = 0usize;
            loop {
                queue.push_back((child.clone(), depth + 1));
                siblings += 1;
                if siblings >= 64 {
                    break;
                }
                match unsafe { walker.GetNextSiblingElement(&child) } {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
        }
    }

    // Match `ScreenController::handle_ax_list` top-to-bottom, left-to-right ordering so `idx` aligns.
    collected.sort_by(|(_, a), (_, b)| {
        a.bounds
            .y
            .total_cmp(&b.bounds.y)
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
    });
    for (i, (_, item)) in collected.iter_mut().enumerate() {
        item.idx = i;
    }
    collected
}

fn resolve_uia_element(
    automation: &IUIAutomation,
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
) -> Result<IUIAutomationElement, CoreError> {
    if let Some((x, y)) = global_pos
        && let Ok(el) = unsafe {
            automation.ElementFromPoint(POINT {
                x: x.round() as i32,
                y: y.round() as i32,
            })
        }
    {
        return Ok(el);
    }

    if let Some(t) = target {
        let hwnd = if t.app.is_some() || t.bundle_id.is_some() || t.pid.is_some() {
            find_app_window(t.app.as_deref().or(t.bundle_id.as_deref()), t.pid).ok_or_else(
                || {
                    CoreError::not_found(
                        "app_not_found",
                        "Matching Windows application window not found for UI Automation target",
                    )
                },
            )?
        } else {
            let fg = unsafe { GetForegroundWindow() };
            if fg.is_invalid() {
                return Err(CoreError::not_found(
                    "ax_target_not_found",
                    "No foreground Windows application available for UI Automation target",
                ));
            }
            fg
        };

        let root = unsafe { automation.ElementFromHandle(hwnd) }.map_err(|e| {
            CoreError::not_found(
                "ax_target_not_found",
                format!("UIA ElementFromHandle failed: {e}"),
            )
        })?;

        let has_selector = t.role.is_some() || t.title.is_some() || t.identifier.is_some();
        let want_role = t.role.as_deref().map(normalize_role_token);
        let want_title = t.title.as_deref().map(|s| s.to_ascii_lowercase());
        let want_id = t.identifier.as_deref().map(|s| s.to_ascii_lowercase());

        let matches_selector = |el: &IUIAutomationElement| -> bool {
            let is_pwd = uia_is_password(el);
            let ct_name = unsafe { el.CurrentControlType() }
                .ok()
                .map(uia_control_type_name)
                .unwrap_or("Control");
            let role_ok = want_role
                .as_deref()
                .is_none_or(|r| normalize_role_token(ct_name) == r);
            let title_ok = want_title.as_deref().is_none_or(|want| {
                !is_pwd
                    && uia_string_opt(unsafe { el.CurrentName() })
                        .is_some_and(|n| n.to_ascii_lowercase().contains(want))
            });
            let id_ok = want_id.as_deref().is_none_or(|want| {
                !is_pwd
                    && uia_string_opt(unsafe { el.CurrentAutomationId() })
                        .is_some_and(|id| id.to_ascii_lowercase() == want)
            });
            role_ok && title_ok && id_ok
        };

        if let Some(want_idx) = t.idx {
            let items = collect_uia_interactive_elements(automation, &root, 40);
            if !has_selector {
                if let Some((el, _)) = items.into_iter().nth(want_idx) {
                    return Ok(el);
                }
                return Err(CoreError::not_found(
                    "ax_target_not_found",
                    format!("No UI Automation control at index {want_idx}"),
                ));
            }
            if let Some((el, _)) = items.into_iter().nth(want_idx)
                && matches_selector(&el)
            {
                return Ok(el);
            }
        }

        let walker = unsafe { automation.ControlViewWalker() }.map_err(|e| {
            CoreError::unavailable("uia_init_failed", format!("ControlViewWalker failed: {e}"))
        })?;
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        queue.push_back((root, 0));
        let mut visited = 0usize;
        let mut matched_count = 0usize;

        while let Some((el, depth)) = queue.pop_front() {
            if visited >= UIA_MAX_VISITED {
                break;
            }
            visited += 1;

            if has_selector && matches_selector(&el) {
                if t.idx.is_none_or(|want| matched_count == want) {
                    return Ok(el);
                }
                matched_count += 1;
            }

            if depth < UIA_MAX_DEPTH
                && let Ok(mut child) = (unsafe { walker.GetFirstChildElement(&el) })
            {
                let mut siblings = 0usize;
                loop {
                    queue.push_back((child.clone(), depth + 1));
                    siblings += 1;
                    if siblings >= 64 {
                        break;
                    }
                    match unsafe { walker.GetNextSiblingElement(&child) } {
                        Ok(next) => child = next,
                        Err(_) => break,
                    }
                }
            }
        }
    }

    Err(CoreError::not_found(
        "ax_target_not_found",
        "Matching UI Automation control was not found (Background mode does not downgrade to Drive)",
    ))
}

pub fn inspect_target(
    global_pos: Option<(f64, f64)>,
    ax_target: Option<&HostScreenAxTarget>,
) -> Result<Option<TargetInspection>, CoreError> {
    if let Ok(session) = UiaSession::new()
        && let Ok(el) = resolve_uia_element(&session.automation, global_pos, ax_target)
    {
        let is_pwd = uia_is_password(&el);
        let role = unsafe { el.CurrentControlType() }
            .ok()
            .map(|ct| uia_control_type_name(ct).to_owned());
        let title = if is_pwd {
            None
        } else {
            uia_string_opt(unsafe { el.CurrentName() })
        };
        let identifier = if is_pwd {
            None
        } else {
            uia_string_opt(unsafe { el.CurrentAutomationId() })
        };
        let pid = unsafe { el.CurrentProcessId() }
            .ok()
            .and_then(|p| u32::try_from(p).ok());
        return Ok(Some(TargetInspection {
            role,
            subrole: None,
            title,
            description: None,
            identifier,
            app_name: pid.and_then(read_process_name),
            bundle_id: None,
            secure: is_pwd,
        }));
    }

    // Minimal Win32 coordinate fallback if COM UIA is unavailable
    let Some((x, y)) = global_pos else {
        return Ok(None);
    };
    let hwnd = unsafe {
        WindowFromPoint(POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        })
    };
    if hwnd.is_invalid() {
        return Ok(None);
    }
    let is_pwd = hwnd_is_password(hwnd);
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    Ok(Some(TargetInspection {
        role: hwnd_class_name(hwnd),
        subrole: None,
        title: if is_pwd {
            None
        } else {
            read_window_title(hwnd)
        },
        description: None,
        identifier: None,
        app_name: (pid > 0).then(|| read_process_name(pid)).flatten(),
        bundle_id: None,
        secure: is_pwd,
    }))
}

pub fn ax_press(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    let session = UiaSession::new()?;
    let el = resolve_uia_element(&session.automation, global_pos, target)?;

    if let Ok(unk) = unsafe { el.GetCurrentPattern(UIA_InvokePatternId) }
        && let Ok(pat) = unk.cast::<IUIAutomationInvokePattern>()
    {
        unsafe { pat.Invoke() }.map_err(|e| {
            CoreError::conflict("ax_action_failed", format!("UIA Invoke failed: {e}"))
        })?;
        return Ok(());
    }
    if let Ok(unk) = unsafe { el.GetCurrentPattern(UIA_TogglePatternId) }
        && let Ok(pat) = unk.cast::<IUIAutomationTogglePattern>()
    {
        unsafe { pat.Toggle() }.map_err(|e| {
            CoreError::conflict("ax_action_failed", format!("UIA Toggle failed: {e}"))
        })?;
        return Ok(());
    }
    if let Ok(unk) = unsafe { el.GetCurrentPattern(UIA_SelectionItemPatternId) }
        && let Ok(pat) = unk.cast::<IUIAutomationSelectionItemPattern>()
    {
        unsafe { pat.Select() }.map_err(|e| {
            CoreError::conflict("ax_action_failed", format!("UIA Select failed: {e}"))
        })?;
        return Ok(());
    }
    if let Ok(unk) = unsafe { el.GetCurrentPattern(UIA_ExpandCollapsePatternId) }
        && let Ok(pat) = unk.cast::<IUIAutomationExpandCollapsePattern>()
    {
        let state =
            unsafe { pat.CurrentExpandCollapseState() }.unwrap_or(ExpandCollapseState_Collapsed);
        let res = if state == ExpandCollapseState_Collapsed {
            unsafe { pat.Expand() }
        } else {
            unsafe { pat.Collapse() }
        };
        res.map_err(|e| {
            CoreError::conflict(
                "ax_action_failed",
                format!("UIA ExpandCollapse failed: {e}"),
            )
        })?;
        return Ok(());
    }

    Err(CoreError::unavailable(
        "ax_unsupported",
        "Target Windows UI Automation control does not support Invoke/Toggle/SelectionItem/ExpandCollapse patterns (Background mode does not downgrade to Drive)",
    ))
}

pub fn ax_focus(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    let session = UiaSession::new()?;
    let el = resolve_uia_element(&session.automation, global_pos, target)?;
    unsafe { el.SetFocus() }.map_err(|e| {
        CoreError::unavailable(
            "ax_unsupported",
            format!("Target Windows UI Automation control could not be focused: {e}"),
        )
    })
}

pub fn ax_insert_text(
    global_pos: Option<(f64, f64)>,
    target: Option<&HostScreenAxTarget>,
    text: &str,
    replace: bool,
) -> Result<(), CoreError> {
    let session = UiaSession::new()?;
    let el = resolve_uia_element(&session.automation, global_pos, target)?;
    let is_pwd = uia_is_password(&el);

    if let Ok(unk) = unsafe { el.GetCurrentPattern(UIA_ValuePatternId) }
        && let Ok(val_pat) = unk.cast::<IUIAutomationValuePattern>()
    {
        if unsafe { val_pat.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool()) {
            return Err(CoreError::unavailable(
                "ax_unsupported",
                "Target UI Automation text control is read-only",
            ));
        }
        let next_text = if replace || is_pwd {
            text.to_owned()
        } else {
            let existing = unsafe { val_pat.CurrentValue() }
                .ok()
                .map(|b| b.to_string())
                .unwrap_or_default();
            format!("{existing}{text}")
        };
        let bstr = BSTR::from(next_text.as_str());
        unsafe { val_pat.SetValue(&bstr) }.map_err(|e| {
            CoreError::conflict("ax_action_failed", format!("UIA SetValue failed: {e}"))
        })?;
        return Ok(());
    }

    // Fallback strictly limited to native Win32 Edit/RichEdit HWND controls (never downgrades to Drive).
    if let Ok(hwnd) = unsafe { el.CurrentNativeWindowHandle() }
        && !hwnd.is_invalid()
        && hwnd_class_name(hwnd).is_some_and(|c| is_win32_edit_class(&c))
    {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        const EM_REPLACESEL: u32 = 0x00C2;
        unsafe {
            if replace || is_pwd {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETTEXT,
                    Some(WPARAM(0)),
                    Some(LPARAM(wide.as_ptr() as isize)),
                );
            } else {
                let _ = SendMessageW(
                    hwnd,
                    EM_REPLACESEL,
                    Some(WPARAM(1)),
                    Some(LPARAM(wide.as_ptr() as isize)),
                );
            }
        }
        return Ok(());
    }

    Err(CoreError::unavailable(
        "ax_unsupported",
        "Target Windows UI Automation control does not support ValuePattern text insertion (Background mode does not downgrade to Drive)",
    ))
}

pub fn focus_app(
    app: Option<&str>,
    bundle_id: Option<&str>,
    pid: Option<u32>,
) -> Result<(), CoreError> {
    let Some(hwnd) = find_app_window(app.or(bundle_id), pid) else {
        return Err(CoreError::not_found(
            "app_not_found",
            "Matching Windows application window not found",
        ));
    };
    let _ = unsafe { SetForegroundWindow(hwnd) };
    Ok(())
}

pub fn list_ax_items(
    app: Option<&str>,
    bundle_id: Option<&str>,
    pid: Option<u32>,
    max_items: usize,
) -> Result<Vec<AxListItem>, CoreError> {
    let cap = max_items.min(40);
    let session = UiaSession::new()?;
    let hwnd = if app.is_some() || bundle_id.is_some() || pid.is_some() {
        find_app_window(app.or(bundle_id), pid).ok_or_else(|| {
            CoreError::not_found(
                "app_not_found",
                "Matching Windows application window not found for ax-list",
            )
        })?
    } else {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            return Ok(Vec::new());
        }
        fg
    };

    let Ok(root) = (unsafe { session.automation.ElementFromHandle(hwnd) }) else {
        return Ok(Vec::new());
    };
    let items = collect_uia_interactive_elements(&session.automation, &root, cap)
        .into_iter()
        .map(|(_, item)| item)
        .collect();
    Ok(items)
}

pub fn list_running_apps() -> Result<Vec<(String, Option<String>, u32)>, CoreError> {
    struct AppCtx {
        seen: std::collections::HashSet<u32>,
        out: Vec<(String, Option<String>, u32)>,
    }
    unsafe extern "system" fn enum_apps(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut AppCtx) };
        if ctx.out.len() >= 30 {
            return BOOL(0);
        }
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 || !ctx.seen.insert(pid) {
            return BOOL(1);
        }
        if let Some(name) = read_process_name(pid).or_else(|| read_window_title(hwnd)) {
            ctx.out.push((name, None, pid));
        }
        BOOL(1)
    }

    let mut ctx = AppCtx {
        seen: std::collections::HashSet::new(),
        out: Vec::new(),
    };
    let _ = unsafe { EnumWindows(Some(enum_apps), LPARAM(&mut ctx as *mut AppCtx as isize)) };
    Ok(ctx.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_oem_punctuation_and_vk_resolution_cover_shortcuts() {
        for (k, expected) in [
            ("-", VK_OEM_MINUS),
            ("=", VK_OEM_PLUS),
            ("[", VK_OEM_4),
            ("]", VK_OEM_6),
            (";", VK_OEM_1),
            ("'", VK_OEM_7),
            (",", VK_OEM_COMMA),
            (".", VK_OEM_PERIOD),
            ("/", VK_OEM_2),
            ("`", VK_OEM_3),
            ("\\", VK_OEM_5),
            ("Enter", VK_RETURN),
            ("F12", VK_F12),
        ] {
            let (vk, _) = resolve_windows_key(k)
                .unwrap_or_else(|| panic!("expected key '{k}' to resolve to a Windows VK"));
            assert_eq!(vk, expected, "mismatch for key '{k}'");
        }
        assert_eq!(normalize_role_token("AXButton"), "button");
        assert_eq!(normalize_role_token("AXTextField"), "edit");
        assert_eq!(normalize_role_token("Button"), "button");
    }

    #[test]
    fn windows_native_displays_capture_windows_hooks_uia_and_apps() {
        assert!(is_screen_supported());
        let perms = check_permissions();
        assert!(perms.screen_recording && perms.accessibility);

        let displays = list_displays().expect("EnumDisplayMonitors should succeed on Windows");
        assert!(
            !displays.is_empty(),
            "Windows host must report at least one display"
        );
        let primary = displays.iter().find(|d| d.primary).unwrap_or(&displays[0]);
        eprintln!(
            "[Windows-live] primary display: id={} name={} bounds={}x{} scale={}",
            primary.id,
            primary.name,
            primary.bounds.width,
            primary.bounds.height,
            primary.scale_factor
        );
        assert!(primary.bounds.width > 0.0 && primary.bounds.height > 0.0);
        assert!((1.0..=4.0).contains(&primary.scale_factor));

        // Verify COM UI Automation initializes cleanly on Windows (even in Session 0)
        let _uia = UiaSession::new().expect("COM CUIAutomation must initialize on Windows");
        eprintln!("[Windows-live] COM IUIAutomation initialized PASS");

        if primary.id != "WinDisc" {
            let frame = capture_display_rgba(&primary.id)
                .expect("Win32 GDI BitBlt/GetDIBits capture should succeed in interactive session");
            let non_black_pixels = frame
                .rgba
                .chunks_exact(4)
                .filter(|px| px[0] != 0 || px[1] != 0 || px[2] != 0)
                .count();
            eprintln!(
                "[Windows-live] real capture_display_rgba: {}x{} ({} bytes, non_black_pixels={})",
                frame.width,
                frame.height,
                frame.rgba.len(),
                non_black_pixels
            );
            assert!(frame.width > 0 && frame.height > 0);
            assert_eq!(
                frame.rgba.len(),
                (frame.width as usize) * (frame.height as usize) * 4
            );
            assert!(
                non_black_pixels > 0,
                "Interactive desktop BitBlt capture should contain visible non-black pixels"
            );
        } else {
            eprintln!(
                "[Windows-live] Running in non-interactive Session 0 (WinDisc); skipping interactive GDI BitBlt pixel assertion"
            );
        }

        let windows =
            list_visible_windows(&primary.id).expect("EnumWindows should succeed on Windows");
        eprintln!(
            "[Windows-live] visible windows on primary display: {}",
            windows.len()
        );

        let apps = list_running_apps().expect("list_running_apps should succeed");
        eprintln!("[Windows-live] running apps: {}", apps.len());

        let inspected =
            inspect_target(Some((100.0, 100.0)), None).expect("UIA inspect_target should succeed");
        eprintln!("[Windows-live] inspect_target(100,100): {inspected:?}");

        let (nx, ny) = to_abs_virtual_coords(primary.bounds.x, primary.bounds.y);
        assert!((0..=65535).contains(&nx) && (0..=65535).contains(&ny));

        // Verify real low-level hook installation, SendInput injection + BOTSEAT_INJECTION_TAG
        // filtering, WDA_EXCLUDEFROMCAPTURE, and real UIA controls on a live Win32 window.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let hook_handle =
            install_input_monitor(tx).expect("WH_KEYBOARD_LL + WH_MOUSE_LL hooks should install");
        eprintln!(
            "[Windows-live] WH_KEYBOARD_LL/WH_MOUSE_LL monitor thread_id={}",
            hook_handle.thread_id
        );

        if primary.id != "WinDisc" {
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetCursorPos, GetWindowDisplayAffinity,
                SW_SHOWNOACTIVATE, SetWindowDisplayAffinity, ShowWindow, WINDOW_DISPLAY_AFFINITY,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            };
            use windows::core::w;

            // 1. Verify SendInput moves the real cursor and our hook filters BOTSEAT_INJECTION_TAG
            let mut orig_pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut orig_pt) };
            let target_x =
                (primary.bounds.x + 180.0).min(primary.bounds.x + primary.bounds.width - 20.0);
            let target_y =
                (primary.bounds.y + 180.0).min(primary.bounds.y + primary.bounds.height - 20.0);
            drive_move(target_x, target_y).expect("SendInput drive_move should succeed");
            release_all_inputs();
            std::thread::sleep(Duration::from_millis(80));
            let mut moved_pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut moved_pt) };
            eprintln!(
                "[Windows-live] SendInput drive_move ({},{}) -> actual cursor ({},{}) (orig ({},{}))",
                target_x as i32, target_y as i32, moved_pt.x, moved_pt.y, orig_pt.x, orig_pt.y
            );
            assert!(
                (moved_pt.x - target_x.round() as i32).abs() <= 4
                    && (moved_pt.y - target_y.round() as i32).abs() <= 4,
                "SendInput drive_move must move real cursor to target (got {},{} expected {},{})",
                moved_pt.x,
                moved_pt.y,
                target_x as i32,
                target_y as i32
            );
            let mut false_events = 0usize;
            while rx.try_recv().is_ok() {
                false_events += 1;
            }
            eprintln!(
                "[Windows-live] WH_MOUSE_LL/WH_KEYBOARD_LL injected-event false positives={false_events}"
            );
            assert_eq!(
                false_events, 0,
                "Low-level hooks must ignore BOTSEAT_INJECTION_TAG injected SendInput events"
            );
            let _ = drive_move(orig_pt.x as f64, orig_pt.y as f64);

            // 2. Verify WDA_EXCLUDEFROMCAPTURE on a real top-level Win32 window
            const WDA_EXCLUDEFROMCAPTURE_VAL: u32 = 0x0000_0011;
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("BotSeatCaptureProofTest"),
                    WS_POPUP,
                    primary.bounds.x as i32 + 40,
                    primary.bounds.y as i32 + 40,
                    120,
                    48,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("CreateWindowExW should create real Win32 test window");
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                SetWindowDisplayAffinity(hwnd, WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE_VAL))
                    .expect(
                        "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) must succeed on Win10/11",
                    );
                let mut queried = 0u32;
                GetWindowDisplayAffinity(hwnd, &mut queried)
                    .expect("GetWindowDisplayAffinity should succeed");
                let _ = DestroyWindow(hwnd);
                eprintln!(
                    "[Windows-live] SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) verified: affinity=0x{queried:08x}"
                );
                assert_eq!(queried, WDA_EXCLUDEFROMCAPTURE_VAL);
            }
        }

        uninstall_input_monitor(hook_handle);
    }

    #[test]
    fn windows_uia_live_controls_redaction_press_and_insert() {
        let running = list_running_apps().unwrap_or_default();
        if running.is_empty() {
            eprintln!(
                "[Windows-live] No interactive desktop apps (Session 0); skipping UIA window test"
            );
            return;
        }

        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_CHILD, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
            WS_VISIBLE,
        };
        use windows::core::w;

        let (uia_tx, uia_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let uia_thread = std::thread::spawn(move || unsafe {
            let parent = match CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("BotSeatUiaTestHost"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                60,
                60,
                360,
                220,
                None,
                None,
                None,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = uia_tx.send(Err(format!("CreateWindowExW host failed: {e}")));
                    return;
                }
            };
            let _btn = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                w!("BotSeatUiaSubmit"),
                WS_CHILD | WS_VISIBLE,
                16,
                16,
                140,
                32,
                Some(parent),
                None,
                None,
                None,
            );
            // Regression test for P1-1: BS_LEFTTEXT (0x0020) shares the same bit as ES_PASSWORD,
            // so a non-Edit button with 0x0020 must NOT be falsely redacted as a password field.
            let _left_text_btn = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                w!("BotSeatLeftTextBtn"),
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0x0020),
                172,
                16,
                150,
                32,
                Some(parent),
                None,
                None,
                None,
            );
            let edit = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE,
                16,
                60,
                240,
                28,
                Some(parent),
                None,
                None,
                None,
            );
            let _pwd = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!("SuperSecret123"),
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_PASSWORD as u32),
                16,
                100,
                240,
                28,
                Some(parent),
                None,
                None,
                None,
            );

            let stop_pump = Arc::new(AtomicBool::new(false));
            let stop_pump_w = Arc::clone(&stop_pump);
            let my_pid = std::process::id();
            let edit_raw = edit.ok().map(|h| h.0 as usize);
            let tester = std::thread::spawn(move || {
                let res = (|| -> Result<(), String> {
                    let items = list_ax_items(Some("BotSeatUiaTestHost"), None, Some(my_pid), 40)
                        .map_err(|e| format!("list_ax_items failed: {}", e.message()))?;
                    eprintln!("[Windows-live] UIA list_ax_items count={}", items.len());
                    if !items.iter().any(|i| {
                        i.role == "Button" && i.title.as_deref() == Some("BotSeatUiaSubmit")
                    }) {
                        return Err(format!(
                            "UIA did not find BotSeatUiaSubmit button in {items:?}"
                        ));
                    }
                    let left_btn = items
                        .iter()
                        .find(|i| {
                            i.role == "Button" && i.title.as_deref() == Some("BotSeatLeftTextBtn")
                        })
                        .ok_or_else(|| {
                            format!(
                                "UIA falsely redacted or missed BS_LEFTTEXT button in {items:?}"
                            )
                        })?;
                    if left_btn.secure {
                        return Err(format!(
                            "BS_LEFTTEXT button must not be flagged secure: {left_btn:?}"
                        ));
                    }
                    if !items.iter().any(|i| i.secure && i.title.is_none()) {
                        return Err(format!(
                            "UIA did not redact password EDIT field in {items:?}"
                        ));
                    }

                    // Verify combined idx + selector lookup honors idx
                    let combined_target = HostScreenAxTarget {
                        app: Some("BotSeatUiaTestHost".to_owned()),
                        pid: Some(my_pid),
                        role: Some("Button".to_owned()),
                        title: Some("BotSeatLeftTextBtn".to_owned()),
                        idx: Some(left_btn.idx),
                        ..Default::default()
                    };
                    let inspected_combined = inspect_target(None, Some(&combined_target))
                        .map_err(|e| {
                            format!("combined idx inspect_target failed: {}", e.message())
                        })?
                        .ok_or_else(|| "combined idx inspect_target returned None".to_owned())?;
                    if inspected_combined.title.as_deref() != Some("BotSeatLeftTextBtn") {
                        return Err(format!(
                            "Unexpected combined idx inspection: {inspected_combined:?}"
                        ));
                    }
                    eprintln!(
                        "[Windows-live] BS_LEFTTEXT non-password + combined idx={} inspect PASS",
                        left_btn.idx
                    );

                    let btn_target = HostScreenAxTarget {
                        app: Some("BotSeatUiaTestHost".to_owned()),
                        pid: Some(my_pid),
                        role: Some("AXButton".to_owned()),
                        title: Some("BotSeatUiaSubmit".to_owned()),
                        ..Default::default()
                    };
                    let inspected_btn = inspect_target(None, Some(&btn_target))
                        .map_err(|e| format!("inspect_target failed: {}", e.message()))?
                        .ok_or_else(|| "inspect_target returned None".to_owned())?;
                    if inspected_btn.role.as_deref() != Some("Button") {
                        return Err(format!("Unexpected inspected role: {inspected_btn:?}"));
                    }
                    ax_press(None, Some(&btn_target))
                        .map_err(|e| format!("ax_press failed: {}", e.message()))?;

                    if let Some(eraw) = edit_raw {
                        let edit_hwnd = HWND(eraw as *mut _);
                        let mut er = RECT::default();
                        let _ = GetWindowRect(edit_hwnd, &mut er);
                        let cx = (er.left + er.right) as f64 / 2.0;
                        let cy = (er.top + er.bottom) as f64 / 2.0;
                        ax_insert_text(Some((cx, cy)), None, "HelloUIA", true)
                            .map_err(|e| format!("ax_insert_text failed: {}", e.message()))?;
                        let got = read_window_title(edit_hwnd).unwrap_or_default();
                        if got != "HelloUIA" {
                            return Err(format!("Expected EDIT text 'HelloUIA', got '{got}'"));
                        }
                    }
                    Ok(())
                })();
                stop_pump_w.store(true, Ordering::SeqCst);
                res
            });

            let mut msg = MSG::default();
            let start = Instant::now();
            while !stop_pump.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(20) {
                while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                    &mut msg,
                    None,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
                )
                .as_bool()
                {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let test_res = tester
                .join()
                .unwrap_or_else(|_| Err("UIA tester thread panicked".to_owned()));
            let _ = DestroyWindow(parent);
            let _ = uia_tx.send(test_res);
        });
        let uia_res = uia_rx
            .recv_timeout(Duration::from_secs(25))
            .expect("UIA live test timed out");
        let _ = uia_thread.join();
        uia_res.expect("Real Windows UI Automation live test must pass");
        eprintln!("[Windows-live] Real UI Automation list/inspect/redact/press/insert PASS");
    }
}
