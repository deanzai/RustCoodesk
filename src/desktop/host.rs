use windows::core::{w, Interface, PCWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromPoint, AccessibleObjectFromWindow, CUIAutomation, IAccessible,
    IUIAutomation, UIA_GroupControlTypeId, UIA_ListControlTypeId, UIA_PaneControlTypeId,
    UIA_WindowControlTypeId, ROLE_SYSTEM_CLIENT, ROLE_SYSTEM_GROUPING, ROLE_SYSTEM_LIST,
    ROLE_SYSTEM_PANE, ROLE_SYSTEM_WINDOW,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetAncestor, GetClassNameW, GetCursorPos,
    GetSystemMetrics, GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    SendMessageTimeoutW, SetWindowPos, ShowWindow, WindowFromPoint, GA_ROOT, GWL_EXSTYLE,
    GW_HWNDNEXT, GW_HWNDPREV, GW_OWNER, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
    OBJID_CLIENT, SMTO_NORMAL, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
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

/// Result of hit-testing a screen coordinate on the Windows desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopPointHit {
    NotDesktop,
    DesktopIcon,
    DesktopBlank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopSurfaceKind {
    NotDesktop,
    DesktopListView,
    DesktopBackground,
}

fn window_pid(hwnd: HWND) -> u32 {
    if hwnd.0.is_null() {
        return 0;
    }
    let mut pid: u32 = 0;
    // SAFETY: Standard Win32 thread/process ID query for a valid HWND.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// Direct result from querying `SysListView32`'s own `IAccessible::accHitTest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectHitTestOutcome {
    BlankSelf,
    IconChild,
    OutsideOrEmpty,
}

fn is_desktop_workerw(hwnd: HWND, host_pid: u32) -> bool {
    if hwnd.0.is_null() || host_pid == 0 {
        return false;
    }
    // SAFETY: `GetWindowTextLengthW` and `window_class_name` are safe for valid HWNDs.
    unsafe {
        window_pid(hwnd) == host_pid
            && GetWindowTextLengthW(hwnd) == 0
            && window_class_name(hwnd) == "WorkerW"
    }
}

fn classify_desktop_hwnd(hwnd: HWND, handles: DesktopShellHandles) -> DesktopSurfaceKind {
    if hwnd.0.is_null() {
        return DesktopSurfaceKind::NotDesktop;
    }
    // SAFETY: `IsWindow`, `GetAncestor`, `GetWindowTextLengthW`, and `window_class_name` are safe for valid HWNDs.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return DesktopSurfaceKind::NotDesktop;
        }
        if !handles.list_view.0.is_null() && hwnd == handles.list_view {
            return DesktopSurfaceKind::DesktopListView;
        }
        if (!handles.def_view.0.is_null() && hwnd == handles.def_view)
            || (!handles.progman.0.is_null() && hwnd == handles.progman)
            || (!handles.worker_w.0.is_null() && hwnd == handles.worker_w)
        {
            return DesktopSurfaceKind::DesktopBackground;
        }

        // Secondary monitors / wallpaper host WorkerW windows (and their child canvas layers)
        // belong to Explorer and have no title.
        let host_hwnd = if !handles.progman.0.is_null() {
            handles.progman
        } else {
            handles.def_view
        };
        let host_pid = window_pid(host_hwnd);
        if is_desktop_workerw(hwnd, host_pid) {
            return DesktopSurfaceKind::DesktopBackground;
        }

        let root = GetAncestor(hwnd, GA_ROOT);
        if !root.0.is_null()
            && root != hwnd
            && ((!handles.progman.0.is_null() && root == handles.progman)
                || (!handles.worker_w.0.is_null() && root == handles.worker_w)
                || is_desktop_workerw(root, host_pid))
        {
            return DesktopSurfaceKind::DesktopBackground;
        }
    }
    DesktopSurfaceKind::NotDesktop
}

/// Checks whether a window handle belongs strictly to the real Windows desktop surface
/// (`Progman`, desktop `WorkerW`, desktop `SHELLDLL_DefView`, or desktop `SysListView32`).
pub fn is_desktop_surface_hwnd(hwnd: HWND) -> bool {
    classify_desktop_hwnd(hwnd, find_desktop_handles(false)) != DesktopSurfaceKind::NotDesktop
}

