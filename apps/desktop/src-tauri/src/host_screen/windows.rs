//! Native Windows `HostScreenPlatform` backend (`FP-090`):
//! - Display enumeration (`EnumDisplayMonitors` + `GetMonitorInfoW`)
//! - Native capture (Win32 GDI `BitBlt` / `GetDIBits`, honoring `WDA_EXCLUDEFROMCAPTURE`)
//! - Visible window listing (`EnumWindows`) for pre-encode privacy masking
//! - Drive input injection (`SendInput`) tagged with `BOTSEAT_INJECTION_TAG` + `release_all_inputs`
//! - Low-level hooks (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`) filtering injected events for `Esc×2` / 24pt takeover
//! - Background control inspection & focus (`WindowFromPoint`, `ES_PASSWORD` guard, `SetForegroundWindow`, `SendMessageW`).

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
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, SetFocus, VIRTUAL_KEY, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8,
    VK_F9, VK_F10, VK_F11, VK_F12, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, CallNextHookEx, DispatchMessageW, ES_PASSWORD, EnumChildWindows, EnumWindows,
    GWL_STYLE, GetClassNameW, GetMessageW, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HHOOK, IsWindowVisible,
    KBDLLHOOKSTRUCT, MONITORINFOF_PRIMARY, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SendMessageW,
    SetForegroundWindow, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN,
    WM_SETTEXT, WindowFromPoint,
};
use windows::core::BOOL;

pub const BOTSEAT_INJECTION_TAG: usize = 0x4253_4853_4352_4E01;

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
                scale_factor: 1.0,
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
        if info.dwExtraInfo != BOTSEAT_INJECTION_TAG {
            if let Ok(guard) = hook_state_cell().lock()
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
        if info.dwExtraInfo != BOTSEAT_INJECTION_TAG {
            if let Ok(mut guard) = hook_state_cell().lock()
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
        match m.trim().to_ascii_lowercase().as_str() {
            "shift" => out.push(VK_SHIFT),
            "ctrl" | "control" => out.push(VK_CONTROL),
            "alt" | "option" | "opt" => out.push(VK_MENU),
            "cmd" | "command" | "meta" | "super" | "win" => out.push(VK_LWIN),
            _ => {}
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
    let lower = key.trim().to_ascii_lowercase();
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return Some(VIRTUAL_KEY(b.to_ascii_uppercase() as u16));
        }
    }
    match lower.as_str() {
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
        _ => None,
    }
}

