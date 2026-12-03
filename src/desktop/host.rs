use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetCursorPos, GetSystemMetrics,
    GetWindow, IsWindow, IsWindowVisible, SendMessageTimeoutW, SetWindowPos, ShowWindow, GW_OWNER,
    HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, SMTO_NORMAL, SM_CXSCREEN, SM_CYSCREEN,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WorkArea {
    pub fn width(self) -> i32 {
        (self.right - self.left).max(1)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(1)
    }
}

/// Safely finds the Windows desktop `SHELLDLL_DefView` and `SysListView32` handles
/// across Windows 10 and Windows 11 24H2 without injecting into `explorer.exe`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopShellHandles {
    pub progman: HWND,
    pub worker_w: HWND,
    pub def_view: HWND,
    pub list_view: HWND,
}

pub fn find_desktop_handles(spawn_workerw: bool) -> DesktopShellHandles {
    let mut result = DesktopShellHandles::default();
    // SAFETY: Standard Win32 window queries on read-only handles.
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or_default();
        result.progman = progman;
        if !progman.0.is_null() {
            if spawn_workerw {
                let mut unused: usize = 0;
                let _ = SendMessageTimeoutW(
                    progman,
                    0x052C,
                    WPARAM(0x0D),
                    LPARAM(0x01),
                    SMTO_NORMAL,
                    200,
                    Some(&mut unused),
                );
            }

            // Win11 24H2 often places SHELLDLL_DefView directly under Progman
            if let Ok(dv) = FindWindowExW(
                progman,
                HWND::default(),
                w!("SHELLDLL_DefView"),
                PCWSTR::null(),
            ) {
                if !dv.0.is_null() {
                    result.def_view = dv;
                    result.list_view =
                        FindWindowExW(dv, HWND::default(), w!("SysListView32"), PCWSTR::null())
                            .unwrap_or_default();
                    return result;
                }
            }
        }

        // Classic Win10 / Win11 layout: SHELLDLL_DefView is hosted under a top-level WorkerW
        let mut found_worker = HWND::default();
        let mut found_defview = HWND::default();
        let ptr = (
            &mut found_worker as *mut HWND,
            &mut found_defview as *mut HWND,
        );
        let boxed = Box::into_raw(Box::new(ptr));
        let _ = EnumWindows(Some(enum_workerw_proc), LPARAM(boxed as isize));
        let _ = Box::from_raw(boxed);

        if !found_defview.0.is_null() {
            result.worker_w = found_worker;
            result.def_view = found_defview;
            result.list_view = FindWindowExW(
                found_defview,
                HWND::default(),
                w!("SysListView32"),
                PCWSTR::null(),
            )
            .unwrap_or_default();
        }
    }
    result
}

unsafe extern "system" fn enum_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(1);
    }
    // SAFETY: `lparam` points to the stack-owned pair created in `find_desktop_handles`.
    unsafe {
        let pair = &*(lparam.0 as *const (*mut HWND, *mut HWND));
        if let Ok(dv) = FindWindowExW(
            hwnd,
            HWND::default(),
            w!("SHELLDLL_DefView"),
            PCWSTR::null(),
        ) {
            if !dv.0.is_null() {
                *pair.0 = hwnd;
                *pair.1 = dv;
                return BOOL(0);
            }
        }
    }
    BOOL(1)
}

/// Checks whether a window handle belongs to the Windows desktop surface
/// (`Progman`, `WorkerW`, `SHELLDLL_DefView`, or `SysListView32`).
pub fn is_desktop_surface_hwnd(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: `IsWindow` and `GetClassNameW` are safe for any valid HWND.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf) as usize;
        if len == 0 {
            return false;
        }
        let cls = String::from_utf16_lossy(&buf[..len]);
        matches!(
            cls.as_str(),
            "SysListView32" | "SHELLDLL_DefView" | "WorkerW" | "Progman"
        )
    }
}