/// Pure classifier combining MSAA (`child_id`, `accRole`) and UIA (`ControlType`) probe results
/// on desktop `SysListView32` to distinguish desktop icons from blank desktop background.
pub fn classify_listview_accessibility_hit(
    msaa_probe: Option<(i32, Option<u32>)>,
    uia_control_type: Option<i32>,
) -> DesktopPointHit {
    let (msaa_icon, msaa_blank) = match msaa_probe {
        Some((child_id, role_opt)) => {
            let is_container_role = |r: u32| {
                matches!(
                    r,
                    ROLE_SYSTEM_LIST
                        | ROLE_SYSTEM_CLIENT
                        | ROLE_SYSTEM_WINDOW
                        | ROLE_SYSTEM_PANE
                        | ROLE_SYSTEM_GROUPING
                )
            };
            let icon = child_id > 0 || role_opt.is_some_and(|r| !is_container_role(r));
            let blank = child_id == 0 && role_opt.is_some_and(is_container_role);
            (icon, blank)
        }
        None => (false, false),
    };

    let (uia_icon, uia_blank) = match uia_control_type {
        Some(ct) => {
            let blank = ct == UIA_ListControlTypeId.0
                || ct == UIA_PaneControlTypeId.0
                || ct == UIA_WindowControlTypeId.0
                || ct == UIA_GroupControlTypeId.0;
            (!blank, blank)
        }
        None => (false, false),
    };

    if msaa_icon || uia_icon {
        DesktopPointHit::DesktopIcon
    } else if msaa_blank || uia_blank {
        DesktopPointHit::DesktopBlank
    } else {
        DesktopPointHit::NotDesktop
    }
}

/// Combines direct `SysListView32` `accHitTest` with MSAA/UIA fallback probes.
/// Trusting `BlankSelf` / `IconChild` avoids cross-monitor mixed-DPI UIA noise overriding SysListView32.
pub fn classify_listview_hit_probes(
    direct_hit: Option<DirectHitTestOutcome>,
    msaa_probe: Option<(i32, Option<u32>)>,
    uia_control_type: Option<i32>,
) -> DesktopPointHit {
    match direct_hit {
        Some(DirectHitTestOutcome::IconChild) => DesktopPointHit::DesktopIcon,
        Some(DirectHitTestOutcome::BlankSelf) => DesktopPointHit::DesktopBlank,
        Some(DirectHitTestOutcome::OutsideOrEmpty) | None => {
            classify_listview_accessibility_hit(msaa_probe, uia_control_type)
        }
    }
}

fn probe_listview_direct_acc_hittest(list_view: HWND, pt: POINT) -> Option<DirectHitTestOutcome> {
    let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: Standard out-of-process MSAA query bound directly to `SysListView32` `OBJID_CLIENT`.
    unsafe {
        if AccessibleObjectFromWindow(
            list_view,
            OBJID_CLIENT.0 as u32,
            &IAccessible::IID,
            &mut raw,
        )
        .is_err()
            || raw.is_null()
        {
            return None;
        }
        let acc = IAccessible::from_raw(raw);
        let var = acc.accHitTest(pt.x, pt.y).ok()?;
        if var.is_empty() {
            Some(DirectHitTestOutcome::OutsideOrEmpty)
        } else if i32::try_from(&var) == Ok(0) {
            Some(DirectHitTestOutcome::BlankSelf)
        } else {
            Some(DirectHitTestOutcome::IconChild)
        }
    }
}

fn probe_msaa_at_point(pt: POINT) -> Option<(i32, Option<u32>)> {
    let mut acc: Option<IAccessible> = None;
    let mut var_child = VARIANT::default();
    // SAFETY: Standard out-of-process MSAA point query; caller lives on STA thread.
    unsafe {
        if AccessibleObjectFromPoint(pt, &mut acc, &mut var_child).is_err() {
            return None;
        }
        let acc = acc?;
        let child_id = i32::try_from(&var_child).unwrap_or(0);
        let role_opt = acc
            .get_accRole(&var_child)
            .ok()
            .and_then(|v| i32::try_from(&v).ok())
            .and_then(|r| u32::try_from(r).ok());
        Some((child_id, role_opt))
    }
}

