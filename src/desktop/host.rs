use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetCursorPos, GetSystemMetrics,
    GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, IsWindowVisible,
    SendMessageTimeoutW, SetWindowPos, ShowWindow, GWL_EXSTYLE, GW_HWNDNEXT, GW_OWNER, HWND_BOTTOM,
    HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, SMTO_NORMAL, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNA, SW_SHOWNOACTIVATE,
    WS_EX_TOPMOST,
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

unsafe fn is_dwm_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: Standard DWMWA_CLOAKED query with matching 4-byte output buffer.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && cloaked != 0
}

unsafe fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: `hwnd` is checked valid by caller.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    if len == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len])
    }
}

unsafe fn is_visible_normal_app_window(hwnd: HWND) -> bool {
    // SAFETY: Standard Win32 read-only window state queries.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
        if (ex_style & (WS_EX_TOPMOST.0 as usize)) != 0 {
            return false;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() || rc.right <= rc.left || rc.bottom <= rc.top {
            return false;
        }
        if is_dwm_cloaked(hwnd) {
            return false;
        }
        let cls = window_class_name(hwnd);
        !matches!(
            cls.as_str(),
            "RustCoodeskBoxWnd"
                | "RustCoodeskQuickWnd"
                | "RustCoodeskControllerWnd"
                | "Progman"
                | "WorkerW"
                | "SHELLDLL_DefView"
                | "SysListView32"
        )
    }
}

struct DesktopZAnchor {
    candidates_above_desktop: Vec<HWND>,
    fallback_anchor: HWND,
    seen_box_behind_desktop: bool,
    seen_box_above_app: bool,
}

