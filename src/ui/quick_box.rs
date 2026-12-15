use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateRectRgn,
    CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect,
    SelectClipRgn, SelectObject, SetBkMode, SetTextColor, DEFAULT_GUI_FONT, HBRUSH, HDC, HFONT,
    HRGN, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::Graphics::GdiPlus::{
    CombineModeReplace, GdipCreateBitmapFromScan0, GdipCreateFromHDC, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteFont, GdipDeleteGraphics, GdipDeletePen,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawImageRectI, GdipDrawLine, GdipDrawRectangle,
    GdipFillRectangle, GdipSetClipRect, GdipSetSmoothingMode, GdipSetTextRenderingHint, GpBitmap,
    GpBrush, GpFont, GpGraphics, GpImage, GpPen, GpSolidFill, GpStringFormat, RectF,
    SmoothingModeHighQuality, Status, TextRenderingHintAntiAlias, UnitPixel,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsWindow, IsWindowVisible, MoveWindow,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
    ES_AUTOHSCROLL, GWLP_USERDATA, HTCAPTION, HTCLIENT, HWND_NOTOPMOST, HWND_TOPMOST, LWA_ALPHA,
    SC_KEYMENU, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_APP,
    WM_CHAR, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT, WM_DESTROY, WM_EXITSIZEMOVE, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCHITTEST,
    WM_PAINT, WM_SETFONT, WM_SYSCOMMAND, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};

use crate::config::QuickBoxConfig;
use crate::desktop::host::active_screen_work_area;
use crate::desktop::shell::IconBitmap;
use crate::rules::DesktopItem;
use crate::ui::actions::{ActionDispatcher, AppAction};
use crate::ui::gdi::{
    fit_expanded_item_rect, gdiplus_create_font, gdiplus_create_format,
    gdiplus_draw_text_with_brushes, gdiplus_fill_round_rect_with_brush,
    gdiplus_measure_text_height, gdiplus_stroke_round_rect, AlignH, AlignV,
};

const ID_SEARCH_EDIT: usize = 3001;
const ID_EDIT_SUBCLASS: usize = 1;
const EN_CHANGE_NOTIFY: u32 = 0x0300;
const HEADER_H: i32 = 54;
const WM_APP_QUICK_ESC: u32 = WM_APP + 101;
const WM_APP_QUICK_RETURN: u32 = WM_APP + 102;

#[inline]
fn close_button_rect(w: i32) -> RECT {
    RECT {
        left: w - 38,
        top: 13,
        right: w - 12,
        bottom: 41,
    }
}

#[inline]
fn pt_in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub struct QuickBoxWindow {
    hwnd: HWND,
    state: Rc<RefCell<QuickBoxState>>,
}

struct QuickBoxState {
    text_renderer: Option<super::directwrite::TextRenderer>,
    config: QuickBoxConfig,
    edit_hwnd: HWND,
    font: HFONT,
    edit_bg: HBRUSH,
    gp_font: *mut GpFont,
    gp_fmt: *mut GpStringFormat,
    gp_text_brush: *mut GpSolidFill,
    gp_shadow_brush: *mut GpSolidFill,
    gp_sel_brush: *mut GpSolidFill,
    gp_sel_exp_brush: *mut GpSolidFill,
    gp_hov_brush: *mut GpSolidFill,
    all_items: Vec<DesktopItem>,
    filtered_items: Vec<DesktopItem>,
    icons: HashMap<PathBuf, Arc<IconBitmap>>,
    item_rects: Vec<RECT>,
    selected_idx: usize,
    hovered_idx: Option<usize>,
    close_hovered: bool,
    scroll_y: i32,
    content_height: i32,
    query: String,
    dispatcher: ActionDispatcher,
}