fn probe_uia_control_type_at_point(pt: POINT) -> Option<i32> {
    // SAFETY: Short-lived local `IUIAutomation` COM instance drops before function returns.
    unsafe {
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let elem = uia.ElementFromPoint(pt).ok()?;
        let ct = elem.CurrentControlType().ok()?;
        Some(ct.0)
    }
}

/// Distinguishes whether a screen coordinate hits an actual desktop icon, blank desktop space,
/// or a non-desktop window without injecting into `explorer.exe`.
pub fn hit_test_desktop_point(pt: POINT) -> DesktopPointHit {
    let target = unsafe { WindowFromPoint(pt) };
    let handles = find_desktop_handles(false);
    match classify_desktop_hwnd(target, handles) {
        DesktopSurfaceKind::NotDesktop => DesktopPointHit::NotDesktop,
        DesktopSurfaceKind::DesktopBackground => DesktopPointHit::DesktopBlank,
        DesktopSurfaceKind::DesktopListView => {
            if unsafe { !IsWindowVisible(target).as_bool() } {
                return DesktopPointHit::DesktopBlank;
            }
            let direct = probe_listview_direct_acc_hittest(target, pt);
            if matches!(
                direct,
                Some(DirectHitTestOutcome::BlankSelf | DirectHitTestOutcome::IconChild)
            ) {
                return classify_listview_hit_probes(direct, None, None);
            }
            let msaa = probe_msaa_at_point(pt);
            if classify_listview_accessibility_hit(msaa, None) == DesktopPointHit::DesktopIcon {
                return DesktopPointHit::DesktopIcon;
            }
            let uia = probe_uia_control_type_at_point(pt);
            classify_listview_hit_probes(direct, msaa, uia)
        }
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
        if has_owner(hwnd) {
            return false;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
        if (ex_style & (WS_EX_TOPMOST.0 as usize)) != 0 {
            return false;
        }
        if (ex_style & (WS_EX_TOOLWINDOW.0 as usize)) != 0
            && (ex_style & (WS_EX_NOACTIVATE.0 as usize)) != 0
        {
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
                | "RustCoodeskQuickBoxWnd"
                | "RustCoodeskSettingsWnd"
                | "RustCoodeskControllerWnd"
                | "Progman"
                | "WorkerW"
                | "SHELLDLL_DefView"
                | "SysListView32"
        )
    }
}

/// Strategy for placing desktop boxes along the Z-order without ever covering open applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZOrderPlacement {
    BelowNormalApps,
    AboveEmptyDesktop,
    Bottom,
}

/// Pure decision rule for desktop Z-order insertion:
/// never promote to `HWND_TOP` when normal application windows exist.
pub fn decide_z_order_placement(has_normal_apps: bool, has_desktop_host: bool) -> ZOrderPlacement {
    if has_normal_apps {
        ZOrderPlacement::BelowNormalApps
    } else if has_desktop_host {
        ZOrderPlacement::AboveEmptyDesktop
    } else {
        ZOrderPlacement::Bottom
    }
}

use std::cell::Cell;

thread_local! {
    static IN_HOST_ZORDER_SYNC: Cell<bool> = const { Cell::new(false) };
}

/// Returns `true` when `host.rs` itself is executing a verified Z-order placement,
/// so `WM_WINDOWPOSCHANGING` must not rewrite our explicit `HWND_BOTTOM` call.
pub fn is_in_host_zorder_sync() -> bool {
    IN_HOST_ZORDER_SYNC.with(Cell::get)
}

fn with_host_zorder_sync<R>(f: impl FnOnce() -> R) -> R {
    IN_HOST_ZORDER_SYNC.with(|flag| {
        let prev = flag.replace(true);
        let res = f();
        flag.set(prev);
        res
    })
}

