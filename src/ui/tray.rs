use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
    MOD_ALT, MOD_CONTROL, VK_CONTROL, VK_LMENU, VK_MENU, VK_RMENU, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu,
    GetCursorPos, GetSystemMetrics, PostMessageW, SetForegroundWindow, SetWindowsHookExW,
    TrackPopupMenu, UnhookWindowsHookEx, HHOOK, HICON, ICONINFO, KBDLLHOOKSTRUCT, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSLLHOOKSTRUCT, SM_CXDOUBLECLK, SM_CYDOUBLECLK,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::desktop::watcher::{
    WM_APP_DESKTOP_MOUSE, WM_APP_DOUBLE_ALT, WM_APP_DOUBLE_CLICK_DESKTOP,
};
use crate::ui::actions::{ActionDispatcher, AppAction};

pub const WM_APP_TRAY: u32 = WM_APP + 150;
pub const HOTKEY_ID_QUICK: i32 = 101;
pub const HOTKEY_ID_PEEK: i32 = 102;
pub const HOTKEY_ID_ORGANIZE: i32 = 103;

static HOOK_TARGET_HWND: AtomicUsize = AtomicUsize::new(0);
static LAST_ALT_UP_MS: AtomicU64 = AtomicU64::new(0);
static ALT_DOWN_CLEAN: AtomicUsize = AtomicUsize::new(0);
static ALT_TAP_COUNT: AtomicUsize = AtomicUsize::new(0);
static LAST_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_X: AtomicUsize = AtomicUsize::new(0);
static LAST_CLICK_Y: AtomicUsize = AtomicUsize::new(0);
pub static DESKTOP_MARQUEE_ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn create(hwnd: HWND) -> Self {
        let hicon = build_tray_icon();
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: hicon,
            ..Default::default()
        };
        let tip = "RustCoodesk - 桌面整理";
        for (i, ch) in tip.encode_utf16().take(127).enumerate() {
            nid.szTip[i] = ch;
        }
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
        Self { hwnd, hicon, added }
    }

    pub fn show_balloon_tip(&self, title: &str, body: &str) {
        if !self.added {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        for (i, ch) in title.encode_utf16().take(63).enumerate() {
            nid.szInfoTitle[i] = ch;
        }
        for (i, ch) in body.encode_utf16().take(255).enumerate() {
            nid.szInfo[i] = ch;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn show_menu(
        &self,
        boxes_visible: bool,
        peek_topmost: bool,
        quick_visible: bool,
        show_text_box_entry: bool,
        dispatcher: &ActionDispatcher,
    ) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(menu, MF_STRING, 1, w!("整理桌面"));
            let _ = AppendMenuW(menu, MF_STRING, 2, w!("新建收纳盒子"));
            let _ = AppendMenuW(menu, MF_STRING, 3, w!("创建映射盒子..."));
            if show_text_box_entry {
                let _ = AppendMenuW(menu, MF_STRING, 13, w!("创建文本盒子"));
            }
            let _ = AppendMenuW(menu, MF_STRING, 4, w!("开启最近文件盒子"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if boxes_visible {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                5,
                w!("显示桌面盒子"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if peek_topmost {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                6,
                w!("置顶查看桌面盒子 (Alt+D)"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if quick_visible {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                7,
                w!("显示精灵盒子 (双击Alt)"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 8, w!("立即备份当前布局"));
            let _ = AppendMenuW(menu, MF_STRING, 12, w!("还原 Coodesker 本地备份布局"));
            let _ = AppendMenuW(menu, MF_STRING, 9, w!("设置中心..."));
            let _ = AppendMenuW(menu, MF_STRING, 10, w!("打开日志目录"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 11, w!("退出 RustCoodesk"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);

            match cmd.0 {
                1 => dispatcher.dispatch(AppAction::OrganizeDesktop),
                2 => dispatcher.dispatch(AppAction::CreateOrganizerBox),
                3 => dispatcher.dispatch(AppAction::CreateMapBox),
                4 => dispatcher.dispatch(AppAction::CreateRecentBox),
                13 => dispatcher.dispatch(AppAction::CreateTextBox),
                5 => dispatcher.dispatch(AppAction::ToggleShowBoxes),
                6 => dispatcher.dispatch(AppAction::TogglePeekTopmost),
                7 => dispatcher.dispatch(AppAction::ToggleQuickBox),
                8 => dispatcher.dispatch(AppAction::BackupLayoutManual),
                12 => dispatcher.dispatch(AppAction::RestoreLatestCoodeskerBackup),
                9 => dispatcher.dispatch(AppAction::OpenSettings { tab: 0 }),
                10 => dispatcher.dispatch(AppAction::OpenLogFolder),
                11 => dispatcher.dispatch(AppAction::ExitApp),
                _ => {}
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
        if !self.hicon.0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

/// Builds a crisp 16x16 four-quadrant blue organizer icon in memory (no `.ico` file required).
fn build_tray_icon() -> HICON {
    let w = 16i32;
    let h = 16i32;
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.0.is_null() {
            return HICON::default();
        }
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(color_bmp) = CreateDIBSection(hdc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return HICON::default();
        };
        if color_bmp.0.is_null() || bits.is_null() {
            let _ = DeleteDC(hdc);
            return HICON::default();
        }
        let old = SelectObject(hdc, color_bmp);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) as usize;
                let in_tl = (1..=6).contains(&x) && (1..=6).contains(&y);
                let in_tr = (9..=14).contains(&x) && (1..=6).contains(&y);
                let in_bl = (1..=6).contains(&x) && (9..=14).contains(&y);
                let in_br = (9..=14).contains(&x) && (9..=14).contains(&y);
                px[idx] = if in_tl {
                    0xFF3B_82F6
                } else if in_tr {
                    0xFF60_A5FA
                } else if in_bl {
                    0xFF25_63EB
                } else if in_br {
                    0xFF93_C5FD
                } else {
                    0x0000_0000
                };
            }
        }
        let _ = SelectObject(hdc, old);
        let _ = DeleteDC(hdc);

        let mask_bmp: HBITMAP = CreateBitmap(w, h, 1, 1, None);
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        if !mask_bmp.0.is_null() {
            let _ = DeleteObject(mask_bmp);
        }
        icon
    }
}

pub struct GlobalShortcutsAndHooks {
    hwnd: HWND,
    kb_hook: HHOOK,
    mouse_hook: HHOOK,
}

impl GlobalShortcutsAndHooks {
    pub fn install(hwnd: HWND, quick_spec: &str, peek_spec: &str, organize_spec: &str) -> Self {
        HOOK_TARGET_HWND.store(hwnd.0 as usize, Ordering::SeqCst);
        unsafe {
            let kb_hook =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_kb_proc), None, 0).unwrap_or_default();
            let mouse_hook =
                SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), None, 0).unwrap_or_default();
            let inst = Self {
                hwnd,
                kb_hook,
                mouse_hook,
            };
            inst.reload_hotkeys(quick_spec, peek_spec, organize_spec);
            inst
        }
    }

    pub fn reload_hotkeys(&self, quick_spec: &str, peek_spec: &str, organize_spec: &str) {
        unsafe {
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID_QUICK);
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID_PEEK);
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID_ORGANIZE);

            let (qm, qk) = crate::config::parse_hotkey(quick_spec)
                .unwrap_or((MOD_ALT.0, VK_SPACE.0 as u32));
            let (pm, pk) =
                crate::config::parse_hotkey(peek_spec).unwrap_or((MOD_ALT.0, b'D' as u32));
            let (om, ok) = crate::config::parse_hotkey(organize_spec)
                .unwrap_or(((MOD_CONTROL | MOD_ALT).0, b'O' as u32));

            let _ = RegisterHotKey(self.hwnd, HOTKEY_ID_QUICK, HOT_KEY_MODIFIERS(qm), qk);
            let _ = RegisterHotKey(self.hwnd, HOTKEY_ID_PEEK, HOT_KEY_MODIFIERS(pm), pk);
            let _ = RegisterHotKey(self.hwnd, HOTKEY_ID_ORGANIZE, HOT_KEY_MODIFIERS(om), ok);
        }
    }
}

impl Drop for GlobalShortcutsAndHooks {
    fn drop(&mut self) {
        HOOK_TARGET_HWND.store(0, Ordering::SeqCst);
        unsafe {
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID_QUICK);
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID_PEEK);
            let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID_ORGANIZE);
            if !self.kb_hook.0.is_null() {
                let _ = UnhookWindowsHookEx(self.kb_hook);
            }
            if !self.mouse_hook.0.is_null() {
                let _ = UnhookWindowsHookEx(self.mouse_hook);
            }
        }
    }
}