impl QuickBoxWindow {
    pub fn register_class() {
        // SAFETY: Registers window class once.
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(quick_wndproc),
                hInstance: hinst.into(),
                lpszClassName: w!("RustCoodeskQuickBoxWnd"),
                hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
                    None,
                    windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
                )
                .unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }
    }

    pub fn create(cfg: QuickBoxConfig, dispatcher: ActionDispatcher) -> Option<Self> {
        let font = unsafe {
            CreateFontW(
                -15,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w!("Microsoft YaHei UI"),
            )
        };
        let edit_bg = unsafe { CreateSolidBrush(COLORREF(0x002B_231E)) };
        let (
            gp_font,
            gp_fmt,
            gp_text_brush,
            gp_shadow_brush,
            gp_sel_brush,
            gp_sel_exp_brush,
            gp_hov_brush,
        ) = unsafe {
            let mut tb = std::ptr::null_mut();
            let mut sb = std::ptr::null_mut();
            let mut selb = std::ptr::null_mut();
            let mut seb = std::ptr::null_mut();
            let mut hb = std::ptr::null_mut();
            let _ = GdipCreateSolidFill(0xFFF4_F7FA, &mut tb);
            let _ = GdipCreateSolidFill(0x8000_0000, &mut sb);
            let _ = GdipCreateSolidFill(0x583B_82F6, &mut selb);
            let _ = GdipCreateSolidFill(0xF21A_335C, &mut seb);
            let _ = GdipCreateSolidFill(0x33FF_FFFF, &mut hb);
            (
                gdiplus_create_font("Microsoft YaHei UI", 14.0),
                gdiplus_create_format(AlignH::Center, AlignV::Near, false),
                tb,
                sb,
                selb,
                seb,
                hb,
            )
        };

        let state = Rc::new(RefCell::new(QuickBoxState {
            text_renderer: super::directwrite::TextRenderer::new().ok(),
            config: cfg.clone(),
            edit_hwnd: HWND::default(),
            font,
            edit_bg,
            gp_font,
            gp_fmt,
            gp_text_brush,
            gp_shadow_brush,
            gp_sel_brush,
            gp_sel_exp_brush,
            gp_hov_brush,
            all_items: Vec::new(),
            filtered_items: Vec::new(),
            icons: HashMap::new(),
            item_rects: Vec::new(),
            selected_idx: 0,
            hovered_idx: None,
            close_hovered: false,
            scroll_y: 0,
            content_height: 0,
            query: String::new(),
            dispatcher,
        }));

        let raw = Rc::into_raw(Rc::clone(&state));
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        // SAFETY: `raw` is stored in GWLP_USERDATA and released in WM_DESTROY.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                w!("RustCoodeskQuickBoxWnd"),
                w!("精灵盒子"),
                WS_POPUP | WS_CLIPCHILDREN,
                cfg.x,
                cfg.y,
                cfg.width,
                cfg.height,
                None,
                None,
                hinst,
                Some(raw.cast()),
            )
            .unwrap_or_default()
        };

        if hwnd.0.is_null() {
            unsafe {
                let _ = Rc::from_raw(raw);
            }
            return None;
        }

        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 242, LWA_ALPHA);
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const _) as *const _,
                std::mem::size_of_val(&corner) as u32,
            );

            let edit = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                20,
                16,
                (cfg.width - 108).max(140),
                24,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(ID_SEARCH_EDIT as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();
            let use_f = if !font.0.is_null() {
                font
            } else {
                HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
            };
            let _ = SendMessageW(edit, WM_SETFONT, WPARAM(use_f.0 as usize), LPARAM(1));
            let _ = SetWindowSubclass(
                edit,
                Some(edit_subclass_proc),
                ID_EDIT_SUBCLASS,
                hwnd.0 as usize,
            );
            state.borrow_mut().edit_hwnd = edit;
        }

        let win = Self { hwnd, state };
        win.apply_topmost(cfg.topmost);
        crate::ui::gdi::apply_window_blur(hwnd, cfg.blur, 35);
        Some(win)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn update_items(
        &self,
        cfg: QuickBoxConfig,
        items: Vec<DesktopItem>,
        icons: HashMap<PathBuf, Arc<IconBitmap>>,
    ) {
        {
            let mut st = self.state.borrow_mut();
            st.config = cfg.clone();
            st.all_items = items;
            st.icons = icons;
            refilter(&mut st);
        }
        self.apply_topmost(cfg.topmost);
        crate::ui::gdi::apply_window_blur(self.hwnd, cfg.blur, 35);
        if unsafe { IsWindow(self.hwnd).as_bool() && IsWindowVisible(self.hwnd).as_bool() } {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindow(self.hwnd).as_bool() && IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn toggle(&self) {
        if self.is_visible() {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn show(&self) {
        if unsafe { !IsWindow(self.hwnd).as_bool() } {
            return;
        }
        let (w, h, topmost, edit) = {
            let mut st = self.state.borrow_mut();
            let wa = active_screen_work_area();
            let w = st.config.width;
            let h = st.config.height;
            st.config.x = wa.left + (wa.width() - w) / 2;
            st.config.y = wa.top + (wa.height() - h) / 2;
            st.close_hovered = false;
            (w, h, st.config.topmost, st.edit_hwnd)
        };
        let (x, y) = {
            let st = self.state.borrow();
            (st.config.x, st.config.y)
        };
        unsafe {
            let _ = MoveWindow(self.hwnd, x, y, w, h, true);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetWindowPos(
                self.hwnd,
                if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(edit);
            const EM_SETSEL_MSG: u32 = 0x00B1;
            let _ = SendMessageW(edit, EM_SETSEL_MSG, WPARAM(0), LPARAM(-1isize));
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn hide(&self) {
        if unsafe { IsWindow(self.hwnd).as_bool() } {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn apply_topmost(&self, topmost: bool) {
        if unsafe { !IsWindow(self.hwnd).as_bool() } {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for QuickBoxWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() && unsafe { IsWindow(self.hwnd).as_bool() } {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn refilter(st: &mut QuickBoxState) {
    let q = st.query.trim().to_ascii_lowercase();
    st.filtered_items = if q.is_empty() {
        st.all_items.clone()
    } else {
        st.all_items
            .iter()
            .filter(|it| {
                it.display_name.to_ascii_lowercase().contains(&q)
                    || it.name.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    };
    if st.selected_idx >= st.filtered_items.len() {
        st.selected_idx = 0;
    }
    st.scroll_y = 0;
}

unsafe extern "system" fn quick_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Rc managed via GWLP_USERDATA across WM_CREATE..WM_DESTROY.
    unsafe {
        if msg == WM_CREATE {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return LRESULT(0);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<QuickBoxState>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_DESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let rc = Rc::from_raw(ptr);
            let st = rc.borrow();
            if !st.font.0.is_null() {
                let _ = DeleteObject(st.font);
            }
            if !st.edit_bg.0.is_null() {
                let _ = DeleteObject(st.edit_bg);
            }
            if !st.gp_font.is_null() {
                let _ = GdipDeleteFont(st.gp_font);
            }
            if !st.gp_fmt.is_null() {
                let _ = GdipDeleteStringFormat(st.gp_fmt);
            }
            for b in [
                st.gp_text_brush,
                st.gp_shadow_brush,
                st.gp_sel_brush,
                st.gp_sel_exp_brush,
                st.gp_hov_brush,
            ] {
                if !b.is_null() {
                    let _ = GdipDeleteBrush(b as *mut GpBrush);
                }
            }
            return LRESULT(0);
        }

        let rc = Rc::from_raw(ptr);
        let res = handle_quick_msg(hwnd, msg, wparam, lparam, &rc);
        let _ = Rc::into_raw(rc);
        res
    }
}

/// Subclass procedure for the search `EDIT` child so ESC closes the QuickBox,
/// Enter opens the selected item, and Up/Down navigates without system beeps.
unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    ref_data: usize,
) -> LRESULT {
    // SAFETY: `ref_data` holds the parent QuickBox HWND passed to `SetWindowSubclass`.
    unsafe {
        match msg {
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let parent = HWND(ref_data as *mut _);
                if vk == VK_ESCAPE.0 {
                    let _ = SendMessageW(parent, WM_APP_QUICK_ESC, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    let _ = SendMessageW(parent, WM_APP_QUICK_RETURN, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                if vk == VK_UP.0 || vk == VK_DOWN.0 {
                    let _ = SendMessageW(parent, WM_KEYDOWN, wparam, lparam);
                    return LRESULT(0);
                }
            }
            WM_CHAR => {
                if wparam.0 == 0x1B || wparam.0 == 0x0D {
                    return LRESULT(0);
                }
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(edit_subclass_proc), uid_subclass);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

fn open_selected_and_hide(state_rc: &Rc<RefCell<QuickBoxState>>) {
    let act = {
        let st = state_rc.borrow();
        st.filtered_items.get(st.selected_idx).map(|item| {
            (
                st.dispatcher.clone(),
                AppAction::OpenItem {
                    box_id: None,
                    path: item.path.clone(),
                    is_dir: item.is_dir,
                },
            )
        })
    };
    if let Some((disp, a)) = act {
        disp.dispatch(a);
        disp.dispatch(AppAction::HideQuickBox);
    }
}

fn move_selection(hwnd: HWND, state_rc: &Rc<RefCell<QuickBoxState>>, delta: isize) {
    let changed = {
        let mut st = state_rc.borrow_mut();
        if st.filtered_items.is_empty() {
            false
        } else {
            let len = st.filtered_items.len() as isize;
            let next = (st.selected_idx as isize + delta).clamp(0, len - 1) as usize;
            if next != st.selected_idx {
                st.selected_idx = next;
                true
            } else {
                false
            }
        }
    };
    if changed {
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

unsafe fn handle_quick_msg(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    state_rc: &Rc<RefCell<QuickBoxState>>,
) -> LRESULT {
    match msg {
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            unsafe {
                SetTextColor(hdc, COLORREF(0x00F0_F4F8));
                SetBkMode(hdc, TRANSPARENT);
            }
            let bg = state_rc.borrow().edit_bg;
            LRESULT(bg.0 as isize)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if !active {
                let (hide_on_loss, disp) = {
                    let st = state_rc.borrow();
                    (st.config.auto_hide_on_focus_loss, st.dispatcher.clone())
                };
                if hide_on_loss {
                    disp.dispatch(AppAction::HideQuickBox);
                }
            }
            LRESULT(0)
        }
        WM_SYSCOMMAND => {
            if (wparam.0 & 0xFFF0) == SC_KEYMENU as usize {
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_APP_QUICK_ESC => {
            let disp = state_rc.borrow().dispatcher.clone();
            disp.dispatch(AppAction::HideQuickBox);
            LRESULT(0)
        }
        WM_APP_QUICK_RETURN => {
            open_selected_and_hide(state_rc);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(AppAction::HideQuickBox);
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                open_selected_and_hide(state_rc);
                return LRESULT(0);
            }
            if vk == VK_UP.0 {
                move_selection(hwnd, state_rc, -1);
                return LRESULT(0);
            }
            if vk == VK_DOWN.0 {
                move_selection(hwnd, state_rc, 1);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = windows::Win32::Foundation::POINT { x: sx, y: sy };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            }
            let w = state_rc.borrow().config.width;
            if pt.y < HEADER_H && pt.x >= (w - 74) && pt.x < (w - 42) {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_EXITSIZEMOVE => {
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rc).is_ok() } {
                let mut st = state_rc.borrow_mut();
                st.config.x = rc.left;
                st.config.y = rc.top;
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == ID_SEARCH_EDIT && code == EN_CHANGE_NOTIFY {
                let edit = state_rc.borrow().edit_hwnd;
                let text = unsafe {
                    let len = GetWindowTextLengthW(edit) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let copied = GetWindowTextW(edit, &mut buf) as usize;
                    String::from_utf16_lossy(&buf[..copied])
                };
                {
                    let mut st = state_rc.borrow_mut();
                    st.query = text;
                    refilter(&mut st);
                }
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let content_bottom = (rc.bottom - 8).max(HEADER_H + 1);
            let close_hov = pt_in_rect(&close_button_rect(rc.right), x, y);
            let changed = {
                let mut st = state_rc.borrow_mut();
                let vy = y + st.scroll_y;
                let hov = if y >= HEADER_H && y < content_bottom {
                    st.item_rects
                        .iter()
                        .position(|r| x >= r.left && x < r.right && vy >= r.top && vy < r.bottom)
                } else {
                    None
                };
                let hov_changed = hov != st.hovered_idx || close_hov != st.close_hovered;
                if hov_changed {
                    st.hovered_idx = hov;
                    st.close_hovered = close_hov;
                }
                hov_changed
            };
            if changed {
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            if pt_in_rect(&close_button_rect(rc.right), x, y) {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(AppAction::HideQuickBox);
                return LRESULT(0);
            }
            let content_bottom = (rc.bottom - 8).max(HEADER_H + 1);
            let mut launch = None;
            {
                let mut st = state_rc.borrow_mut();
                let vy = y + st.scroll_y;
                if y >= HEADER_H && y < content_bottom {
                    if let Some(idx) = st
                        .item_rects
                        .iter()
                        .position(|r| x >= r.left && x < r.right && vy >= r.top && vy < r.bottom)
                    {
                        st.selected_idx = idx;
                        launch = Some(st.filtered_items[idx].clone());
                    }
                }
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            let _ = launch;
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let content_bottom = (rc.bottom - 8).max(HEADER_H + 1);
            let act = if y >= HEADER_H && y < content_bottom {
                let st = state_rc.borrow();
                let vy = y + st.scroll_y;
                st.item_rects
                    .iter()
                    .position(|r| x >= r.left && x < r.right && vy >= r.top && vy < r.bottom)
                    .map(|idx| {
                        let item = &st.filtered_items[idx];
                        (
                            st.dispatcher.clone(),
                            AppAction::OpenItem {
                                box_id: None,
                                path: item.path.clone(),
                                is_dir: item.is_dir,
                            },
                        )
                    })
            } else {
                None
            };
            if let Some((disp, a)) = act {
                disp.dispatch(a);
                disp.dispatch(AppAction::HideQuickBox);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            {
                let mut st = state_rc.borrow_mut();
                let mut rc = RECT::default();
                unsafe {
                    let _ = GetClientRect(hwnd, &mut rc);
                }
                let view_h = (rc.bottom - HEADER_H - 8).max(1);
                let max_scroll = (st.content_height - view_h).max(0);
                let step = -(delta / 120) * 48;
                st.scroll_y = (st.scroll_y + step).clamp(0, max_scroll);
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_quick_box(hwnd, state_rc);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn paint_quick_box(hwnd: HWND, state_rc: &Rc<RefCell<QuickBoxState>>) {
    let mut ps = PAINTSTRUCT::default();
    let mut rc = RECT::default();
    // SAFETY: Standard BeginPaint / offscreen double-buffer / BitBlt / EndPaint sequence.
    unsafe {
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }
        let _ = GetClientRect(hwnd, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);

        let mem_dc = CreateCompatibleDC(hdc);
        let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem_dc, mem_bmp);

        // Background
        let bg = CreateSolidBrush(COLORREF(0x0024_1D19));
        let full_rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        FillRect(mem_dc, &full_rc, bg);
        let _ = DeleteObject(bg);

        let mut g: *mut GpGraphics = std::ptr::null_mut();
        if GdipCreateFromHDC(mem_dc, &mut g) == Status(0) && !g.is_null() {
            let _ = GdipSetSmoothingMode(g, SmoothingModeHighQuality);
            // Search box background
            let search_w = (w - 92).max(160) as f32;
            let mut sb_brush: *mut GpSolidFill = std::ptr::null_mut();
            if GdipCreateSolidFill(0xFF1E_232B, &mut sb_brush) == Status(0) && !sb_brush.is_null() {
                let _ = GdipFillRectangle(g, sb_brush as *mut GpBrush, 12.0, 10.0, search_w, 34.0);
                let _ = GdipDeleteBrush(sb_brush as *mut GpBrush);
            }
            let mut border_pen: *mut GpPen = std::ptr::null_mut();
            if GdipCreatePen1(0x885A_7194, 1.0, UnitPixel, &mut border_pen) == Status(0)
                && !border_pen.is_null()
            {
                let _ = GdipDrawRectangle(g, border_pen, 12.0, 10.0, search_w, 34.0);
                let _ = GdipDeletePen(border_pen);
            }

            // Top-right close button (×)
            let close_rc = close_button_rect(w);
            let close_hov = state_rc.borrow().close_hovered;
            let close_bg = if close_hov {
                0xDC_D9_41_3B
            } else {
                0x38_64_74_8B
            };
            let mut close_brush: *mut GpSolidFill = std::ptr::null_mut();
            if GdipCreateSolidFill(close_bg, &mut close_brush) == Status(0)
                && !close_brush.is_null()
            {
                gdiplus_fill_round_rect_with_brush(
                    g,
                    6.0,
                    close_rc.left as f32,
                    close_rc.top as f32,
                    (close_rc.right - close_rc.left) as f32,
                    (close_rc.bottom - close_rc.top) as f32,
                    close_brush,
                );
                let _ = GdipDeleteBrush(close_brush as *mut GpBrush);
            }
            let mut x_pen: *mut GpPen = std::ptr::null_mut();
            let x_col = if close_hov {
                0xFF_FF_FF_FF
            } else {
                0xE0_E2_E8_F0
            };
            if GdipCreatePen1(x_col, 1.6, UnitPixel, &mut x_pen) == Status(0) && !x_pen.is_null() {
                let cx = (close_rc.left + close_rc.right) as f32 * 0.5;
                let cy = (close_rc.top + close_rc.bottom) as f32 * 0.5;
                let r = 4.8;
                let _ = GdipDrawLine(g, x_pen, cx - r, cy - r, cx + r, cy + r);
                let _ = GdipDrawLine(g, x_pen, cx + r, cy - r, cx - r, cy + r);
                let _ = GdipDeletePen(x_pen);
            }
            let _ = GdipDeleteGraphics(g);
        }

        // Recompute and draw items
        let mut st = state_rc.borrow_mut();
        st.item_rects.clear();
        let pad_x = 16;
        let cell_w = 96;
        let cell_h = 100;
        let cols = ((w - pad_x * 2) / cell_w).max(1);
        let mut cur_y = HEADER_H + 8;
        let mut col = 0;

        for _i in 0..st.filtered_items.len() {
            let ix = pad_x + col * cell_w;
            let iy = cur_y;
            st.item_rects.push(RECT {
                left: ix,
                top: iy,
                right: ix + cell_w - 4,
                bottom: iy + cell_h - 4,
            });
            col += 1;
            if col >= cols {
                col = 0;
                cur_y += cell_h + 6;
            }
        }
        if col != 0 {
            cur_y += cell_h + 6;
        }
        st.content_height = (cur_y - HEADER_H - 8).max(0);

        let view_h = (h - HEADER_H - 8).max(1);
        let max_scroll = (st.content_height - view_h).max(0);
        st.scroll_y = st.scroll_y.clamp(0, max_scroll);

        // Header drag hint
        SetBkMode(mem_dc, TRANSPARENT);
        let old_font = if !st.font.0.is_null() {
            SelectObject(mem_dc, st.font)
        } else {
            SelectObject(mem_dc, GetStockObject(DEFAULT_GUI_FONT))
        };
        SetTextColor(mem_dc, COLORREF(0x00AA_B4C4));
        let drag_rc = RECT {
            left: w - 74,
            top: 10,
            right: w - 44,
            bottom: 44,
        };
        let mut drag_txt: Vec<u16> = "⠿".encode_utf16().collect();
        let _ = windows::Win32::Graphics::Gdi::DrawTextW(
            mem_dc,
            &mut drag_txt,
            &mut { drag_rc },
            windows::Win32::Graphics::Gdi::DT_CENTER
                | windows::Win32::Graphics::Gdi::DT_VCENTER
                | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
        );

        let content_bottom = (h - 8).max(HEADER_H + 1);
        let clip_rgn = CreateRectRgn(0, HEADER_H, w, content_bottom);
        if !clip_rgn.0.is_null() {
            SelectClipRgn(mem_dc, clip_rgn);
        }

        let mut g2: *mut GpGraphics = std::ptr::null_mut();
        let g2_ok = GdipCreateFromHDC(mem_dc, &mut g2) == Status(0) && !g2.is_null();
        if g2_ok {
            let _ = GdipSetSmoothingMode(g2, SmoothingModeHighQuality);
            let _ = GdipSetTextRenderingHint(g2, TextRenderingHintAntiAlias);
            let _ = GdipSetClipRect(
                g2,
                0.0,
                HEADER_H as f32,
                w as f32,
                (content_bottom - HEADER_H) as f32,
                CombineModeReplace,
            );
        }

        if st.filtered_items.is_empty() {
            SetTextColor(mem_dc, COLORREF(0x0088_94A6));
            let empty_rc = RECT {
                left: 16,
                top: HEADER_H + 20,
                right: w - 16,
                bottom: h - 20,
            };
            let mut txt: Vec<u16> = "未找到匹配的桌面项目".encode_utf16().collect();
            let _ = windows::Win32::Graphics::Gdi::DrawTextW(
                mem_dc,
                &mut txt,
                &mut { empty_rc },
                windows::Win32::Graphics::Gdi::DT_CENTER
                    | windows::Win32::Graphics::Gdi::DT_VCENTER
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
            );
        } else {
            let mut deferred_expanded: Option<(usize, RECT)> = None;
            for (idx, item) in st.filtered_items.iter().enumerate() {
                let mut ir = st.item_rects[idx];
                ir.top -= st.scroll_y;
                ir.bottom -= st.scroll_y;
                if ir.bottom <= HEADER_H || ir.top >= content_bottom {
                    continue;
                }
                let is_sel = idx == st.selected_idx;
                let is_hov = st.hovered_idx == Some(idx);
                if is_sel && g2_ok {
                    let rw = (ir.right - ir.left - 4).max(12) as f32;
                    let label_top_off = 48;
                    let normal_label_h = ((ir.bottom - ir.top) - label_top_off - 4).max(14);
                    let full_h = st
                        .text_renderer
                        .as_ref()
                        .and_then(|dw| {
                            dw.measure(&item.display_name, "Microsoft YaHei UI", 14., Some(rw))
                                .ok()
                        })
                        .map(|m| m.height)
                        .unwrap_or_else(|| {
                            gdiplus_measure_text_height(
                                g2,
                                &item.display_name,
                                rw,
                                st.gp_font,
                                st.gp_fmt,
                            )
                        })
                        .ceil() as i32;
                    if full_h > normal_label_h {
                        let exp_rc = fit_expanded_item_rect(
                            ir,
                            label_top_off + full_h + 6,
                            HEADER_H,
                            content_bottom,
                        );
                        deferred_expanded = Some((idx, exp_rc));
                        continue;
                    }
                }
                draw_quick_item(mem_dc, g2, g2_ok, &st, item, ir, is_sel, is_hov, false);
            }
            if let Some((idx, exp_rc)) = deferred_expanded {
                let item = &st.filtered_items[idx];
                draw_quick_item(
                    mem_dc,
                    g2,
                    g2_ok,
                    &st,
                    item,
                    exp_rc,
                    true,
                    st.hovered_idx == Some(idx),
                    true,
                );
            }
        }

        if st.content_height > view_h {
            let ratio = (view_h as f32) / (st.content_height as f32);
            let thumb_h = ((view_h as f32) * ratio).round().max(24.0) as i32;
            let max_scroll_px = (st.content_height - view_h).max(1) as f32;
            let thumb_top = HEADER_H
                + (((st.scroll_y as f32) / max_scroll_px) * ((view_h - thumb_h) as f32)).round()
                    as i32;
            let sb_rc = RECT {
                left: w - 8,
                top: thumb_top,
                right: w - 4,
                bottom: thumb_top + thumb_h,
            };
            let sb_br = CreateSolidBrush(COLORREF(0x006A_7688));
            FillRect(mem_dc, &sb_rc, sb_br);
            let _ = DeleteObject(sb_br);
        }

        if g2_ok {
            let _ = GdipDeleteGraphics(g2);
        }
        if !clip_rgn.0.is_null() {
            SelectClipRgn(mem_dc, HRGN::default());
            let _ = DeleteObject(clip_rgn);
        }
        let _ = SelectObject(mem_dc, old_font);
        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(mem_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_quick_item(
    mem_dc: HDC,
    g2: *mut GpGraphics,
    g2_ok: bool,
    st: &QuickBoxState,
    item: &DesktopItem,
    ir: RECT,
    is_sel: bool,
    is_hov: bool,
    expanded_overlay: bool,
) {
    let rw = (ir.right - ir.left) as f32;
    let rh = (ir.bottom - ir.top) as f32;

    if g2_ok {
        unsafe {
            if is_sel {
                let brush = if expanded_overlay {
                    st.gp_sel_exp_brush
                } else {
                    st.gp_sel_brush
                };
                let stroke = if expanded_overlay {
                    0xFF60_A5FA
                } else {
                    0xAA60_A5FA
                };
                gdiplus_fill_round_rect_with_brush(
                    g2,
                    ir.left as f32,
                    ir.top as f32,
                    rw,
                    rh,
                    6.0,
                    brush,
                );
                gdiplus_stroke_round_rect(
                    g2,
                    ir.left as f32,
                    ir.top as f32,
                    rw,
                    rh,
                    6.0,
                    1.0,
                    stroke,
                );
            } else if is_hov {
                gdiplus_fill_round_rect_with_brush(
                    g2,
                    ir.left as f32,
                    ir.top as f32,
                    rw,
                    rh,
                    6.0,
                    st.gp_hov_brush,
                );
            }

            let paint = |bmp: &IconBitmap, ix, iy, width, height| {
                const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;
                let mut gbmp: *mut GpBitmap = std::ptr::null_mut();
                if GdipCreateBitmapFromScan0(
                    bmp.width as i32,
                    bmp.height as i32,
                    (bmp.width * 4) as i32,
                    PIXEL_FORMAT_32BPP_PARGB,
                    Some(bmp.bgra_premul.as_ptr()),
                    &mut gbmp,
                ) == Status(0)
                    && !gbmp.is_null()
                {
                    let status =
                        GdipDrawImageRectI(g2, gbmp as *mut GpImage, ix, iy, width, height);
                    let _ = GdipDisposeImage(gbmp as *mut GpImage);
                    return status == Status(0);
                }
                false
            };
            if let Some(bmp) = st.icons.get(&item.path) {
                paint(
                    bmp,
                    ir.left + ((ir.right - ir.left) - 36) / 2,
                    ir.top + 8,
                    36,
                    36,
                );
            }

            let label_top = (ir.top + 48) as f32;
            let label_h = (ir.bottom - (ir.top + 48) - 4).max(14) as f32;
            if let Some(bmp) = st.text_renderer.as_ref().and_then(|dw| {
                dw.render(
                    &item.display_name,
                    "Microsoft YaHei UI",
                    14.,
                    (rw - 4.).max(12.),
                    label_h,
                    0xfff4f7fa,
                    AlignH::Center,
                    AlignV::Near,
                    true,
                    false,
                )
            }) {
                if paint(
                    &bmp,
                    ir.left + 2,
                    label_top as i32,
                    bmp.width as i32,
                    bmp.height as i32,
                ) {
                    return;
                }
            }
            gdiplus_draw_text_with_brushes(
                g2,
                &item.display_name,
                RectF {
                    X: (ir.left + 2) as f32,
                    Y: label_top,
                    Width: (rw - 4.0).max(12.0),
                    Height: label_h,
                },
                st.gp_font,
                st.gp_fmt,
                st.gp_text_brush,
                if st.gp_shadow_brush.is_null() {
                    None
                } else {
                    Some(st.gp_shadow_brush)
                },
            );
        }
        return;
    }

    unsafe {
        if is_sel || is_hov {
            let col_val = if is_sel { 0x004B_3323 } else { 0x0038_2E27 };
            let hbr = CreateSolidBrush(COLORREF(col_val));
            FillRect(mem_dc, &ir, hbr);
            let _ = DeleteObject(hbr);
        }
        SetTextColor(mem_dc, COLORREF(0x00F4_F7FA));
        let mut trc = RECT {
            left: ir.left + 4,
            top: ir.top + 48,
            right: ir.right - 4,
            bottom: ir.bottom - 2,
        };
        let mut wname: Vec<u16> = item.display_name.encode_utf16().collect();
        let _ = windows::Win32::Graphics::Gdi::DrawTextW(
            mem_dc,
            &mut wname,
            &mut trc,
            windows::Win32::Graphics::Gdi::DT_CENTER
                | windows::Win32::Graphics::Gdi::DT_WORDBREAK
                | windows::Win32::Graphics::Gdi::DT_END_ELLIPSIS,
        );
    }
}