fn is_window_behind_desktop(hwnd: HWND) -> bool {
    let handles = find_desktop_handles(false);
    let mut seen_desktop = false;
    // SAFETY: Read-only top-level Z-order scan bounded by 2048 steps.
    unsafe {
        let mut cur = GetTopWindow(None).unwrap_or_default();
        let mut steps = 0usize;
        while !cur.0.is_null() && steps < 2048 {
            steps += 1;
            if cur == hwnd {
                return seen_desktop;
            }
            let is_desktop_host = ((!handles.worker_w.0.is_null() && cur == handles.worker_w)
                || (!handles.progman.0.is_null() && cur == handles.progman))
                && IsWindowVisible(cur).as_bool();
            if is_desktop_host {
                seen_desktop = true;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    false
}

struct DesktopZAnchor {
    candidates_above_desktop: Vec<HWND>,
    desktop_prev_window: Option<HWND>,
    placement: ZOrderPlacement,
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

    let mut desktop_prev_window = None;
    if let Some(desk) = first_desktop {
        // SAFETY: Walks upward with `GW_HWNDPREV` skipping own box windows, bounded by 256 steps.
        unsafe {
            let mut prev = GetWindow(desk, GW_HWNDPREV).unwrap_or_default();
            let mut steps = 0usize;
            while !prev.0.is_null() && steps < 256 {
                steps += 1;
                if !box_hwnds.contains(&prev) {
                    desktop_prev_window = Some(prev);
                    break;
                }
                prev = GetWindow(prev, GW_HWNDPREV).unwrap_or_default();
            }
        }
    }

    let placement = decide_z_order_placement(
        !candidates_above_desktop.is_empty(),
        first_desktop.is_some(),
    );

    DesktopZAnchor {
        candidates_above_desktop,
        desktop_prev_window,
        placement,
        seen_box_behind_desktop,
        seen_box_above_app,
    }
}

/// Inserts `hwnd` below all normal application windows (including elevated/UWP apps)
/// while keeping it above the desktop wallpaper (`Progman`/`WorkerW`).
unsafe fn set_window_below_candidates(
    hwnd: HWND,
    anchor: &DesktopZAnchor,
    extra_flags: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | extra_flags;
    // SAFETY: Caller verified `hwnd` is a valid window handle.
    unsafe {
        with_host_zorder_sync(|| match anchor.placement {
            ZOrderPlacement::BelowNormalApps => {
                // First push cleanly to HWND_BOTTOM: unlike inserting after an elevated/UIPI
                // or protected UWP window, HWND_BOTTOM reliably places the box below every app.
                let _ = SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, flags);
                if !is_window_behind_desktop(hwnd) {
                    return;
                }
                // Only if HWND_BOTTOM landed behind Progman/WorkerW, pull directly above desktop.
                if let Some(prev) = anchor.desktop_prev_window {
                    if prev != hwnd
                        && SetWindowPos(hwnd, prev, 0, 0, 0, 0, flags).is_ok()
                        && !is_window_behind_desktop(hwnd)
                    {
                        return;
                    }
                }
                for &cand in anchor.candidates_above_desktop.iter().rev() {
                    if cand != hwnd
                        && SetWindowPos(hwnd, cand, 0, 0, 0, 0, flags).is_ok()
                        && !is_window_behind_desktop(hwnd)
                    {
                        return;
                    }
                }
            }
            ZOrderPlacement::AboveEmptyDesktop => {
                if let Some(prev) = anchor.desktop_prev_window {
                    if prev != hwnd && SetWindowPos(hwnd, prev, 0, 0, 0, 0, flags).is_ok() {
                        return;
                    }
                }
                let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, flags);
            }
            ZOrderPlacement::Bottom => {
                let _ = SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, flags);
            }
        });
    }
}