unsafe extern "system" fn ll_kb_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if code >= 0 && lparam.0 != 0 {
        unsafe {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk = kb.vkCode as u16;
            let is_alt = vk == VK_LMENU.0 || vk == VK_RMENU.0;
            let msg = wparam.0 as u32;
            if is_alt {
                if msg == WM_SYSKEYDOWN || msg == WM_KEYDOWN {
                    ALT_DOWN_CLEAN.store(1, Ordering::Relaxed);
                } else if (msg == WM_SYSKEYUP || msg == WM_KEYUP)
                    && ALT_DOWN_CLEAN.swap(0, Ordering::Relaxed) == 1
                {
                    let now = GetTickCount64();
                    let prev = LAST_ALT_UP_MS.swap(now, Ordering::Relaxed);
                    let alt_dbl_ms = (GetDoubleClickTime() as u64).clamp(450, 650);
                    if now.saturating_sub(prev) <= alt_dbl_ms {
                        let taps = ALT_TAP_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                        if taps >= 1 {
                            ALT_TAP_COUNT.store(0, Ordering::Relaxed);
                            LAST_ALT_UP_MS.store(0, Ordering::Relaxed);
                            let raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                            if raw != 0 {
                                let _ = PostMessageW(
                                    HWND(raw as *mut _),
                                    WM_APP_DOUBLE_ALT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    } else {
                        ALT_TAP_COUNT.store(0, Ordering::Relaxed);
                    }
                }
            } else {
                // Any other key cancels clean Alt tap sequence
                ALT_DOWN_CLEAN.store(0, Ordering::Relaxed);
                ALT_TAP_COUNT.store(0, Ordering::Relaxed);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn ll_mouse_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN {
            LAST_CLICK_MS.store(0, Ordering::Relaxed);
            if DESKTOP_MARQUEE_ACTIVE.load(Ordering::Relaxed) {
                let raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                if raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_DESKTOP_MOUSE,
                            WPARAM(2),
                            LPARAM(0),
                        );
                    }
                }
            }
        } else if msg == WM_MOUSEMOVE && lparam.0 != 0 {
            if DESKTOP_MARQUEE_ACTIVE.load(Ordering::Relaxed) {
                unsafe {
                    let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                    let raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                    if raw != 0 {
                        let packed = ((ms.pt.y as i16 as u16 as isize) << 16)
                            | (ms.pt.x as i16 as u16 as isize);
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_DESKTOP_MOUSE,
                            WPARAM(1),
                            LPARAM(packed),
                        );
                    }
                }
            }
        } else if msg == WM_LBUTTONUP && lparam.0 != 0 {
            if DESKTOP_MARQUEE_ACTIVE.load(Ordering::Relaxed) {
                unsafe {
                    let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                    let raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                    if raw != 0 {
                        let packed = ((ms.pt.y as i16 as u16 as isize) << 16)
                            | (ms.pt.x as i16 as u16 as isize);
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_DESKTOP_MOUSE,
                            WPARAM(2),
                            LPARAM(packed),
                        );
                    }
                }
            }
        } else if msg == WM_LBUTTONDOWN && lparam.0 != 0 {
            unsafe {
                let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                if raw != 0 {
                    let packed = ((ms.pt.y as i16 as u16 as isize) << 16)
                        | (ms.pt.x as i16 as u16 as isize);
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_DESKTOP_MOUSE,
                        WPARAM(0),
                        LPARAM(packed),
                    );
                }

                let any_modifier = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0
                    || (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0
                    || (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                if any_modifier {
                    LAST_CLICK_MS.store(0, Ordering::Relaxed);
                    return CallNextHookEx(None, code, wparam, lparam);
                }

                let now = GetTickCount64();
                let prev = LAST_CLICK_MS.swap(now, Ordering::Relaxed);
                let px =
                    LAST_CLICK_X.swap(ms.pt.x as isize as usize, Ordering::Relaxed) as isize as i32;
                let py =
                    LAST_CLICK_Y.swap(ms.pt.y as isize as usize, Ordering::Relaxed) as isize as i32;
                let dbl = GetDoubleClickTime() as u64;
                let max_dx = (GetSystemMetrics(SM_CXDOUBLECLK) / 2).max(6);
                let max_dy = (GetSystemMetrics(SM_CYDOUBLECLK) / 2).max(6);
                if now.saturating_sub(prev) <= dbl
                    && (ms.pt.x - px).abs() <= max_dx
                    && (ms.pt.y - py).abs() <= max_dy
                {
                    LAST_CLICK_MS.store(0, Ordering::Relaxed);
                    let raw = HOOK_TARGET_HWND.load(Ordering::Relaxed);
                    if raw != 0 {
                        let packed = ((ms.pt.y as i16 as u16 as usize) << 16)
                            | (ms.pt.x as i16 as u16 as usize);
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_DOUBLE_CLICK_DESKTOP,
                            WPARAM(packed),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