fn scan_desktop_z_anchor(box_hwnds: &[HWND]) -> DesktopZAnchor {
    let handles = find_desktop_handles(false);
    let mut first_desktop: Option<HWND> = None;
    let mut candidates_above_desktop = Vec::new();
    let mut seen_any_box = false;
    let mut seen_box_behind_desktop = false;
    let mut seen_box_above_app = false;

    // SAFETY: Read-only top-level Z-order walk bounded by `steps < 2048`.
    unsafe {
        let mut cur = GetTopWindow(None).unwrap_or_default();
        let mut steps = 0usize;
        while !cur.0.is_null() && steps < 2048 {
            steps += 1;
            let is_box = box_hwnds.contains(&cur);
            if is_box {
                seen_any_box = true;
                if first_desktop.is_some() {
                    seen_box_behind_desktop = true;
                }
            } else {
                let is_desktop_host = ((!handles.worker_w.0.is_null() && cur == handles.worker_w)
                    || (!handles.progman.0.is_null() && cur == handles.progman))
                    && IsWindowVisible(cur).as_bool();

                if is_desktop_host {
                    if first_desktop.is_none() {
                        first_desktop = Some(cur);
                    }
                } else if first_desktop.is_none() && is_visible_normal_app_window(cur) {
                    if seen_any_box {
                        seen_box_above_app = true;
                    }
                    candidates_above_desktop.push(cur);
                }
            }

            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
    }

    let fallback_anchor = if first_desktop.is_some() {
        HWND_TOP
    } else {
        HWND_BOTTOM
    };

    DesktopZAnchor {
        candidates_above_desktop,
        fallback_anchor,
        seen_box_behind_desktop,
        seen_box_above_app,
    }
}

/// Inserts `hwnd` after the lowest reachable normal application window above the desktop,
/// falling back upward if a window rejects UIPI reordering, or to `fallback_anchor` if none.
unsafe fn set_window_below_candidates(
    hwnd: HWND,
    anchor: &DesktopZAnchor,
    extra_flags: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | extra_flags;
    // SAFETY: Caller verified `hwnd` is a valid window handle.
    unsafe {
        for &cand in anchor.candidates_above_desktop.iter().rev() {
            if SetWindowPos(hwnd, cand, 0, 0, 0, 0, flags).is_ok() {
                return;
            }
        }
        let _ = SetWindowPos(hwnd, anchor.fallback_anchor, 0, 0, 0, 0, flags);
    }
}

/// Returns the safest Win32 Z-order anchor (`last_normal_app` or `HWND_TOP`/`HWND_BOTTOM`)
/// so desktop boxes stay **above** `Progman`/`WorkerW` wallpaper and **below** open apps.
pub fn desktop_insert_after_hwnd() -> HWND {
    let anchor = scan_desktop_z_anchor(&[]);
    anchor
        .candidates_above_desktop
        .last()
        .copied()
        .unwrap_or(anchor.fallback_anchor)
}

/// Atomically reveals a box window directly at its desktop Z-order level without ever
/// flashing in front of foreground applications.
pub fn show_desktop_box_no_activate(hwnd: HWND, peek_topmost: bool) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: Standard Win32 SetWindowPos with SWP_SHOWWINDOW | SWP_NOACTIVATE.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        if peek_topmost {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            return;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
        if (ex_style & (WS_EX_TOPMOST.0 as usize)) != 0 {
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
        let anchor = scan_desktop_z_anchor(&[hwnd]);
        set_window_below_candidates(hwnd, &anchor, SWP_SHOWWINDOW);
    }
}

/// Places a desktop box window cleanly directly above the desktop wallpaper or peek topmost.
pub fn apply_desktop_z_order(hwnd: HWND, peek_topmost: bool) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: Standard Win32 SetWindowPos with SWP_NOACTIVATE.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        if !peek_topmost {
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
            if (ex_style & (WS_EX_TOPMOST.0 as usize)) != 0 {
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
            let anchor = scan_desktop_z_anchor(&[hwnd]);
            set_window_below_candidates(
                hwnd,
                &anchor,
                windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0),
            );
        } else {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Verifies all box windows remain visible (restoring if minimized/hidden by `Win+D` Show Desktop)
/// and sit immediately above the desktop wallpaper without covering active application windows.
/// Performs no `SetWindowPos` calls when the Z-order is already correct.
pub fn sync_desktop_boxes_z_order(box_hwnds: &[HWND], show_boxes: bool, peek_topmost: bool) {
    if !show_boxes || box_hwnds.is_empty() {
        return;
    }

    let mut restored_visibility = false;
    // SAFETY: Standard Win32 visibility/minimized state restoration without activating.
    unsafe {
        for &hwnd in box_hwnds {
            if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
                continue;
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                restored_visibility = true;
            } else if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
                restored_visibility = true;
            }
        }
    }

    if peek_topmost {
        if restored_visibility {
            for &hwnd in box_hwnds {
                apply_desktop_z_order(hwnd, true);
            }
        }
        return;
    }

    let anchor = scan_desktop_z_anchor(box_hwnds);
    if !restored_visibility && !anchor.seen_box_behind_desktop && !anchor.seen_box_above_app {
        return;
    }

    // Re-insert all boxes in sequence directly behind the lowest reachable app above desktop
    let mut prev: Option<HWND> = None;
    // SAFETY: Standard Win32 SetWindowPos with SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE.
    unsafe {
        for &hwnd in box_hwnds {
            if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
                continue;
            }
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
            if (ex_style & (WS_EX_TOPMOST.0 as usize)) != 0 {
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
            if let Some(p) = prev {
                let _ = SetWindowPos(
                    hwnd,
                    p,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else {
                set_window_below_candidates(
                    hwnd,
                    &anchor,
                    windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0),
                );
            }
            prev = Some(hwnd);
        }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayEnvironment {
    pub profile_key: String,
    pub primary_work: WorkArea,
    pub dpi: u32,
}

#[derive(Debug, Clone, Copy)]
struct MonitorSnapshot {
    mon: WorkArea,
    work: WorkArea,
    is_primary: bool,
}

unsafe extern "system" fn enum_monitor_snapshot_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(1);
    }
    // SAFETY: `lparam` points to `Vec<MonitorSnapshot>` on caller's stack during synchronous enum.
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<MonitorSnapshot>);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            const MONITORINFOF_PRIMARY_VAL: u32 = 1;
            list.push(MonitorSnapshot {
                mon: WorkArea {
                    left: info.rcMonitor.left,
                    top: info.rcMonitor.top,
                    right: info.rcMonitor.right,
                    bottom: info.rcMonitor.bottom,
                },
                work: WorkArea {
                    left: info.rcWork.left,
                    top: info.rcWork.top,
                    right: info.rcWork.right,
                    bottom: info.rcWork.bottom,
                },
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY_VAL) != 0,
            });
        }
    }
    BOOL(1)
}