/// Shows or hides native desktop icons cleanly without injecting into explorer.exe.
pub fn set_native_desktop_icons_visible(visible: bool) -> bool {
    let handles = find_desktop_handles(false);
    let target = if !handles.list_view.0.is_null() {
        handles.list_view
    } else {
        handles.def_view
    };
    if target.0.is_null() {
        return false;
    }
    // SAFETY: `target` was checked non-null and verified by `IsWindow`.
    unsafe {
        if !IsWindow(target).as_bool() {
            return false;
        }
        let cmd = if visible { SW_SHOW } else { SW_HIDE };
        let _ = ShowWindow(target, cmd);
        true
    }
}

pub fn is_native_desktop_icons_visible() -> bool {
    let handles = find_desktop_handles(false);
    let target = if !handles.list_view.0.is_null() {
        handles.list_view
    } else {
        handles.def_view
    };
    if target.0.is_null() {
        return true;
    }
    // SAFETY: Checked valid HWND.
    unsafe { IsWindow(target).as_bool() && IsWindowVisible(target).as_bool() }
}

/// Places a desktop box window cleanly at desktop level (`HWND_BOTTOM`) or peek topmost.
pub fn apply_desktop_z_order(hwnd: HWND, peek_topmost: bool) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: Standard Win32 SetWindowPos with SWP_NOACTIVATE.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let insert_after = if peek_topmost {
            HWND_TOPMOST
        } else {
            HWND_BOTTOM
        };
        if !peek_topmost {
            let _ = SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        let _ = SetWindowPos(
            hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn primary_work_area() -> WorkArea {
    let areas = all_work_areas();
    if let Some(first) = areas.first() {
        return *first;
    }
    // SAFETY: Read-only screen metrics fallback.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    WorkArea {
        left: 0,
        top: 0,
        right: w.max(800),
        bottom: (h - 48).max(600),
    }
}

pub fn all_work_areas() -> Vec<WorkArea> {
    let mut list: Vec<WorkArea> = Vec::new();
    let ptr = &mut list as *mut Vec<WorkArea>;
    // SAFETY: `EnumDisplayMonitors` synchronously invokes `enum_monitor_proc` with `ptr`.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_proc),
            LPARAM(ptr as isize),
        );
    }
    list
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(1);
    }
    // SAFETY: `lparam` points to `list` in `all_work_areas` during synchronous enumeration.
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<WorkArea>);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let r = info.rcWork;
            list.push(WorkArea {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            });
        }
    }
    BOOL(1)
}

/// Clamps a box rectangle so it always remains reachable within the nearest monitor's work area.
pub fn clamp_box_to_work_area(x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
    let pt = POINT {
        x: x + w / 2,
        y: y + h / 2,
    };
    // SAFETY: `MonitorFromPoint` and `GetMonitorInfoW` operate on valid stack structs.
    let area = unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            WorkArea {
                left: info.rcWork.left,
                top: info.rcWork.top,
                right: info.rcWork.right,
                bottom: info.rcWork.bottom,
            }
        } else {
            primary_work_area()
        }
    };

    let cw = w.clamp(180, area.width().max(180));
    let ch = h.clamp(36, area.height().max(36));
    let cx = x.clamp(area.left, (area.right - cw).max(area.left));
    let cy = y.clamp(area.top, (area.bottom - ch).max(area.top));
    (cx, cy, cw, ch)
}

/// Checks if `hwnd` has an owner window (helps avoid treating owned toolbars as normal foreground apps).
pub fn has_owner(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: Standard Win32 GetWindow call.
    unsafe {
        GetWindow(hwnd, GW_OWNER)
            .map(|h| !h.0.is_null())
            .unwrap_or(false)
    }
}

/// Returns the work area of the monitor currently containing the mouse cursor,
/// falling back to `primary_work_area()` if unavailable.
pub fn active_screen_work_area() -> WorkArea {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !hmon.0.is_null() {
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    return WorkArea {
                        left: mi.rcWork.left,
                        top: mi.rcWork.top,
                        right: mi.rcWork.right,
                        bottom: mi.rcWork.bottom,
                    };
                }
            }
        }
    }
    primary_work_area()
}

pub fn unused_lresult() -> LRESULT {
    LRESULT(0)
}