pub fn drive_key(key: &str, modifiers: &[String]) -> Result<(), CoreError> {
    let mods = modifier_vks(modifiers);
    if let Some(vk) = map_windows_vk(key) {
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
    if key.chars().count() == 1 {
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
// Background control inspection & Win32 accessibility helpers
// ---------------------------------------------------------------------------

fn hwnd_class_name(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    (n > 0).then(|| {
        OsString::from_wide(&buf[..n as usize])
            .to_string_lossy()
            .into_owned()
    })
}

fn hwnd_is_password(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    (style & ES_PASSWORD as u32) != 0
}

pub fn inspect_target(
    global_pos: Option<(f64, f64)>,
    _ax_target: Option<&HostScreenAxTarget>,
) -> Result<Option<TargetInspection>, CoreError> {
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
    _target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    let Some((x, y)) = global_pos else {
        return Err(CoreError::not_found(
            "ax_target_not_found",
            "Windows background ax_press requires coordinates",
        ));
    };
    let hwnd = unsafe {
        WindowFromPoint(POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        })
    };
    if hwnd.is_invalid() {
        return Err(CoreError::not_found(
            "ax_target_not_found",
            "No Win32 control at target position",
        ));
    }
    unsafe {
        let _ = SendMessageW(hwnd, BM_CLICK, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    Ok(())
}

pub fn ax_focus(
    global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    let Some((x, y)) = global_pos else {
        return Err(CoreError::not_found(
            "ax_target_not_found",
            "Windows background ax_focus requires coordinates",
        ));
    };
    let hwnd = unsafe {
        WindowFromPoint(POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        })
    };
    if hwnd.is_invalid() {
        return Err(CoreError::not_found(
            "ax_target_not_found",
            "No Win32 control at target position",
        ));
    }
    unsafe {
        let _ = SetFocus(Some(hwnd));
    }
    Ok(())
}

pub fn ax_insert_text(
    global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
    text: &str,
    replace: bool,
) -> Result<(), CoreError> {
    let Some((x, y)) = global_pos else {
        return Err(CoreError::not_found(
            "ax_target_not_found",
            "Windows background ax_insert_text requires coordinates",
        ));
    };
    let hwnd = unsafe {
        WindowFromPoint(POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        })
    };
    if hwnd.is_invalid() {
        return Err(CoreError::not_found(
            "ax_target_not_found",
            "No Win32 control at target position",
        ));
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    const EM_REPLACESEL: u32 = 0x00C2;
    unsafe {
        if replace {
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
    Ok(())
}

pub fn focus_app(
    app: Option<&str>,
    _bundle_id: Option<&str>,
    pid: Option<u32>,
) -> Result<(), CoreError> {
    struct FindCtx {
        want_pid: Option<u32>,
        want_name: Option<String>,
        found: Option<HWND>,
    }
    unsafe extern "system" fn find_win(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut FindCtx) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut p = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut p));
        }
        if let Some(wp) = ctx.want_pid
            && p == wp
        {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        if let Some(ref want) = ctx.want_name {
            let pname = read_process_name(p)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let title = read_window_title(hwnd)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if pname.contains(want) || title.contains(want) {
                ctx.found = Some(hwnd);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut ctx = FindCtx {
        want_pid: pid,
        want_name: app.map(|s| s.to_ascii_lowercase()),
        found: None,
    };
    let _ = unsafe { EnumWindows(Some(find_win), LPARAM(&mut ctx as *mut FindCtx as isize)) };
    let Some(hwnd) = ctx.found else {
        return Err(CoreError::not_found(
            "app_not_found",
            "Matching Windows application window not found",
        ));
    };
    let _ = unsafe { SetForegroundWindow(hwnd) };
    Ok(())
}

pub fn list_ax_items(
    _app: Option<&str>,
    _bundle_id: Option<&str>,
    _pid: Option<u32>,
    max_items: usize,
) -> Result<Vec<AxListItem>, CoreError> {
    let cap = max_items.min(40);
    struct ChildCtx {
        cap: usize,
        out: Vec<AxListItem>,
    }
    unsafe extern "system" fn enum_child(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(data.0 as *mut ChildCtx) };
        if ctx.out.len() >= ctx.cap {
            return BOOL(0);
        }
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let is_pwd = hwnd_is_password(hwnd);
        let mut r = RECT::default();
        let bounds = unsafe { GetWindowRect(hwnd, &mut r) }
            .ok()
            .map(|_| ScreenBounds {
                x: r.left as f64,
                y: r.top as f64,
                width: (r.right - r.left).max(0) as f64,
                height: (r.bottom - r.top).max(0) as f64,
            });
        let idx = ctx.out.len();
        ctx.out.push(AxListItem {
            idx,
            role: hwnd_class_name(hwnd).unwrap_or_else(|| "Control".to_owned()),
            title: if is_pwd {
                None
            } else {
                read_window_title(hwnd)
            },
            identifier: None,
            secure: is_pwd,
            bounds: bounds.unwrap_or(ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            }),
        });
        BOOL(1)
    }

    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let mut ctx = ChildCtx {
        cap,
        out: Vec::new(),
    };
    if !fg.is_invalid() {
        let _ = unsafe {
            EnumChildWindows(
                Some(fg),
                Some(enum_child),
                LPARAM(&mut ctx as *mut ChildCtx as isize),
            )
        };
    }
    Ok(ctx.out)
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
    fn windows_native_displays_capture_windows_hooks_and_apps() {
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

        let inspected = inspect_target(Some((100.0, 100.0)), None)
            .expect("WindowFromPoint inspect_target should succeed");
        eprintln!("[Windows-live] inspect_target(100,100): {inspected:?}");

        let (nx, ny) = to_abs_virtual_coords(primary.bounds.x, primary.bounds.y);
        assert!((0..=65535).contains(&nx) && (0..=65535).contains(&ny));

        // Verify real low-level hook installation, SendInput injection + BOTSEAT_INJECTION_TAG
        // filtering, and WDA_EXCLUDEFROMCAPTURE on a real Win32 window in interactive sessions.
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
            // Restore cursor position gently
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
}