/// Returns the safest Win32 Z-order anchor (`last_normal_app`, `desktop_prev_window`, or `HWND_BOTTOM`)
/// so desktop boxes stay **above** `Progman`/`WorkerW` wallpaper and **below** open apps.
pub fn desktop_insert_after_hwnd() -> HWND {
    let anchor = scan_desktop_z_anchor(&[]);
    match anchor.placement {
        ZOrderPlacement::BelowNormalApps => anchor
            .candidates_above_desktop
            .last()
            .copied()
            .or(anchor.desktop_prev_window)
            .unwrap_or(HWND_BOTTOM),
        ZOrderPlacement::AboveEmptyDesktop => anchor.desktop_prev_window.unwrap_or(HWND_TOP),
        ZOrderPlacement::Bottom => HWND_BOTTOM,
    }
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
                show_desktop_box_no_activate(hwnd, peek_topmost);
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

    #[test]
    fn listview_hit_classifier_detects_icons_blank_and_inconclusive_cases() {
        use windows::Win32::UI::Accessibility::{
            UIA_EditControlTypeId, UIA_ListItemControlTypeId, ROLE_SYSTEM_LISTITEM,
        };

        // 1. MSAA child_id > 0 indicates direct icon child hit
        assert_eq!(
            classify_listview_accessibility_hit(Some((3, Some(ROLE_SYSTEM_LIST))), None),
            DesktopPointHit::DesktopIcon
        );
        // 2. MSAA child_id == 0 with LISTITEM role indicates icon hit
        assert_eq!(
            classify_listview_accessibility_hit(Some((0, Some(ROLE_SYSTEM_LISTITEM))), None),
            DesktopPointHit::DesktopIcon
        );
        // 3. MSAA reports blank container, but UIA spots icon / inline rename edit -> icon wins
        assert_eq!(
            classify_listview_accessibility_hit(
                Some((0, Some(ROLE_SYSTEM_LIST))),
                Some(UIA_ListItemControlTypeId.0)
            ),
            DesktopPointHit::DesktopIcon
        );
        assert_eq!(
            classify_listview_accessibility_hit(
                Some((0, Some(ROLE_SYSTEM_LIST))),
                Some(UIA_EditControlTypeId.0)
            ),
            DesktopPointHit::DesktopIcon
        );
        // 4. Both MSAA and UIA confirm list/pane container -> blank desktop space
        assert_eq!(
            classify_listview_accessibility_hit(
                Some((0, Some(ROLE_SYSTEM_LIST))),
                Some(UIA_ListControlTypeId.0)
            ),
            DesktopPointHit::DesktopBlank
        );
        // 5. One probe fails while the other confirms container -> blank desktop space
        assert_eq!(
            classify_listview_accessibility_hit(None, Some(UIA_PaneControlTypeId.0)),
            DesktopPointHit::DesktopBlank
        );
        assert_eq!(
            classify_listview_accessibility_hit(Some((0, Some(ROLE_SYSTEM_CLIENT))), None),
            DesktopPointHit::DesktopBlank
        );
        // 6. Both probes unavailable -> conservative NotDesktop (never hide accidentally)
        assert_eq!(
            classify_listview_accessibility_hit(None, None),
            DesktopPointHit::NotDesktop
        );
    }

    #[test]
    fn direct_acc_hittest_takes_precedence_over_noisy_uia_on_multimonitor() {
        // Direct accHitTest = BlankSelf must return DesktopBlank directly without falling through
        // to mixed-DPI UIA noise; direct IconChild must always return DesktopIcon.
        assert_eq!(
            classify_listview_hit_probes(
                Some(DirectHitTestOutcome::BlankSelf),
                Some((0, Some(ROLE_SYSTEM_LIST))),
                Some(UIA_GroupControlTypeId.0)
            ),
            DesktopPointHit::DesktopBlank
        );
        assert_eq!(
            classify_listview_hit_probes(Some(DirectHitTestOutcome::IconChild), None, None),
            DesktopPointHit::DesktopIcon
        );
        // OutsideOrEmpty / None falls back cleanly and recognizes grouping containers
        assert_eq!(
            classify_listview_hit_probes(
                Some(DirectHitTestOutcome::OutsideOrEmpty),
                Some((0, Some(ROLE_SYSTEM_GROUPING))),
                Some(UIA_GroupControlTypeId.0)
            ),
            DesktopPointHit::DesktopBlank
        );
        assert_eq!(
            classify_listview_hit_probes(None, None, None),
            DesktopPointHit::NotDesktop
        );
    }

    #[test]
    fn z_order_placement_never_promotes_above_open_folder_apps() {
        assert_eq!(
            decide_z_order_placement(true, true),
            ZOrderPlacement::BelowNormalApps
        );
        assert_eq!(
            decide_z_order_placement(true, false),
            ZOrderPlacement::BelowNormalApps
        );
        assert_eq!(
            decide_z_order_placement(false, true),
            ZOrderPlacement::AboveEmptyDesktop
        );
        assert_eq!(
            decide_z_order_placement(false, false),
            ZOrderPlacement::Bottom
        );
    }
}