/// Captures a stable fingerprint of all active monitor geometries + system DPI
/// (e.g. `"0,0,2560,1440@96"`), unaffected by minor taskbar auto-hide adjustments.
pub fn current_display_environment() -> DisplayEnvironment {
    let mut snaps: Vec<MonitorSnapshot> = Vec::new();
    let ptr = &mut snaps as *mut Vec<MonitorSnapshot>;
    // SAFETY: `EnumDisplayMonitors` synchronously invokes `enum_monitor_snapshot_proc`.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_snapshot_proc),
            LPARAM(ptr as isize),
        );
    }
    let dpi = unsafe { GetDpiForSystem() }.max(96);

    if snaps.is_empty() {
        let wa = primary_work_area();
        return DisplayEnvironment {
            profile_key: format!(
                "{},{},{},{}@{dpi}",
                wa.left,
                wa.top,
                wa.width(),
                wa.height()
            ),
            primary_work: wa,
            dpi,
        };
    }

    let primary_work = snaps
        .iter()
        .find(|s| s.is_primary)
        .or_else(|| snaps.first())
        .map(|s| s.work)
        .unwrap_or_else(primary_work_area);

    snaps.sort_by_key(|s| (s.mon.left, s.mon.top, s.mon.width(), s.mon.height()));
    let mut key_parts = Vec::with_capacity(snaps.len());
    for s in &snaps {
        key_parts.push(format!(
            "{},{},{},{}",
            s.mon.left,
            s.mon.top,
            s.mon.width(),
            s.mon.height()
        ));
    }

    DisplayEnvironment {
        profile_key: format!("{}@{dpi}", key_parts.join(";")),
        primary_work,
        dpi,
    }
}

/// Proportionally scales `(x, y, w, h)` from `src` work area into `dst` work area
/// while preserving aspect/layout distribution and keeping minimum usable bounds.
pub fn scale_rect_in_work_area(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: WorkArea,
    dst: WorkArea,
) -> (i32, i32, i32, i32) {
    let src_w = src.width().max(1) as f64;
    let src_h = src.height().max(1) as f64;
    let dst_w = dst.width().max(180) as f64;
    let dst_h = dst.height().max(120) as f64;

    let rx = (x - src.left) as f64 / src_w;
    let ry = (y - src.top) as f64 / src_h;
    let rw = w as f64 / src_w;
    let rh = h as f64 / src_h;

    let nw = ((rw * dst_w).round() as i32).clamp(180, dst.width().max(180));
    let nh = ((rh * dst_h).round() as i32).clamp(36, dst.height().max(36));
    let nx =
        (dst.left + (rx * dst_w).round() as i32).clamp(dst.left, (dst.right - nw).max(dst.left));
    let ny = (dst.top + (ry * dst_h).round() as i32).clamp(dst.top, (dst.bottom - nh).max(dst.top));
    (nx, ny, nw, nh)
}

pub fn unused_lresult() -> LRESULT {
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_z_anchor_and_sync_are_safe_without_real_explorer_windows() {
        let _ = desktop_insert_after_hwnd();
        sync_desktop_boxes_z_order(&[], true, false);
        sync_desktop_boxes_z_order(&[HWND::default()], false, false);
        sync_desktop_boxes_z_order(&[HWND::default()], true, false);
        apply_desktop_z_order(HWND::default(), false);
    }

    #[test]
    fn proportional_scaling_keeps_2k_layout_inside_1080p_without_overflow() {
        let src = WorkArea {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1400,
        };
        let dst = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let (x, y, w, h) = scale_rect_in_work_area(1566, 10, 987, 1343, src, dst);
        assert!(x >= 0 && x + w <= dst.right);
        assert!(y >= 0 && y + h <= dst.bottom);
        assert!((w - 740).abs() <= 2);
    }
}
