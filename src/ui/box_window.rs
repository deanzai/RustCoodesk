use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::desktop::logical::{is_loose_layer, DesktopViewSpec};
use chrono::Local;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, GetCursorPos, GetWindowLongPtrW, GetWindowRect, InsertMenuW, IsWindow,
    IsWindowVisible, LoadCursorW, RegisterClassExW, SetCursor, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HTCLIENT, HWND_BOTTOM, IDC_ARROW, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, MA_ACTIVATE, MF_BYPOSITION, MF_CHECKED, MF_GRAYED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WINDOWPOS,
    WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY, WM_DROPFILES, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_RBUTTONUP, WM_SETCURSOR, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_ACCEPTFILES,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::config::{
    AppConfig, BoxSource, BoxTheme, DeskBox, IconSize, SortKind, TextRepeat, ViewMode,
};
use crate::desktop::host::{
    apply_desktop_z_order, desktop_insert_after_hwnd, is_in_host_zorder_sync,
    show_desktop_box_no_activate,
};
use crate::desktop::shell::IconBitmap;
use crate::rules::{DesktopItem, TimeGroup};
use crate::ui::actions::{ActionDispatcher, AppAction, ItemMenuCmd};
use crate::ui::gdi::{
    apply_window_blur, fit_expanded_item_rect, make_argb, AlignH, AlignV, LayeredCanvas,
};

const TITLE_HEIGHT: i32 = 34;
const TAB_BAR_HEIGHT: i32 = 28;
const RESIZE_BORDER: i32 = 6;
const BTN_SIZE: i32 = 22;

#[derive(Debug, Clone)]
pub struct DisplayRowItem {
    pub item: DesktopItem,
    pub icon: Option<Arc<IconBitmap>>,
    pub rect: RECT,
}

#[derive(Debug, Clone)]
pub struct GroupBanner {
    pub label: String,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderBtn {
    Lock,
    Collapse,
    ViewMode,
    Menu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MapNavBtn {
    Back,
    Forward,
    Reload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone)]
enum DragOp {
    Move {
        start_cursor: POINT,
        orig_x: i32,
        orig_y: i32,
        moved: bool,
    },
    Resize {
        edge: ResizeEdge,
        start_cursor: POINT,
        orig_rect: RECT,
    },
    SelectBox {
        start_client: POINT,
        cur_client: POINT,
        ctrl: bool,
        shift: bool,
        base_selected: HashSet<PathBuf>,
        moved: bool,
    },
    DragItems {
        start_cursor: POINT,
        item_names: Vec<String>,
        clicked_path: PathBuf,
        is_organizer: bool,
        moved: bool,
    },
}

pub type BoxViewPayload = (
    Vec<DesktopItem>,
    HashMap<PathBuf, [i32; 2]>,
    DesktopViewSpec,
    HashMap<String, [i32; 2]>,
);

pub struct BoxWindow {
    hwnd: HWND,
    state: Rc<RefCell<BoxViewState>>,
}

struct BoxViewState {
    box_id: String,
    data: DeskBox,
    theme: BoxTheme,
    auto_expand_on_hover: bool,
    auto_switch_tab_on_hover: bool,
    show_text_box_entry: bool,
    peek_topmost: bool,
    other_boxes: Vec<(String, String, RECT)>, // (id, title, rect) for merge menu / drag-merge
    items: Vec<DesktopItem>,
    desktop_positions: HashMap<PathBuf, [i32; 2]>,
    desktop_spec: DesktopViewSpec,
    all_desktop_positions: HashMap<String, [i32; 2]>,
    icons: HashMap<PathBuf, Arc<IconBitmap>>,
    layout_items: Vec<DisplayRowItem>,
    note_rects: Vec<(String, RECT, RECT)>, // (note_id, row_rect, check_rect)
    group_banners: Vec<GroupBanner>,
    tab_rects: Vec<RECT>,
    btn_rects: [(HeaderBtn, RECT); 4],
    map_nav_rects: Vec<(MapNavBtn, RECT)>,
    scroll_y: i32,
    content_height: i32,
    selected_paths: HashSet<PathBuf>,
    selection_anchor: Option<usize>,
    hovered_idx: Option<usize>,
    hovered_note: Option<String>,
    hovered_btn: Option<HeaderBtn>,
    hovered_nav_btn: Option<MapNavBtn>,
    hovered_tab: Option<usize>,
    mouse_inside: bool,
    hover_expanded_temp: bool,
    tracking_leave: bool,
    canvas: Option<LayeredCanvas>,
    hardware_acceleration: bool,
    presented: bool,
    drag_op: Option<DragOp>,
    preview: Option<DragPreview>,
    last_drag_render_ms: u64,
    dispatcher: ActionDispatcher,
}

impl BoxWindow {
    pub fn register_class() {
        // SAFETY: Registers a single window class for all box windows.
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(box_wndproc),
                hInstance: hinst.into(),
                lpszClassName: w!("RustCoodeskBoxWnd"),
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

    pub fn create(
        data: DeskBox,
        cfg: &AppConfig,
        peek_topmost: bool,
        dispatcher: ActionDispatcher,
    ) -> Option<Self> {
        let theme = data
            .theme_override
            .clone()
            .unwrap_or_else(|| cfg.theme.clone());
        let state = Rc::new(RefCell::new(BoxViewState {
            box_id: data.id.clone(),
            data: data.clone(),
            theme,
            auto_expand_on_hover: cfg.general.auto_expand_on_hover,
            auto_switch_tab_on_hover: cfg.general.auto_switch_tab_on_hover,
            show_text_box_entry: cfg.advanced.show_text_box_entry,
            peek_topmost,
            other_boxes: Vec::new(),
            items: Vec::new(),
            desktop_positions: HashMap::new(),
            desktop_spec: DesktopViewSpec::default(),
            all_desktop_positions: HashMap::new(),
            icons: HashMap::new(),
            layout_items: Vec::new(),
            note_rects: Vec::new(),
            group_banners: Vec::new(),
            tab_rects: Vec::new(),
            btn_rects: [
                (HeaderBtn::Lock, RECT::default()),
                (HeaderBtn::Collapse, RECT::default()),
                (HeaderBtn::ViewMode, RECT::default()),
                (HeaderBtn::Menu, RECT::default()),
            ],
            map_nav_rects: Vec::new(),
            scroll_y: 0,
            content_height: 0,
            selected_paths: HashSet::new(),
            selection_anchor: None,
            hovered_idx: None,
            hovered_note: None,
            hovered_btn: None,
            hovered_nav_btn: None,
            hovered_tab: None,
            mouse_inside: false,
            hover_expanded_temp: false,
            tracking_leave: false,
            canvas: None,
            hardware_acceleration: cfg.advanced.hardware_acceleration,
            presented: false,
            drag_op: None,
            preview: None,
            last_drag_render_ms: 0,
            dispatcher,
        }));

        let raw_ptr = Rc::into_raw(Rc::clone(&state));
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wtitle = HSTRING::from(data.title());
        let h = effective_height(&data, false);
        // SAFETY: `raw_ptr` is stored in GWLP_USERDATA during WM_CREATE and reclaimed in WM_DESTROY.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_ACCEPTFILES,
                w!("RustCoodeskBoxWnd"),
                PCWSTR(wtitle.as_ptr()),
                WS_POPUP,
                data.x,
                data.y,
                data.width,
                h,
                None,
                None,
                hinst,
                Some(raw_ptr.cast()),
            )
            .unwrap_or_default()
        };

        if hwnd.0.is_null() {
            // Reclaim leaked Rc on failure
            unsafe {
                let _ = Rc::from_raw(raw_ptr);
            }
            return None;
        }

        unsafe {
            DragAcceptFiles(hwnd, true);
        }
        let win = Self { hwnd, state };
        apply_window_blur(
            hwnd,
            !is_loose_layer(&data.id) && cfg.advanced.box_blur,
            cfg.advanced.blur_degree,
        );
        win.render();
        win.set_visible(cfg.general.show_boxes);
        apply_desktop_z_order(hwnd, peek_topmost);
        Some(win)
    }

    pub fn presented(&self) -> bool {
        self.state.borrow().presented && unsafe { IsWindow(self.hwnd).as_bool() }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Returns `true` if `screen_pt` hits an interactive region of this window
    /// (for loose desktop layers, only hits inside an icon cell, never transparent gaps).
    pub fn hit_test_screen_point(&self, screen_pt: POINT) -> bool {
        unsafe {
            if !IsWindow(self.hwnd).as_bool() || !IsWindowVisible(self.hwnd).as_bool() {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(self.hwnd, &mut rc).is_err()
                || !pt_in_rect(&rc, screen_pt.x, screen_pt.y)
            {
                return false;
            }
        }
        let st = self.state.borrow();
        if !is_loose_layer(&st.box_id) {
            return true;
        }
        let mut pt = screen_pt;
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        st.layout_items
            .iter()
            .any(|row| pt_in_rect(&row.rect, pt.x, pt.y))
    }

    pub fn update_data(
        &self,
        data: DeskBox,
        cfg: &AppConfig,
        peek_topmost: bool,
        other_boxes: Vec<(String, String, RECT)>,
        (items, desktop_positions, desktop_spec, all_desktop_positions): BoxViewPayload,
        icons: HashMap<PathBuf, Arc<IconBitmap>>,
    ) {
        {
            let mut st = self.state.borrow_mut();
            if st.drag_op.is_none() {
                st.data = data.clone();
            }
            st.theme = data
                .theme_override
                .clone()
                .unwrap_or_else(|| cfg.theme.clone());
            st.auto_expand_on_hover = cfg.general.auto_expand_on_hover;
            st.hardware_acceleration = cfg.advanced.hardware_acceleration;
            st.auto_switch_tab_on_hover = cfg.general.auto_switch_tab_on_hover;
            st.show_text_box_entry = cfg.advanced.show_text_box_entry;
            st.peek_topmost = peek_topmost;
            st.other_boxes = other_boxes;
            st.items = items;
            st.desktop_positions = desktop_positions;
            st.desktop_spec = desktop_spec;
            st.all_desktop_positions = all_desktop_positions;
            st.icons = icons;
            let valid: HashSet<PathBuf> = st.items.iter().map(|it| it.path.clone()).collect();
            st.selected_paths.retain(|p| valid.contains(p));
            if st.selection_anchor.is_some_and(|i| i >= st.items.len()) {
                st.selection_anchor = None;
            }
        }
        if unsafe { IsWindow(self.hwnd).as_bool() } {
            apply_window_blur(
                self.hwnd,
                !is_loose_layer(&data.id) && cfg.advanced.box_blur,
                cfg.advanced.blur_degree,
            );
            self.render();
            self.set_visible(cfg.general.show_boxes);
            apply_desktop_z_order(self.hwnd, peek_topmost);
        }
    }

    pub fn set_visible(&self, visible: bool) {
        if unsafe { !IsWindow(self.hwnd).as_bool() } {
            return;
        }
        if visible {
            let peek = self.state.borrow().peek_topmost;
            show_desktop_box_no_activate(self.hwnd, peek);
        } else {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn set_peek_topmost(&self, peek: bool) {
        self.state.borrow_mut().peek_topmost = peek;
        apply_desktop_z_order(self.hwnd, peek);
    }

    pub fn render(&self) {
        render_state(self.hwnd, &self.state);
    }

    pub fn clear_selection(&self) {
        let changed = {
            let mut st = self.state.borrow_mut();
            let had = !st.selected_paths.is_empty();
            st.selected_paths.clear();
            st.selection_anchor = None;
            had
        };
        if changed {
            render_state(self.hwnd, &self.state);
        }
    }

    pub fn selected_paths_snapshot(&self) -> HashSet<PathBuf> {
        self.state.borrow().selected_paths.clone()
    }

    pub fn apply_screen_marquee(
        &self,
        screen_rect: RECT,
        ctrl: bool,
        shift: bool,
        base: &HashSet<PathBuf>,
    ) -> usize {
        let (changed, count) = {
            let mut st = self.state.borrow_mut();
            let sel_l = screen_rect.left - st.data.x;
            let sel_r = screen_rect.right - st.data.x;
            let sel_t = screen_rect.top - st.data.y + st.scroll_y;
            let sel_b = screen_rect.bottom - st.data.y + st.scroll_y;
            let mut next = if ctrl || shift {
                base.clone()
            } else {
                HashSet::new()
            };
            let mut anchor = None;
            for (idx, row) in st.layout_items.iter().enumerate() {
                if row.item.name == ".." {
                    continue;
                }
                let rc = &row.rect;
                if rc.left < sel_r && rc.right > sel_l && rc.top < sel_b && rc.bottom > sel_t {
                    if anchor.is_none() {
                        anchor = Some(idx);
                    }
                    if ctrl && base.contains(&row.item.path) {
                        next.remove(&row.item.path);
                    } else {
                        next.insert(row.item.path.clone());
                    }
                }
            }
            let changed = next != st.selected_paths;
            let count = next.len();
            if changed {
                st.selected_paths = next;
                if anchor.is_some() {
                    st.selection_anchor = anchor;
                } else if count == 0 {
                    st.selection_anchor = None;
                }
            }
            (changed, count)
        };
        if changed {
            render_state(self.hwnd, &self.state);
        }
        count
    }

    pub fn focus_for_keyboard(&self) {
        if unsafe { IsWindow(self.hwnd).as_bool() } {
            unsafe {
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(self.hwnd);
            }
        }
    }
}

/// Lightweight transparent overlay window for desktop-wide marquee selection.
pub struct MarqueeOverlayWindow {
    hwnd: HWND,
    last_rect: Option<RECT>,
    shown: bool,
}

impl MarqueeOverlayWindow {
    pub fn new() -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = w!("RustCoodeskMarqueeWnd");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(drag_window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                instance,
                None,
            )
            .ok()?;
            Some(Self {
                hwnd,
                last_rect: None,
                shown: false,
            })
        }
    }

    pub fn update_rect(&mut self, rc: RECT) {
        let w = (rc.right - rc.left).max(2);
        let h = (rc.bottom - rc.top).max(2);
        let norm = RECT {
            left: rc.left,
            top: rc.top,
            right: rc.left + w,
            bottom: rc.top + h,
        };
        if self.last_rect == Some(norm) {
            return;
        }
        self.last_rect = Some(norm);
        if let Some(mut canvas) = LayeredCanvas::new(w, h) {
            canvas.fill_rect(0.0, 0.0, w as f32, h as f32, 0x3800_78D7);
            canvas.stroke_round_rect(
                0.5,
                0.5,
                (w - 1).max(1) as f32,
                (h - 1).max(1) as f32,
                0.0,
                1.0,
                0xE600_78D7,
            );
            canvas.commit_to_window(self.hwnd, norm.left, norm.top, 255);
            if !self.shown {
                self.shown = true;
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        HWND::default(),
                        norm.left,
                        norm.top,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                    );
                }
            }
        }
    }
}

impl Drop for MarqueeOverlayWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() && unsafe { IsWindow(self.hwnd).as_bool() } {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

impl Drop for BoxWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() && unsafe { IsWindow(self.hwnd).as_bool() } {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

pub(crate) fn effective_height(data: &DeskBox, hover_expanded_temp: bool) -> i32 {
    if data.collapsed && !data.pinned_expanded && !hover_expanded_temp {
        TITLE_HEIGHT
    } else {
        data.height.max(TITLE_HEIGHT + 40)
    }
}

fn render_state(hwnd: HWND, state_rc: &Rc<RefCell<BoxViewState>>) {
    if unsafe { !IsWindow(hwnd).as_bool() } {
        return;
    }

    let (x, y, w, h, collapsed) = {
        let mut st = state_rc.borrow_mut();
        recompute_layout(&mut st);
        let h = effective_height(&st.data, st.hover_expanded_temp);
        let collapsed = st.data.collapsed && !st.data.pinned_expanded && !st.hover_expanded_temp;
        let need_new = st
            .canvas
            .as_ref()
            .map(|c| c.width != w_or_min(st.data.width) || c.height != h)
            .unwrap_or(true);
        if need_new {
            st.canvas = LayeredCanvas::new(w_or_min(st.data.width), h);
        }
        (st.data.x, st.data.y, w_or_min(st.data.width), h, collapsed)
    };

    let mut st = state_rc.borrow_mut();
    st.presented = false;
    let Some(mut canvas) = st.canvas.take() else {
        return;
    };
    canvas.begin_frame(st.hardware_acceleration);
    paint_content(&st,&mut canvas,w,h,collapsed);
    if !canvas.finish_frame() {
        paint_content(&st,&mut canvas,w,h,collapsed);
    }
    st.presented = canvas.commit_to_window(hwnd, x, y, 255);
    st.canvas = Some(canvas);
}

fn paint_content(st:&BoxViewState, canvas:&mut LayeredCanvas, w:i32,h:i32,collapsed:bool) {
    {
        let theme = &st.theme;
        let radius = if theme.round_corner {
            theme.corner_radius.clamp(0, 28) as f32
        } else {
            0.0
        };

        let body_alpha = if st.mouse_inside && theme.hover_full_visible {
            96
        } else {
            theme.box_alpha
        };
        let title_alpha = if st.mouse_inside && theme.hover_full_visible {
            98
        } else {
            (theme.box_alpha.saturating_add(16)).min(theme.title_alpha.max(theme.box_alpha))
        };

        // Partitioned non-overlapping fill: eliminates dark overlap bands under title/tab bars.
        if is_loose_layer(&st.box_id) {
            // Transparent gaps pass through to Explorer.
        } else if collapsed {
            canvas.fill_round_rect(
                0.0,
                0.0,
                w as f32,
                h as f32,
                radius,
                make_argb(title_alpha, darken_rgb(theme.box_color, 18)),
            );
        } else {
            canvas.set_clip_rect(0.0, 0.0, w as f32, TITLE_HEIGHT as f32);
            canvas.fill_round_rect(
                0.0,
                0.0,
                w as f32,
                h as f32,
                radius,
                make_argb(title_alpha, darken_rgb(theme.box_color, 18)),
            );
            canvas.set_clip_rect(
                0.0,
                TITLE_HEIGHT as f32,
                w as f32,
                (h - TITLE_HEIGHT).max(1) as f32,
            );
            canvas.fill_round_rect(
                0.0,
                0.0,
                w as f32,
                h as f32,
                radius,
                make_argb(body_alpha, theme.box_color),
            );
            canvas.reset_clip();
            canvas.fill_rect(
                1.0,
                (TITLE_HEIGHT - 1) as f32,
                (w - 2) as f32,
                1.0,
                0x1EFF_FFFF,
            );
        }

        if !theme.bk_image.is_empty() && !collapsed {
            canvas.draw_background_image(
                std::path::Path::new(&theme.bk_image),
                2,
                TITLE_HEIGHT,
                (w - 4).max(1),
                (h - TITLE_HEIGHT - 2).max(1),
                200,
            );
            canvas.fill_rect(
                2.0,
                TITLE_HEIGHT as f32,
                (w - 4) as f32,
                (h - TITLE_HEIGHT - 2) as f32,
                0x3800_0000,
            );
        }

        if theme.show_caption {
            let nav_extra = if st.map_nav_rects.is_empty() { 0 } else { 72 };
            let title_x = 12.0;
            let title_w = (w - 116 - nav_extra).max(40) as f32;
            let tag_prefix = match st.data.active_tab_ref().map(|t| &t.source) {
                Some(BoxSource::MapFolder { .. }) if theme.show_folder_icon => "📁 ",
                Some(BoxSource::Recent) => "🕒 ",
                Some(BoxSource::TextBox { .. }) => "📝 ",
                _ => "",
            };
            let caption_title = if theme.title_aligned_with_label || st.data.tabs.len() <= 1 {
                st.data.title()
            } else {
                st.data
                    .tabs
                    .first()
                    .map(|t| t.title.as_str())
                    .unwrap_or("新盒子")
            };
            let title_text = format!("{tag_prefix}{caption_title}");
            canvas.draw_text(
                &title_text,
                title_x,
                0.0,
                title_w,
                TITLE_HEIGHT as f32,
                &theme.title_font_name,
                theme.title_font_size as f32,
                make_argb(100, theme.title_font_color),
                AlignH::Near,
                AlignV::Center,
                theme.title_font_shadow,
                true,
            );
        }

        // MapFolder navigation buttons (Back / Forward / Reload)
        for (nav_btn, rc) in &st.map_nav_rects {
            let is_hov = st.hovered_nav_btn == Some(*nav_btn);
            if is_hov {
                canvas.fill_round_rect(
                    rc.left as f32,
                    rc.top as f32,
                    (rc.right - rc.left) as f32,
                    (rc.bottom - rc.top) as f32,
                    4.0,
                    0x44FF_FFFF,
                );
            }
            let glyph = match nav_btn {
                MapNavBtn::Back => "←",
                MapNavBtn::Forward => "→",
                MapNavBtn::Reload => "↻",
            };
            canvas.draw_text(
                glyph,
                rc.left as f32,
                rc.top as f32,
                (rc.right - rc.left) as f32,
                (rc.bottom - rc.top) as f32,
                "Segoe UI Symbol",
                12.0,
                0xEEFF_FFFF,
                AlignH::Center,
                AlignV::Center,
                false,
                true,
            );
        }

        let is_text_box = matches!(
            st.data.active_tab_ref().map(|t| &t.source),
            Some(BoxSource::TextBox { .. })
        );

        // Header buttons
        for (btn, rc) in &st.btn_rects {
            if is_loose_layer(&st.box_id) {
                break;
            }
            let is_hov = st.hovered_btn == Some(*btn);
            if is_hov {
                canvas.fill_round_rect(
                    rc.left as f32,
                    rc.top as f32,
                    (rc.right - rc.left) as f32,
                    (rc.bottom - rc.top) as f32,
                    4.0,
                    0x44FF_FFFF,
                );
            }
            let glyph = match btn {
                HeaderBtn::Lock => {
                    if st.data.locked {
                        "🔒"
                    } else {
                        "🔓"
                    }
                }
                HeaderBtn::Collapse => {
                    if collapsed {
                        "▼"
                    } else {
                        "▲"
                    }
                }
                HeaderBtn::ViewMode => {
                    if is_text_box {
                        "＋"
                    } else {
                        match st.data.view_mode {
                            ViewMode::Icon => "☰",
                            ViewMode::List => "⊞",
                        }
                    }
                }
                HeaderBtn::Menu => "⋯",
            };
            let fg = if *btn == HeaderBtn::Lock && st.data.locked {
                0xFFFF_D166
            } else {
                0xEEFF_FFFF
            };
            canvas.draw_text(
                glyph,
                rc.left as f32,
                rc.top as f32,
                (rc.right - rc.left) as f32,
                (rc.bottom - rc.top) as f32,
                "Segoe UI Symbol",
                12.0,
                fg,
                AlignH::Center,
                AlignV::Center,
                false,
                true,
            );
        }

        if !collapsed {
            // Multi-tab bar (clean separator only, no dark overlay band)
            if st.data.tabs.len() > 1 {
                canvas.fill_rect(
                    8.0,
                    (TITLE_HEIGHT + TAB_BAR_HEIGHT - 1) as f32,
                    (w - 16).max(4) as f32,
                    1.0,
                    0x18FF_FFFF,
                );
                for (ti, tab) in st.data.tabs.iter().enumerate() {
                    if let Some(rc) = st.tab_rects.get(ti) {
                        let active = ti == st.data.active_tab;
                        let hov = st.hovered_tab == Some(ti);
                        if active {
                            canvas.fill_round_rect(
                                rc.left as f32,
                                (rc.top + 2) as f32,
                                (rc.right - rc.left) as f32,
                                (rc.bottom - rc.top - 4) as f32,
                                5.0,
                                0x55FF_FFFF,
                            );
                        } else if hov {
                            canvas.fill_round_rect(
                                rc.left as f32,
                                (rc.top + 2) as f32,
                                (rc.right - rc.left) as f32,
                                (rc.bottom - rc.top - 4) as f32,
                                5.0,
                                0x28FF_FFFF,
                            );
                        }
                        canvas.draw_text(
                            &tab.title,
                            rc.left as f32 + 4.0,
                            rc.top as f32,
                            (rc.right - rc.left - 8).max(10) as f32,
                            (rc.bottom - rc.top) as f32,
                            &theme.tab_font_name,
                            theme.tab_font_size as f32,
                            make_argb(100, theme.tab_font_color),
                            AlignH::Center,
                            AlignV::Center,
                            theme.tab_font_shadow,
                            true,
                        );
                    }
                }
            }

            let content_top = box_content_top(&st.data);
            let content_bottom = if is_loose_layer(&st.box_id) {h} else {h - 4};
            canvas.set_clip_rect(
                0.0,
                content_top as f32,
                w as f32,
                (content_bottom - content_top).max(1) as f32,
            );

            if let Some(BoxSource::TextBox { items: notes }) =
                st.data.active_tab_ref().map(|t| &t.source)
            {
                if notes.is_empty() {
                    canvas.draw_text(
                        "点击右上角 + 或右键新建待办 / 文本笔记~",
                        16.0,
                        content_top as f32,
                        (w - 32).max(20) as f32,
                        (content_bottom - content_top).max(20) as f32,
                        &theme.icon_font_name,
                        12.5,
                        0xB8DC_E4F0,
                        AlignH::Center,
                        AlignV::Center,
                        true,
                        false,
                    );
                } else {
                    for (idx, note) in notes.iter().enumerate() {
                        let Some((_, row_rc, chk_rc)) = st.note_rects.get(idx) else {
                            continue;
                        };
                        let mut rc = *row_rc;
                        let mut crc = *chk_rc;
                        rc.top -= st.scroll_y;
                        rc.bottom -= st.scroll_y;
                        crc.top -= st.scroll_y;
                        crc.bottom -= st.scroll_y;
                        if rc.bottom <= content_top || rc.top >= content_bottom {
                            continue;
                        }
                        let is_hov = st.hovered_note.as_deref() == Some(note.id.as_str());
                        let row_bg = if is_hov { 0x38FF_FFFF } else { 0x16FF_FFFF };
                        canvas.fill_round_rect(
                            rc.left as f32,
                            rc.top as f32,
                            (rc.right - rc.left) as f32,
                            (rc.bottom - rc.top) as f32,
                            6.0,
                            row_bg,
                        );
                        // Checkbox
                        let chk_fill = if note.strikethrough {
                            0xCC3B_82F6
                        } else {
                            0x22FF_FFFF
                        };
                        canvas.fill_round_rect(
                            crc.left as f32,
                            crc.top as f32,
                            (crc.right - crc.left) as f32,
                            (crc.bottom - crc.top) as f32,
                            4.0,
                            chk_fill,
                        );
                        canvas.stroke_round_rect(
                            crc.left as f32,
                            crc.top as f32,
                            (crc.right - crc.left) as f32,
                            (crc.bottom - crc.top) as f32,
                            4.0,
                            1.0,
                            0xAAFF_FFFF,
                        );
                        if note.strikethrough {
                            canvas.draw_text(
                                "✓",
                                crc.left as f32,
                                crc.top as f32 - 1.0,
                                (crc.right - crc.left) as f32,
                                (crc.bottom - crc.top) as f32,
                                "Segoe UI Symbol",
                                11.0,
                                0xFFFF_FFFF,
                                AlignH::Center,
                                AlignV::Center,
                                false,
                                true,
                            );
                        }
                        let remind_badge = note.remind_at.as_deref().map(|t| {
                            let short_t = if t.len() > 11 { &t[5..] } else { t };
                            if note.repeat == TextRepeat::Once {
                                format!("⏰ {short_t}")
                            } else {
                                format!("⏰ {short_t} · {}", note.repeat.label())
                            }
                        });
                        let badge_w = if remind_badge.is_some() { 116 } else { 0 };
                        let text_x = (crc.right + 8) as f32;
                        let text_w = (rc.right - crc.right - 14 - badge_w).max(30) as f32;
                        let text_color = if note.strikethrough {
                            0x99B8_C2D0
                        } else {
                            make_argb(100, theme.icon_font_color)
                        };
                        canvas.draw_text(
                            &note.text,
                            text_x,
                            rc.top as f32,
                            text_w,
                            (rc.bottom - rc.top) as f32,
                            &theme.icon_font_name,
                            theme.icon_font_size.max(12) as f32,
                            text_color,
                            AlignH::Near,
                            AlignV::Center,
                            theme.icon_font_shadow && !note.strikethrough,
                            true,
                        );
                        if note.strikethrough {
                            let mid_y = (rc.top + rc.bottom) as f32 * 0.5;
                            let approx_w = ((note.text.chars().count() as f32)
                                * (theme.icon_font_size as f32 * 0.85))
                                .min(text_w);
                            canvas.draw_line(
                                text_x,
                                mid_y,
                                text_x + approx_w.max(18.0),
                                mid_y,
                                1.2,
                                0xCCB8_C2D0,
                            );
                        }
                        if let Some(badge) = remind_badge {
                            let bx = (rc.right - badge_w - 4) as f32;
                            canvas.fill_round_rect(
                                bx,
                                (rc.top + 5) as f32,
                                badge_w as f32,
                                (rc.bottom - rc.top - 10).max(16) as f32,
                                4.0,
                                0x443B_82F6,
                            );
                            canvas.draw_text(
                                &badge,
                                bx + 3.0,
                                rc.top as f32,
                                (badge_w - 6) as f32,
                                (rc.bottom - rc.top) as f32,
                                &theme.icon_font_name,
                                10.5,
                                0xFFEE_F4FF,
                                AlignH::Center,
                                AlignV::Center,
                                false,
                                true,
                            );
                        }
                    }
                }
            } else if st.layout_items.is_empty() {
                canvas.draw_text(
                    "拖拽文件到盒子中分类整理桌面吧~",
                    16.0,
                    content_top as f32,
                    (w - 32).max(20) as f32,
                    (content_bottom - content_top).max(20) as f32,
                    &theme.icon_font_name,
                    12.5,
                    0xB8DC_E4F0,
                    AlignH::Center,
                    AlignV::Center,
                    true,
                    false,
                );
            } else {
                // Draw group headers
                for banner in &st.group_banners {
                    let by = banner.y - st.scroll_y;
                    if by + 22 < content_top || by > content_bottom {
                        continue;
                    }
                    canvas.draw_text(
                        &banner.label,
                        12.0,
                        by as f32,
                        (w - 24).max(20) as f32,
                        20.0,
                        &theme.icon_font_name,
                        12.0,
                        0xCC93_C5FD,
                        AlignH::Near,
                        AlignV::Center,
                        true,
                        true,
                    );
                    canvas.fill_rect(
                        12.0,
                        (by + 20) as f32,
                        (w - 28).max(10) as f32,
                        1.0,
                        0x33FF_FFFF,
                    );
                }

                // Draw items (defer single-selected item whose full name expands beyond normal cell)
                let icon_px = if is_loose_layer(&st.box_id) {
                    st.desktop_spec.icon_px
                } else {
                    match st.data.view_mode {
                        ViewMode::Icon => grid_icon_px(&st.data),
                        ViewMode::List => 22,
                    }
                };
                let dragging_items = matches!(
                    st.drag_op,
                    Some(DragOp::DragItems { moved: true, .. })
                );
                let single_selected = st.selected_paths.len() == 1 && !dragging_items;
                let mut deferred_expanded: Option<(usize, RECT)> = None;

                for (idx, row) in st.layout_items.iter().enumerate() {
                    let mut rc = row.rect;
                    rc.top -= st.scroll_y;
                    rc.bottom -= st.scroll_y;
                    if rc.bottom <= content_top || rc.top >= content_bottom {
                        continue;
                    }
                    let is_sel = st.selected_paths.contains(&row.item.path);
                    let is_hov = st.hovered_idx == Some(idx);
                    let draw_sel = is_sel && !dragging_items;
                    let draw_hov = is_hov && !dragging_items;

                    if single_selected
                        && is_sel
                        && !theme.only_icon
                        && st.data.view_mode == ViewMode::Icon
                        && row.item.name != ".."
                    {
                        let rw = (rc.right - rc.left) as f32;
                        let label_top_off = 6 + icon_px + 3;
                        let normal_label_h = ((rc.bottom - rc.top) - label_top_off - 2).max(14);
                        let full_h = canvas
                            .measure_text_height(
                                &row.item.display_name,
                                (rw - 4.0).max(12.0),
                                &theme.icon_font_name,
                                theme.icon_font_size as f32,
                            )
                            .ceil() as i32;
                        if full_h > normal_label_h {
                            let needed_total_h = label_top_off + full_h + 6;
                            let exp_rc = fit_expanded_item_rect(
                                rc,
                                needed_total_h,
                                content_top,
                                content_bottom,
                            );
                            deferred_expanded = Some((idx, exp_rc));
                            continue;
                        }
                    }

                    if is_loose_layer(&st.box_id) {
                        canvas.fill_rect(
                            rc.left as f32,
                            rc.top as f32,
                            (rc.right - rc.left) as f32,
                            (rc.bottom - rc.top) as f32,
                            0x01000000,
                        );
                    }
                    draw_box_row_item(
                        canvas,
                        row,
                        rc,
                        icon_px,
                        st.data.view_mode,
                        theme,
                        draw_sel,
                        draw_hov,
                        false,
                    );
                }

                if let Some((idx, exp_rc)) = deferred_expanded {
                    let row = &st.layout_items[idx];
                    draw_box_row_item(
                        canvas,
                        row,
                        exp_rc,
                        icon_px,
                        st.data.view_mode,
                        theme,
                        true,
                        st.hovered_idx == Some(idx),
                        true,
                    );
                }


                // Marquee selection overlay
                if let Some(DragOp::SelectBox {
                    start_client,
                    cur_client,
                    moved: true,
                    ..
                }) = &st.drag_op
                {
                    let rx = start_client.x.min(cur_client.x) as f32;
                    let ry = start_client.y.min(cur_client.y) as f32;
                    let r_w = (start_client.x - cur_client.x).abs().max(1) as f32;
                    let r_h = (start_client.y - cur_client.y).abs().max(1) as f32;
                    let (fill_c, stroke_c) = if theme.selection_light_theme {
                        (0x44FF_FFFF, 0xCCEE_F4FF)
                    } else {
                        (0x2E3B_82F6, 0xCC60_A5FA)
                    };
                    canvas.fill_round_rect(rx, ry, r_w, r_h, 2.0, fill_c);
                    canvas.stroke_round_rect(rx, ry, r_w, r_h, 2.0, 1.0, stroke_c);
                }

                // Vertical scrollbar indicator
                let view_h = (content_bottom - content_top).max(1);
                if st.content_height > view_h {
                    let track_x = (w - 6) as f32;
                    let ratio = (view_h as f32) / (st.content_height as f32);
                    let thumb_h = (view_h as f32 * ratio).max(24.0);
                    let max_scroll = (st.content_height - view_h).max(1) as f32;
                    let thumb_y = content_top as f32
                        + (st.scroll_y as f32 / max_scroll) * (view_h as f32 - thumb_h);
                    canvas.fill_round_rect(track_x, thumb_y, 4.0, thumb_h, 2.0, 0x55FF_FFFF);
                }
            }
            canvas.reset_clip();
        }

        if theme.show_border {
            canvas.stroke_round_rect(
                0.5,
                0.5,
                (w - 1) as f32,
                (h - 1) as f32,
                radius,
                1.0,
                0x32FF_FFFF,
            );
        }
    }

}

#[inline]
fn w_or_min(w: i32) -> i32 {
    w.max(180)
}

#[allow(clippy::too_many_arguments)]
fn draw_box_row_item(
    canvas: &mut LayeredCanvas,
    row: &DisplayRowItem,
    rc: RECT,
    icon_px: i32,
    view_mode: ViewMode,
    theme: &BoxTheme,
    is_sel: bool,
    is_hov: bool,
    expanded_overlay: bool,
) {
    let rw = (rc.right - rc.left) as f32;
    let rh = (rc.bottom - rc.top) as f32;

    if is_sel {
        let (fill_col, stroke_col) = if expanded_overlay {
            (0xEE1A_335C, 0xFF60_A5FA)
        } else if theme.selection_light_theme {
            (0x55FF_FFFF, 0xCCFF_FFFF)
        } else {
            (0x583B_82F6, 0xAA60_A5FA)
        };
        canvas.fill_round_rect(rc.left as f32, rc.top as f32, rw, rh, 6.0, fill_col);
        canvas.stroke_round_rect(rc.left as f32, rc.top as f32, rw, rh, 6.0, 1.0, stroke_col);
    } else if is_hov {
        canvas.fill_round_rect(rc.left as f32, rc.top as f32, rw, rh, 6.0, 0x33FF_FFFF);
    }

    match view_mode {
        ViewMode::Icon => {
            let ix = rc.left + ((rc.right - rc.left) - icon_px) / 2;
            let iy = rc.top + 6;
            if let Some(ref bmp) = row.icon {
                canvas.draw_cached_icon(bmp, ix, iy, icon_px);
            } else {
                canvas.fill_round_rect(
                    ix as f32,
                    iy as f32,
                    icon_px as f32,
                    icon_px as f32,
                    6.0,
                    0x55FF_FFFF,
                );
            }
            if theme.show_lnk_arrow && row.item.is_shortcut {
                let badge = (icon_px as f32 * 0.34).clamp(11.0, 16.0);
                canvas.draw_shortcut_badge(ix as f32, (iy + icon_px) as f32 - badge, badge);
            }
            if !theme.only_icon {
                let label_top = iy + icon_px + 3;
                let label_h = (rc.bottom - label_top - 2).max(14) as f32;
                canvas.draw_text(
                    &row.item.display_name,
                    (rc.left + 2) as f32,
                    label_top as f32,
                    (rw - 4.0).max(12.0),
                    label_h,
                    &theme.icon_font_name,
                    theme.icon_font_size as f32,
                    make_argb(100, theme.icon_font_color),
                    AlignH::Center,
                    AlignV::Near,
                    theme.icon_font_shadow,
                    false,
                );
            }
        }
        ViewMode::List => {
            let ix = rc.left + 6;
            let iy = rc.top + ((rc.bottom - rc.top) - icon_px) / 2;
            if let Some(ref bmp) = row.icon {
                canvas.draw_cached_icon(bmp, ix, iy, icon_px);
            }
            if theme.show_lnk_arrow && row.item.is_shortcut {
                canvas.draw_shortcut_badge(ix as f32, (iy + icon_px - 10) as f32, 10.0);
            }
            if !theme.only_icon {
                canvas.draw_text(
                    &row.item.display_name,
                    (ix + icon_px + 8) as f32,
                    rc.top as f32,
                    (rw - icon_px as f32 - 20.0).max(20.0),
                    rh,
                    &theme.icon_font_name,
                    theme.icon_font_size as f32,
                    make_argb(100, theme.icon_font_color),
                    AlignH::Near,
                    AlignV::Center,
                    theme.icon_font_shadow,
                    true,
                );
            }
        }
    }
}

fn grid_icon_px(data: &DeskBox) -> i32 {
    data.icon_size.pixel_size().min(data.width.max(180) - 38)
}

fn recompute_layout(st: &mut BoxViewState) {
    if is_loose_layer(&st.box_id) {
        st.scroll_y = 0;
        st.content_height = 0;
        let cw = st.desktop_spec.cell_w;
        let ch = st.desktop_spec.cell_h;
        st.layout_items = st
            .items
            .iter()
            .filter_map(|item| {
                let &[left, top] = st.desktop_positions.get(&item.path)?;
                Some(DisplayRowItem {
                    item: item.clone(),
                    icon: st.icons.get(&item.path).cloned(),
                    rect: RECT {
                        left,
                        top,
                        right: left + cw,
                        bottom: top + ch,
                    },
                })
            })
            .collect();
        return;
    }
    let w = st.data.width.max(180);
    let right_pad = 8;
    let btn_y = (TITLE_HEIGHT - BTN_SIZE) / 2;
    let btns = [
        HeaderBtn::Menu,
        HeaderBtn::ViewMode,
        HeaderBtn::Collapse,
        HeaderBtn::Lock,
    ];
    for (i, b) in btns.iter().enumerate() {
        let bx = w - right_pad - (i as i32 + 1) * (BTN_SIZE + 2);
        st.btn_rects[3 - i] = (
            *b,
            RECT {
                left: bx,
                top: btn_y,
                right: bx + BTN_SIZE,
                bottom: btn_y + BTN_SIZE,
            },
        );
    }

    st.map_nav_rects.clear();
    if matches!(
        st.data.active_tab_ref().map(|t| &t.source),
        Some(BoxSource::MapFolder { .. })
    ) {
        let nav_btns = [MapNavBtn::Reload, MapNavBtn::Forward, MapNavBtn::Back];
        let base_right = st.btn_rects[0].1.left - 4;
        for (i, nb) in nav_btns.iter().enumerate() {
            let bx = base_right - (i as i32 + 1) * (BTN_SIZE + 2);
            if bx > 76 {
                st.map_nav_rects.push((
                    *nb,
                    RECT {
                        left: bx,
                        top: btn_y,
                        right: bx + BTN_SIZE,
                        bottom: btn_y + BTN_SIZE,
                    },
                ));
            }
        }
    }

    st.tab_rects.clear();
    if st.data.tabs.len() > 1 {
        let count = st.data.tabs.len() as i32;
        let avail = (w - 16).max(60);
        let tw = (avail / count).clamp(24, 130);
        for i in 0..st.data.tabs.len() {
            let tx = 8 + (i as i32) * tw;
            st.tab_rects.push(RECT {
                left: tx,
                top: TITLE_HEIGHT,
                right: tx + tw - 2,
                bottom: TITLE_HEIGHT + TAB_BAR_HEIGHT,
            });
        }
    }

    let content_top = if st.data.tabs.len() > 1 {
        TITLE_HEIGHT + TAB_BAR_HEIGHT + 6
    } else {
        TITLE_HEIGHT + 6
    };
    let h = effective_height(&st.data, st.hover_expanded_temp);
    let view_h = (h - content_top - 6).max(1);

    st.layout_items.clear();
    st.note_rects.clear();
    st.group_banners.clear();

    if let Some(BoxSource::TextBox { items: notes }) = st.data.active_tab_ref().map(|t| &t.source) {
        let pad_x = 10;
        let row_h = 32;
        let row_gap = 4;
        let usable_w = (w - pad_x * 2 - 6).max(60);
        let mut cur_y = content_top;
        for note in notes {
            let row_rc = RECT {
                left: pad_x,
                top: cur_y,
                right: pad_x + usable_w,
                bottom: cur_y + row_h,
            };
            let chk_rc = RECT {
                left: pad_x + 8,
                top: cur_y + (row_h - 16) / 2,
                right: pad_x + 24,
                bottom: cur_y + (row_h - 16) / 2 + 16,
            };
            st.note_rects.push((note.id.clone(), row_rc, chk_rc));
            cur_y += row_h + row_gap;
        }
        st.content_height = (cur_y - content_top).max(0);
        let max_scroll = (st.content_height - view_h).max(0);
        st.scroll_y = st.scroll_y.clamp(0, max_scroll);
        return;
    }

    let now = Local::now();
    let pad_x = 10;
    let usable_w = (w - pad_x * 2 - 6).max(40);
    let spacing_x = st.theme.icon_spacing_x.clamp(0, 40);
    let spacing_y = st.theme.icon_spacing_y.clamp(0, 40);
    let (cell_w, cell_h) = match st.data.view_mode {
        ViewMode::Icon => {
            let icon_px = grid_icon_px(&st.data);
            let (cw, ch) = IconSize::from_pixels(icon_px).cell_size();
            let width = (cw + spacing_x).min(usable_w);
            if st.theme.only_icon {
                (width, icon_px + 18 + spacing_y)
            } else {
                let two_lines_min = (st.theme.icon_font_size.max(9) as i32 * 11 / 4).max(34);
                let min_cell_h = 6 + icon_px + 3 + two_lines_min + 4;
                (width, ch.max(min_cell_h) + spacing_y)
            }
        }
        ViewMode::List => (usable_w, 30),
    };
    let cols = match st.data.view_mode {
        ViewMode::Icon => (usable_w / cell_w).max(1),
        ViewMode::List => 1,
    };

    let mut cur_y = content_top;
    let mut cur_col = 0;
    let mut last_group: Option<TimeGroup> = None;

    for item in &st.items {
        if st.data.group_by_time && !item.is_virtual {
            let g = TimeGroup::from_timestamp(item.modified, now);
            if last_group != Some(g) {
                if cur_col != 0 {
                    cur_y += cell_h + 4;
                    cur_col = 0;
                }
                st.group_banners.push(GroupBanner {
                    label: g.label().to_string(),
                    y: cur_y,
                });
                cur_y += 24;
                last_group = Some(g);
            }
        }

        let ix = pad_x + cur_col * cell_w;
        let iy = cur_y;
        let icon = st.icons.get(&item.path).cloned();
        st.layout_items.push(DisplayRowItem {
            item: item.clone(),
            icon,
            rect: RECT {
                left: ix,
                top: iy,
                right: ix + cell_w - 2,
                bottom: iy + cell_h - 2,
            },
        });

        cur_col += 1;
        if cur_col >= cols {
            cur_col = 0;
            cur_y += cell_h + 4;
        }
    }
    if cur_col != 0 {
        cur_y += cell_h + 4;
    }

    st.content_height = (cur_y - content_top).max(0);
    let max_scroll = (st.content_height - view_h).max(0);
    st.scroll_y = st.scroll_y.clamp(0, max_scroll);
}

fn darken_rgb(rgb: u32, delta: u8) -> u32 {
    let r = ((rgb >> 16) & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let b = (rgb & 0xFF) as u8;
    let nr = r.saturating_sub(delta) as u32;
    let ng = g.saturating_sub(delta) as u32;
    let nb = b.saturating_sub(delta) as u32;
    (nr << 16) | (ng << 8) | nb
}

fn pt_in_rect(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe extern "system" fn box_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Rc pointer stored in GWLP_USERDATA is owned across window lifetime and freed on WM_DESTROY.
    unsafe {
        if msg == WM_CREATE {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return LRESULT(0);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<BoxViewState>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        if msg == WM_DESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Rc::from_raw(ptr);
            return LRESULT(0);
        }

        let state_rc = Rc::from_raw(ptr);
        let result = handle_box_msg(hwnd, msg, wparam, lparam, &state_rc);
        let _ = Rc::into_raw(state_rc);
        result
    }
}

fn hit_test_resize_edge(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    locked: bool,
    collapsed: bool,
) -> Option<ResizeEdge> {
    if locked || collapsed {
        return None;
    }
    let left = x < RESIZE_BORDER;
    let right = x >= w - RESIZE_BORDER;
    let top = y < RESIZE_BORDER;
    let bottom = y >= h - RESIZE_BORDER;
    match (left, top, right, bottom) {
        (true, true, _, _) => Some(ResizeEdge::TopLeft),
        (_, true, true, _) => Some(ResizeEdge::TopRight),
        (true, _, _, true) => Some(ResizeEdge::BottomLeft),
        (_, _, true, true) => Some(ResizeEdge::BottomRight),
        (true, _, _, _) => Some(ResizeEdge::Left),
        (_, _, true, _) => Some(ResizeEdge::Right),
        (_, true, _, _) => Some(ResizeEdge::Top),
        (_, _, _, true) => Some(ResizeEdge::Bottom),
        _ => None,
    }
}

#[inline]
fn modifier_keys() -> (bool, bool) {
    unsafe {
        let ctrl = ((GetKeyState(0x11) as u16) & 0x8000) != 0;
        let shift = ((GetKeyState(0x10) as u16) & 0x8000) != 0;
        (ctrl, shift)
    }
}

#[inline]
fn box_content_top(data: &DeskBox) -> i32 {
    if is_loose_layer(&data.id) {
        0
    } else if data.tabs.len() > 1 {
        TITLE_HEIGHT + TAB_BAR_HEIGHT
    } else {
        TITLE_HEIGHT
    }
}

fn select_all_items(st: &mut BoxViewState) {
    st.selected_paths.clear();
    let mut first_idx = None;
    for (idx, row) in st.layout_items.iter().enumerate() {
        if row.item.name != ".." {
            if first_idx.is_none() {
                first_idx = Some(idx);
            }
            st.selected_paths.insert(row.item.path.clone());
        }
    }
    st.selection_anchor = first_idx;
}

fn selected_items_in_order(st: &BoxViewState) -> Vec<DesktopItem> {
    st.layout_items
        .iter()
        .filter(|r| r.item.name != ".." && st.selected_paths.contains(&r.item.path))
        .map(|r| r.item.clone())
        .collect()
}

// Each drag owns a lightweight transparent floating icon window moved at pointer speed
// with SWP_NOZORDER so dragging stays smooth and matches native Windows desktop feel.
struct DragWindow {
    hwnd: HWND,
    shown: bool,
    last_pos: Option<(i32, i32)>,
}

unsafe extern "system" fn drag_window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

impl DragWindow {
    fn new(canvas: &LayeredCanvas, alpha: u8) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = w!("RustCoodeskDragGhostWnd");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(drag_window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                canvas.width,
                canvas.height,
                None,
                None,
                instance,
                None,
            )
            .ok()?;
            let window = Self {
                hwnd,
                shown: false,
                last_pos: None,
            };
            canvas.commit_to_window(hwnd, 0, 0, alpha).then_some(window)
        }
    }

    fn position(&mut self, x: i32, y: i32) {
        if self.last_pos == Some((x, y)) {
            return;
        }
        self.last_pos = Some((x, y));
        let flags = if self.shown {
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER
        } else {
            self.shown = true;
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW
        };
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND::default(), x, y, 0, 0, flags);
        }
    }
}

impl Drop for DragWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct DragPreview {
    icon: Option<DragWindow>,
    anchor: [i32; 2],
}

impl DragPreview {
    fn new(st: &BoxViewState, start: POINT, names: &[String]) -> Option<Self> {
        let first = st
            .layout_items
            .iter()
            .find(|r| st.selected_paths.contains(&r.item.path))?;
        let hit = st
            .layout_items
            .iter()
            .find(|r| pt_in_rect(&r.rect, start.x - st.data.x, start.y - st.data.y + st.scroll_y))
            .unwrap_or(first);
        let size = match st.data.view_mode {
            ViewMode::List => 22,
            ViewMode::Icon if is_loose_layer(&st.box_id) => st.desktop_spec.icon_px,
            ViewMode::Icon => grid_icon_px(&st.data),
        }
        .clamp(16, 128);
        let left = if st.data.view_mode == ViewMode::List {
            hit.rect.left + 6
        } else {
            (hit.rect.left + hit.rect.right - size) / 2
        };
        let top = hit.rect.top - st.scroll_y + 6;
        let anchor = [
            (start.x - st.data.x - left).clamp(0, size),
            (start.y - st.data.y - top).clamp(0, size),
        ];
        let icon = LayeredCanvas::new(size + 12, size + 12).and_then(|mut c| {
            if let Some(bmp) = &hit.icon {
                c.draw_icon_bitmap(bmp, 0, 0, size, size);
            } else {
                c.fill_round_rect(0., 0., size as f32, size as f32, 6., 0xcc3987ed);
            }
            if names.len() > 1 {
                let x = (size - 16) as f32;
                let y = (size - 10) as f32;
                c.fill_round_rect(x, y, 28., 20., 8., 0xff156dcc);
                c.draw_text(
                    &names.len().to_string(),
                    x,
                    y,
                    28.,
                    20.,
                    "Segoe UI",
                    12.,
                    0xffffffff,
                    AlignH::Center,
                    AlignV::Center,
                    false,
                    true,
                );
            }
            DragWindow::new(&c, 195)
        });
        Some(Self { icon, anchor })
    }

    fn update(&mut self, cur: POINT) {
        if let Some(window) = &mut self.icon {
            window.position(cur.x - self.anchor[0], cur.y - self.anchor[1]);
        }
    }
}

fn finish_drag_op(hwnd: HWND, state_rc: &Rc<RefCell<BoxViewState>>) {
    let op = {
        let mut st = state_rc.borrow_mut();
        st.preview=None;
        st.drag_op.take()
    };
    let Some(op) = op else {
        return;
    };
    unsafe {
        let _ = ReleaseCapture();
    }
    match op {
        DragOp::Move { moved, .. } => {
            if !moved {
                return;
            }
            let (box_id, x, y, w, h, others, dispatcher) = {
                let st = state_rc.borrow();
                (
                    st.box_id.clone(),
                    st.data.x,
                    st.data.y,
                    st.data.width,
                    st.data.height,
                    st.other_boxes.clone(),
                    st.dispatcher.clone(),
                )
            };
            let cx = x + w / 2;
            let cy = y + TITLE_HEIGHT / 2;
            let mut merge_target = None;
            for (oid, _, orc) in others {
                if cx >= orc.left
                    && cx <= orc.right
                    && cy >= orc.top
                    && cy <= orc.top + TITLE_HEIGHT + 8
                {
                    merge_target = Some(oid);
                    break;
                }
            }
            if let Some(target_id) = merge_target {
                dispatcher.dispatch(AppAction::MergeBoxes {
                    source_id: box_id,
                    target_id,
                });
            } else {
                dispatcher.dispatch(AppAction::UpdateBoxGeometry {
                    box_id,
                    x,
                    y,
                    width: w,
                    height: h,
                });
            }
        }
        DragOp::Resize { .. } => {
            render_state(hwnd, state_rc);
            let (box_id, x, y, w, h, dispatcher) = {
                let st = state_rc.borrow();
                (
                    st.box_id.clone(),
                    st.data.x,
                    st.data.y,
                    st.data.width,
                    st.data.height,
                    st.dispatcher.clone(),
                )
            };
            dispatcher.dispatch(AppAction::UpdateBoxGeometry {
                box_id,
                x,
                y,
                width: w,
                height: h,
            });
        }
        DragOp::SelectBox { .. } => {
            render_state(hwnd, state_rc);
        }
        DragOp::DragItems {
            start_cursor,
            item_names,
            clicked_path,
            is_organizer,
            moved,
        } => {
            if !moved {
                let narrowed = {
                    let mut st = state_rc.borrow_mut();
                    if st.selected_paths.len() > 1 && st.selected_paths.contains(&clicked_path) {
                        st.selected_paths.clear();
                        st.selected_paths.insert(clicked_path);
                        true
                    } else {
                        false
                    }
                };
                if narrowed {
                    render_state(hwnd, state_rc);
                }
                return;
            }
            // Restore selection rectangle immediately on release (hidden during drag).
            render_state(hwnd, state_rc);
            if item_names.is_empty() {
                return;
            }
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
            }
            let (box_id, self_rc, others, dispatcher) = {
                let st = state_rc.borrow();
                let h = effective_height(&st.data, st.hover_expanded_temp);
                (
                    st.box_id.clone(),
                    RECT {
                        left: st.data.x,
                        top: st.data.y,
                        right: st.data.x + st.data.width,
                        bottom: st.data.y + h,
                    },
                    st.other_boxes.clone(),
                    st.dispatcher.clone(),
                )
            };
            if !is_loose_layer(&box_id) && pt_in_rect(&self_rc, cur.x, cur.y) {
                return;
            }
            for (oid, _, orc) in others {
                if cur.x >= orc.left && cur.x < orc.right && cur.y >= orc.top && cur.y < orc.bottom
                {
                    dispatcher.dispatch(AppAction::MoveItemsToBox {
                        item_names,
                        target_box_id: oid,
                    });
                    return;
                }
            }
            if is_organizer {
                let st = state_rc.borrow();
                let dx = cur.x - start_cursor.x;
                let dy = cur.y - start_cursor.y;
                let placements = st.layout_items.iter().filter_map(|row| {
                    let path = row.item.path.to_string_lossy();
                    item_names.iter().any(|item| item == path.as_ref()).then(|| (
                        path.into_owned(),
                        [self_rc.left + row.rect.left + dx, self_rc.top + row.rect.top - st.scroll_y + dy],
                    ))
                }).collect();
                dispatcher.dispatch(AppAction::MoveItemsToDesktop { placements });
            }
        }
    }
}

unsafe fn handle_box_msg(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    state_rc: &Rc<RefCell<BoxViewState>>,
) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            let (peek, locked) = {
                let st = state_rc.borrow();
                (st.peek_topmost, st.data.locked && st.drag_op.is_none())
            };
            // SAFETY: `lparam` points to `WINDOWPOS`.
            let wp = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
            if !peek
                && !is_in_host_zorder_sync()
                && (wp.flags & SWP_NOZORDER).0 == 0
                && wp.hwndInsertAfter == HWND_BOTTOM
            {
                wp.hwndInsertAfter = desktop_insert_after_hwnd();
            }
            if locked {
                wp.flags |= SWP_NOMOVE | SWP_NOSIZE;
            }
            let _ = SWP_NOACTIVATE;
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_ACTIVATE as isize),
        WM_NCHITTEST => {
            const HTTRANSPARENT_VAL: isize = -1;
            let st = state_rc.borrow();
            if is_loose_layer(&st.box_id) && st.drag_op.is_none() {
                let (sx, sy) = lparam_xy(lparam);
                let mut pt = POINT { x: sx, y: sy };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                let on_icon = st
                    .layout_items
                    .iter()
                    .any(|row| pt_in_rect(&row.rect, pt.x, pt.y));
                if !on_icon {
                    return LRESULT(HTTRANSPARENT_VAL);
                }
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_SETCURSOR => {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let edge = {
                let st = state_rc.borrow();
                if let Some(DragOp::Resize { edge, .. }) = st.drag_op {
                    Some(edge)
                } else {
                    let h = effective_height(&st.data, st.hover_expanded_temp);
                    let collapsed =
                        st.data.collapsed && !st.data.pinned_expanded && !st.hover_expanded_temp;
                    let on_btn = st
                        .btn_rects
                        .iter()
                        .any(|(_, rc)| pt_in_rect(rc, pt.x, pt.y));
                    if on_btn {
                        None
                    } else {
                        hit_test_resize_edge(
                            pt.x,
                            pt.y,
                            st.data.width,
                            h,
                            st.data.locked,
                            collapsed,
                        )
                    }
                }
            };
            let cursor_id = match edge {
                Some(ResizeEdge::Left | ResizeEdge::Right) => IDC_SIZEWE,
                Some(ResizeEdge::Top | ResizeEdge::Bottom) => IDC_SIZENS,
                Some(ResizeEdge::TopLeft | ResizeEdge::BottomRight) => IDC_SIZENWSE,
                Some(ResizeEdge::TopRight | ResizeEdge::BottomLeft) => IDC_SIZENESW,
                None => IDC_ARROW,
            };
            unsafe {
                if let Ok(hc) = LoadCursorW(None, cursor_id) {
                    let _ = SetCursor(hc);
                }
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let drag_kind = {
                let st = state_rc.borrow();
                st.drag_op.as_ref().map(|op| match op {
                    DragOp::Move {
                        start_cursor,
                        orig_x,
                        orig_y,
                        moved,
                    } => (
                        0u8,
                        *start_cursor,
                        *orig_x,
                        *orig_y,
                        *moved,
                        None,
                        RECT::default(),
                    ),
                    DragOp::Resize {
                        edge,
                        start_cursor,
                        orig_rect,
                    } => (1u8, *start_cursor, 0, 0, false, Some(*edge), *orig_rect),
                    DragOp::SelectBox { .. } => {
                        (2u8, POINT::default(), 0, 0, false, None, RECT::default())
                    }
                    DragOp::DragItems {
                        start_cursor,
                        moved,
                        ..
                    } => (3u8, *start_cursor, 0, 0, *moved, None, RECT::default()),
                })
            };
            if let Some((kind, start_cursor, orig_x, orig_y, moved, edge_opt, orig_rect)) =
                drag_kind
            {
                let mut cur = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut cur);
                }
                match kind {
                    0 => {
                        let dx = cur.x - start_cursor.x;
                        let dy = cur.y - start_cursor.y;
                        let nx = orig_x + dx;
                        let ny = orig_y + dy;
                        let is_moved = moved || dx.abs() > 3 || dy.abs() > 3;
                        let mut st = state_rc.borrow_mut();
                        st.data.x = nx;
                        st.data.y = ny;
                        if let Some(DragOp::Move {
                            moved: ref mut m, ..
                        }) = st.drag_op
                        {
                            *m = is_moved;
                        }
                        if let Some(ref c) = st.canvas {
                            c.commit_to_window(hwnd, nx, ny, 255);
                        }
                    }
                    1 => {
                        let edge = edge_opt.unwrap_or(ResizeEdge::Right);
                        let dx = cur.x - start_cursor.x;
                        let dy = cur.y - start_cursor.y;
                        let min_w = 180;
                        let min_h = TITLE_HEIGHT + 40;
                        let mut nx = orig_rect.left;
                        let mut ny = orig_rect.top;
                        let mut nr = orig_rect.right;
                        let mut nb = orig_rect.bottom;

                        match edge {
                            ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft => {
                                nx = (orig_rect.left + dx).min(orig_rect.right - min_w);
                            }
                            ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight => {
                                nr = (orig_rect.right + dx).max(orig_rect.left + min_w);
                            }
                            _ => {}
                        }
                        match edge {
                            ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight => {
                                ny = (orig_rect.top + dy).min(orig_rect.bottom - min_h);
                            }
                            ResizeEdge::Bottom
                            | ResizeEdge::BottomLeft
                            | ResizeEdge::BottomRight => {
                                nb = (orig_rect.bottom + dy).max(orig_rect.top + min_h);
                            }
                            _ => {}
                        }

                        let nw = (nr - nx).max(min_w);
                        let nh = (nb - ny).max(min_h);
                        let now_ms = unsafe { GetTickCount64() };
                        let should_render = {
                            let mut st = state_rc.borrow_mut();
                            let changed = st.data.x != nx
                                || st.data.y != ny
                                || st.data.width != nw
                                || st.data.height != nh;
                            st.data.x = nx;
                            st.data.y = ny;
                            st.data.width = nw;
                            st.data.height = nh;
                            if changed && now_ms.saturating_sub(st.last_drag_render_ms) >= 12 {
                                st.last_drag_render_ms = now_ms;
                                true
                            } else {
                                false
                            }
                        };
                        if should_render {
                            render_state(hwnd, state_rc);
                        }
                    }
                    2 => {
                        let (mut cx, mut cy) = lparam_xy(lparam);
                        let now_ms = unsafe { GetTickCount64() };
                        let should_render = {
                            let mut st = state_rc.borrow_mut();
                            let h = effective_height(&st.data, st.hover_expanded_temp);
                            let ctop = box_content_top(&st.data);
                            cx = cx.clamp(2, (st.data.width - 2).max(2));
                            cy = cy.clamp(ctop, (h - 2).max(ctop));

                            let mut was_moved = false;
                            if let Some(mut drag) = st.drag_op.take() {
                                if let DragOp::SelectBox {
                                    start_client,
                                    ref mut cur_client,
                                    ctrl,
                                    shift,
                                    ref base_selected,
                                    ref mut moved,
                                } = drag
                                {
                                    *cur_client = POINT { x: cx, y: cy };
                                    let dx = (cx - start_client.x).abs();
                                    let dy = (cy - start_client.y).abs();
                                    if *moved || dx > 3 || dy > 3 {
                                        *moved = true;
                                        was_moved = true;
                                        let sel_l = start_client.x.min(cx);
                                        let sel_r = start_client.x.max(cx);
                                        let sel_t = start_client.y.min(cy) + st.scroll_y;
                                        let sel_b = start_client.y.max(cy) + st.scroll_y;

                                        let mut next = if ctrl || shift {
                                            base_selected.clone()
                                        } else {
                                            HashSet::new()
                                        };
                                        for row in &st.layout_items {
                                            if row.item.name == ".." {
                                                continue;
                                            }
                                            let rc = &row.rect;
                                            if rc.left < sel_r
                                                && rc.right > sel_l
                                                && rc.top < sel_b
                                                && rc.bottom > sel_t
                                            {
                                                if ctrl && base_selected.contains(&row.item.path) {
                                                    next.remove(&row.item.path);
                                                } else {
                                                    next.insert(row.item.path.clone());
                                                }
                                            }
                                        }
                                        st.selected_paths = next;
                                    }
                                }
                                st.drag_op = Some(drag);
                            }
                            if was_moved && now_ms.saturating_sub(st.last_drag_render_ms) >= 12 {
                                st.last_drag_render_ms = now_ms;
                                true
                            } else {
                                false
                            }
                        };
                        if should_render {
                            render_state(hwnd, state_rc);
                        }
                    }
                    _ => {
                        let dx = cur.x - start_cursor.x;
                        let dy = cur.y - start_cursor.y;
                        let is_moved = moved || dx.abs() > 6 || dy.abs() > 6;
                        if is_moved {
                            let just_started = !moved;
                            {
                                let mut st = state_rc.borrow_mut();
                                if let Some(DragOp::DragItems { item_names, .. }) = &st.drag_op {
                                    if st.preview.is_none() {
                                        st.preview = DragPreview::new(&st, start_cursor, item_names);
                                    }
                                    let BoxViewState {
                                        preview, drag_op, ..
                                    } = &mut *st;
                                    if let Some(DragOp::DragItems { moved, .. }) = drag_op {
                                        *moved = true;
                                    }
                                    if let Some(preview) = preview {
                                        preview.update(cur);
                                    }
                                }
                            }
                            if just_started {
                                // Hide selection box in source window while dragging.
                                render_state(hwnd, state_rc);
                            }
                        }
                    }
                }
                return LRESULT(0);
            }

            let (x, y) = lparam_xy(lparam);
            let mut need_render = false;
            let mut action_to_send: Option<AppAction> = None;
            {
                let mut st = state_rc.borrow_mut();
                if !st.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    st.tracking_leave = true;
                }
                if !st.mouse_inside {
                    st.mouse_inside = true;
                    need_render = true;
                }
                if st.auto_expand_on_hover
                    && st.data.collapsed
                    && !st.data.pinned_expanded
                    && !st.hover_expanded_temp
                    && y < TITLE_HEIGHT
                {
                    st.hover_expanded_temp = true;
                    action_to_send = Some(AppAction::SetBoxHoverExpand {
                        box_id: st.box_id.clone(),
                        expanded: true,
                    });
                    need_render = true;
                }

                let new_btn = st
                    .btn_rects
                    .iter()
                    .find(|(_, rc)| pt_in_rect(rc, x, y))
                    .map(|(b, _)| *b);
                if new_btn != st.hovered_btn {
                    st.hovered_btn = new_btn;
                    need_render = true;
                }

                let new_nav_btn = st
                    .map_nav_rects
                    .iter()
                    .find(|(_, rc)| pt_in_rect(rc, x, y))
                    .map(|(b, _)| *b);
                if new_nav_btn != st.hovered_nav_btn {
                    st.hovered_nav_btn = new_nav_btn;
                    need_render = true;
                }

                let new_tab = st.tab_rects.iter().position(|rc| pt_in_rect(rc, x, y));
                if new_tab != st.hovered_tab {
                    st.hovered_tab = new_tab;
                    if let Some(ti) = new_tab {
                        if st.auto_switch_tab_on_hover && ti != st.data.active_tab {
                            action_to_send = Some(AppAction::SwitchTab {
                                box_id: st.box_id.clone(),
                                tab_idx: ti,
                            });
                        }
                    }
                    need_render = true;
                }

                let content_top = box_content_top(&st.data);
                let new_item = if y >= content_top {
                    let vy = y + st.scroll_y;
                    st.layout_items
                        .iter()
                        .position(|row| pt_in_rect(&row.rect, x, vy))
                } else {
                    None
                };
                if new_item != st.hovered_idx {
                    st.hovered_idx = new_item;
                    need_render = true;
                }

                let new_note = if y >= content_top && !st.note_rects.is_empty() {
                    let vy = y + st.scroll_y;
                    st.note_rects
                        .iter()
                        .find(|(_, rc, _)| pt_in_rect(rc, x, vy))
                        .map(|(id, _, _)| id.clone())
                } else {
                    None
                };
                if new_note != st.hovered_note {
                    st.hovered_note = new_note;
                    need_render = true;
                }
            }
            if let Some(act) = action_to_send {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(act);
            }
            if need_render {
                render_state(hwnd, state_rc);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if msg == WM_CAPTURECHANGED
                && matches!(state_rc.borrow().drag_op, Some(DragOp::DragItems { .. }))
            {
                let mut st = state_rc.borrow_mut();
                st.preview = None;
                st.drag_op = None;
                drop(st);
                render_state(hwnd, state_rc);
                return LRESULT(0);
            }
            if state_rc.borrow().drag_op.is_some() {
                finish_drag_op(hwnd, state_rc);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE | WM_MOUSEHOVER => {
            if state_rc.borrow().drag_op.is_some() {
                return LRESULT(0);
            }
            let mut action_to_send = None;
            {
                let mut st = state_rc.borrow_mut();
                st.tracking_leave = false;
                st.mouse_inside = false;
                st.hovered_btn = None;
                st.hovered_nav_btn = None;
                st.hovered_tab = None;
                st.hovered_idx = None;
                st.hovered_note = None;
                if st.hover_expanded_temp {
                    st.hover_expanded_temp = false;
                    action_to_send = Some(AppAction::SetBoxHoverExpand {
                        box_id: st.box_id.clone(),
                        expanded: false,
                    });
                }
            }
            if let Some(act) = action_to_send {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(act);
            }
            render_state(hwnd, state_rc);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
            }
            let mut action: Option<AppAction> = None;
            let mut open_menu = false;
            let mut start_capture = false;
            {
                let mut st = state_rc.borrow_mut();
                let h = effective_height(&st.data, st.hover_expanded_temp);
                let collapsed =
                    st.data.collapsed && !st.data.pinned_expanded && !st.hover_expanded_temp;

                if let Some((btn, _)) = st.btn_rects.iter().find(|(_, rc)| pt_in_rect(rc, x, y)) {
                    let box_id = st.box_id.clone();
                    let is_text_box = matches!(
                        st.data.active_tab_ref().map(|t| &t.source),
                        Some(BoxSource::TextBox { .. })
                    );
                    match btn {
                        HeaderBtn::Lock => action = Some(AppAction::ToggleLock { box_id }),
                        HeaderBtn::Collapse => action = Some(AppAction::ToggleCollapse { box_id }),
                        HeaderBtn::ViewMode => {
                            if is_text_box {
                                action = Some(AppAction::TextNoteAdd { box_id });
                            } else {
                                let next = match st.data.view_mode {
                                    ViewMode::Icon => ViewMode::List,
                                    ViewMode::List => ViewMode::Icon,
                                };
                                action = Some(AppAction::SetViewMode { box_id, mode: next });
                            }
                        }
                        HeaderBtn::Menu => open_menu = true,
                    }
                } else if let Some((nav, _)) =
                    st.map_nav_rects.iter().find(|(_, rc)| pt_in_rect(rc, x, y))
                {
                    let box_id = st.box_id.clone();
                    match nav {
                        MapNavBtn::Back => action = Some(AppAction::MapFolderBack { box_id }),
                        MapNavBtn::Forward => action = Some(AppAction::MapFolderForward { box_id }),
                        MapNavBtn::Reload => action = Some(AppAction::MapFolderReload { box_id }),
                    }
                } else if let Some(edge) =
                    hit_test_resize_edge(x, y, st.data.width, h, st.data.locked, collapsed)
                {
                    st.drag_op = Some(DragOp::Resize {
                        edge,
                        start_cursor: cur,
                        orig_rect: RECT {
                            left: st.data.x,
                            top: st.data.y,
                            right: st.data.x + st.data.width,
                            bottom: st.data.y + h,
                        },
                    });
                    st.last_drag_render_ms = 0;
                    start_capture = true;
                } else if !st.data.locked && y < TITLE_HEIGHT {
                    st.drag_op = Some(DragOp::Move {
                        start_cursor: cur,
                        orig_x: st.data.x,
                        orig_y: st.data.y,
                        moved: false,
                    });
                    start_capture = true;
                } else if let Some(ti) = st.tab_rects.iter().position(|rc| pt_in_rect(rc, x, y)) {
                    if ti != st.data.active_tab {
                        action = Some(AppAction::SwitchTab {
                            box_id: st.box_id.clone(),
                            tab_idx: ti,
                        });
                    }
                } else {
                    let content_top = box_content_top(&st.data);
                    if y >= content_top && !st.note_rects.is_empty() {
                        let vy = y + st.scroll_y;
                        if let Some((nid, _, chk_rc)) = st
                            .note_rects
                            .iter()
                            .find(|(_, rc, _)| pt_in_rect(rc, x, vy))
                        {
                            if pt_in_rect(chk_rc, x, vy) {
                                action = Some(AppAction::TextNoteToggleStrike {
                                    box_id: st.box_id.clone(),
                                    note_id: nid.clone(),
                                });
                            }
                        }
                    } else if y >= content_top {
                        let vy = y + st.scroll_y;
                        let hit_idx = st
                            .layout_items
                            .iter()
                            .position(|row| pt_in_rect(&row.rect, x, vy));
                        let (ctrl, shift) = modifier_keys();
                        if let Some(idx) = hit_idx {
                            let item_name = st.layout_items[idx].item.name.clone();
                            let item_path = st.layout_items[idx].item.path.clone();
                            if item_name == ".." {
                                st.selected_paths.clear();
                                st.selected_paths.insert(item_path.clone());
                                st.selection_anchor = Some(idx);
                            } else if shift {
                                let anchor = st
                                    .selection_anchor
                                    .unwrap_or(idx)
                                    .min(st.layout_items.len().saturating_sub(1));
                                let (lo, hi) = (anchor.min(idx), anchor.max(idx));
                                if !ctrl {
                                    st.selected_paths.clear();
                                }
                                let range_paths: Vec<PathBuf> = st.layout_items[lo..=hi]
                                    .iter()
                                    .filter(|r| r.item.name != "..")
                                    .map(|r| r.item.path.clone())
                                    .collect();
                                for p in range_paths {
                                    st.selected_paths.insert(p);
                                }
                                if st.selection_anchor.is_none() {
                                    st.selection_anchor = Some(anchor);
                                }
                            } else if ctrl {
                                if !st.selected_paths.remove(&item_path) {
                                    st.selected_paths.insert(item_path.clone());
                                }
                                st.selection_anchor = Some(idx);
                            } else {
                                if !st.selected_paths.contains(&item_path) {
                                    st.selected_paths.clear();
                                    st.selected_paths.insert(item_path.clone());
                                }
                                st.selection_anchor = Some(idx);
                            }
                            if item_name != ".." && !ctrl && !shift {
                                let is_organizer = matches!(
                                    st.data.active_tab_ref().map(|t| &t.source),
                                    Some(BoxSource::Organizer { .. })
                                );
                                let drag_names: Vec<String> = st
                                    .layout_items
                                    .iter()
                                    .filter(|r| {
                                        r.item.name != ".."
                                            && st.selected_paths.contains(&r.item.path)
                                    })
                                    .map(|r| r.item.path.to_string_lossy().into_owned())
                                    .collect();
                                if !drag_names.is_empty()
                                    && (is_organizer || !st.other_boxes.is_empty())
                                {
                                    st.drag_op = Some(DragOp::DragItems {
                                        start_cursor: cur,
                                        item_names: drag_names,
                                        clicked_path: item_path,
                                        is_organizer,
                                        moved: false,
                                    });
                                    start_capture = true;
                                }
                            }
                        } else {
                            if !ctrl && !shift {
                                st.selected_paths.clear();
                                st.selection_anchor = None;
                            }
                            let base_selected = st.selected_paths.clone();
                            st.drag_op = Some(DragOp::SelectBox {
                                start_client: POINT { x, y },
                                cur_client: POINT { x, y },
                                ctrl,
                                shift,
                                base_selected,
                                moved: false,
                            });
                            st.last_drag_render_ms = 0;
                            start_capture = true;
                        }
                    }
                }
            }
            if start_capture {
                unsafe {
                    let _ = SetCapture(hwnd);
                }
                render_state(hwnd, state_rc);
            } else if let Some(act) = action {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(act);
            } else if open_menu {
                show_box_context_menu(hwnd, state_rc, Vec::new());
            } else {
                render_state(hwnd, state_rc);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lparam);
            let mut action: Option<AppAction> = None;
            {
                let st = state_rc.borrow();
                if st.btn_rects.iter().any(|(_, rc)| pt_in_rect(rc, x, y)) {
                    return LRESULT(0);
                }
                if !is_loose_layer(&st.box_id) && (RESIZE_BORDER..TITLE_HEIGHT).contains(&y) {
                    action = Some(AppAction::ToggleCollapse {
                        box_id: st.box_id.clone(),
                    });
                } else {
                    let vy = y + st.scroll_y;
                    if let Some((nid, _, _)) = st
                        .note_rects
                        .iter()
                        .find(|(_, rc, _)| pt_in_rect(rc, x, vy))
                    {
                        action = Some(AppAction::TextNoteEdit {
                            box_id: st.box_id.clone(),
                            note_id: nid.clone(),
                        });
                    } else if let Some(idx) = st
                        .layout_items
                        .iter()
                        .position(|row| pt_in_rect(&row.rect, x, vy))
                    {
                        let item = &st.layout_items[idx].item;
                        action = Some(AppAction::OpenItem {
                            box_id: Some(st.box_id.clone()),
                            path: item.path.clone(),
                            is_dir: item.is_dir,
                        });
                    }
                }
            }
            if let Some(act) = action {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(act);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let is_text_box = matches!(
                state_rc.borrow().data.active_tab_ref().map(|t| &t.source),
                Some(BoxSource::TextBox { .. })
            );
            if is_text_box {
                let hit_note = {
                    let st = state_rc.borrow();
                    let content_top = box_content_top(&st.data);
                    if y >= content_top {
                        let vy = y + st.scroll_y;
                        st.note_rects
                            .iter()
                            .find(|(_, rc, _)| pt_in_rect(rc, x, vy))
                            .map(|(id, _, _)| id.clone())
                    } else {
                        None
                    }
                };
                render_state(hwnd, state_rc);
                show_text_box_context_menu(hwnd, state_rc, hit_note);
                return LRESULT(0);
            }
            let selected_items = {
                let mut st = state_rc.borrow_mut();
                let content_top = box_content_top(&st.data);
                if y >= content_top {
                    let vy = y + st.scroll_y;
                    if let Some(idx) = st
                        .layout_items
                        .iter()
                        .position(|row| pt_in_rect(&row.rect, x, vy))
                    {
                        let item = st.layout_items[idx].item.clone();
                        if item.name == ".." {
                            Vec::new()
                        } else {
                            if !st.selected_paths.contains(&item.path) {
                                st.selected_paths.clear();
                                st.selected_paths.insert(item.path.clone());
                                st.selection_anchor = Some(idx);
                            }
                            let selected = selected_items_in_order(&st);
                            if selected.is_empty() {
                                vec![item]
                            } else {
                                selected
                            }
                        }
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            };
            render_state(hwnd, state_rc);
            show_box_context_menu(hwnd, state_rc, selected_items);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let (ctrl, shift) = modifier_keys();
            if vk==0x1b && state_rc.borrow().drag_op.is_some(){
                let mut st=state_rc.borrow_mut();
                st.preview=None;
                st.drag_op=None;
                drop(st);
                unsafe {let _=ReleaseCapture();}
                render_state(hwnd,state_rc);
                return LRESULT(0);
            }
            if lparam.0 & (1<<30)!=0 {return LRESULT(0);}
            let mut need_render = false;
            let mut dispatch_act = None;
            {
                let mut st = state_rc.borrow_mut();
                if vk == 0x41 && ctrl {
                    select_all_items(&mut st);
                    need_render = true;
                } else if vk == 0x1B && !st.selected_paths.is_empty() {
                    st.selected_paths.clear();
                    st.selection_anchor = None;
                    need_render = true;
                } else if vk==0x74 {
                    dispatch_act=Some(AppAction::RefreshAll);
                } else if ctrl && vk==0x56 && matches!(st.data.active_tab_ref().map(|t|&t.source),Some(BoxSource::TextBox{..})){
                    dispatch_act=Some(AppAction::TextNotePaste{box_id:st.box_id.clone(),merge_single:shift});
                } else {
                    let paths:Vec<_>=selected_items_in_order(&st).into_iter().map(|it|it.path).collect();
                    let cmd=match (ctrl,vk) {
                        (true,0x43) if shift=>Some(ItemMenuCmd::CopyPath),
                        (true,0x43)=>Some(ItemMenuCmd::Copy),
                        (true,0x58)=>Some(ItemMenuCmd::Cut),
                        (true,0x56)=>Some(ItemMenuCmd::Paste),
                        (false,0x71) if paths.len()==1=>Some(ItemMenuCmd::Rename),
                        (false,0x2e)=>Some(ItemMenuCmd::DeleteToRecycleBin),
                        (false,0x0d)=>Some(ItemMenuCmd::Open),
                        _=>None
                    };
                    if let Some(cmd)=cmd.filter(|cmd| *cmd==ItemMenuCmd::Paste || !paths.is_empty()){
                        dispatch_act=Some(AppAction::ItemCommand{cmd,box_id:Some(st.box_id.clone()),paths});
                    }
                }
            }
            if let Some(act) = dispatch_act {
                let disp = state_rc.borrow().dispatcher.clone();
                disp.dispatch(act);
            }
            if need_render {
                render_state(hwnd, state_rc);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            {
                let mut st = state_rc.borrow_mut();
                let content_top = box_content_top(&st.data);
                let h = effective_height(&st.data, st.hover_expanded_temp);
                let view_h = (h - content_top - 6).max(1);
                let max_scroll = (st.content_height - view_h).max(0);
                let step = -(delta / 120) * 48;
                st.scroll_y = (st.scroll_y + step).clamp(0, max_scroll);
            }
            render_state(hwnd, state_rc);
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let mut files = Vec::new();
            // SAFETY: Queries dropped file list and always calls DragFinish.
            unsafe {
                let count = DragQueryFileW(hdrop, u32::MAX, None);
                for i in 0..count {
                    let needed = DragQueryFileW(hdrop, i, None);
                    if needed > 0 {
                        let mut buf = vec![0u16; needed as usize + 1];
                        let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                        if copied > 0 {
                            files.push(PathBuf::from(String::from_utf16_lossy(
                                &buf[..copied as usize],
                            )));
                        }
                    }
                }
                DragFinish(hdrop);
            }
            if !files.is_empty() {
                let (box_id, disp) = {
                    let st = state_rc.borrow();
                    (st.box_id.clone(), st.dispatcher.clone())
                };
                disp.dispatch(AppAction::DropFilesToBox { box_id, files });
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Builds and shows either the item context menu or the box management menu.
/// Note: borrows `state_rc` ONLY briefly to read snapshot metadata before calling `TrackPopupMenu`.
fn show_box_context_menu(
    hwnd: HWND,
    state_rc: &Rc<RefCell<BoxViewState>>,
    selected_items: Vec<DesktopItem>,
) {
    let (data, others, has_selection, has_items, show_text_box_entry, disp) = {
        let st = state_rc.borrow();
        (
            st.data.clone(),
            st.other_boxes.clone(),
            !st.selected_paths.is_empty(),
            st.layout_items.iter().any(|r| r.item.name != ".."),
            st.show_text_box_entry,
            st.dispatcher.clone(),
        )
    };

    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }

    if !selected_items.is_empty() {
        let count = selected_items.len();
        let multi = count > 1;
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            if multi {
                let info = HSTRING::from(format!("已选中 {count} 项"));
                let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(info.as_ptr()));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let open_lbl = HSTRING::from(format!("打开选中项 ({count})"));
                let _ = AppendMenuW(menu, MF_STRING, 1, PCWSTR(open_lbl.as_ptr()));
            } else {
                let _ = AppendMenuW(menu, MF_STRING, 1, w!("打开"));
                let _ = AppendMenuW(menu, MF_STRING, 2, w!("以管理员身份运行"));
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("打开文件所在位置"));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            if selected_items.iter().all(|it|!it.is_virtual){
                let _=AppendMenuW(menu,MF_STRING,9,w!("剪切\tCtrl+X"));
                let _=AppendMenuW(menu,MF_STRING,10,w!("复制\tCtrl+C"));
            }
            if crate::desktop::clipboard::available() && !matches!(data.active_tab_ref().map(|t|&t.source),Some(BoxSource::Recent)){
                let _=AppendMenuW(menu,MF_STRING,11,w!("粘贴\tCtrl+V"));
            }
            // Move selected item(s) to another organizer box submenu
            let mut move_targets: Vec<(usize, String)> = Vec::new();
            if !others.is_empty() {
                if let Ok(sub) = CreatePopupMenu() {
                    for (idx, (oid, otitle, _)) in others.iter().enumerate() {
                        let cmd_id = 100 + idx;
                        let wname = HSTRING::from(otitle.as_str());
                        let _ = AppendMenuW(sub, MF_STRING, cmd_id, PCWSTR(wname.as_ptr()));
                        move_targets.push((cmd_id, oid.clone()));
                    }
                    let move_lbl = if multi {
                        HSTRING::from(format!("移动 {count} 项到盒子"))
                    } else {
                        HSTRING::from("移动到盒子")
                    };
                    let _ = InsertMenuW(
                        menu,
                        u32::MAX,
                        MF_BYPOSITION | MF_POPUP,
                        sub.0 as usize,
                        PCWSTR(move_lbl.as_ptr()),
                    );
                }
            }

            let is_organizer = matches!(
                data.active_tab_ref().map(|t| &t.source),
                Some(BoxSource::Organizer { .. })
            );
            if is_organizer && !is_loose_layer(&data.id) {
                let out_lbl = if multi {
                    HSTRING::from(format!("移出盒子，保留原文件 ({count} 项)"))
                } else {
                    HSTRING::from("移出盒子，保留原文件")
                };
                let _ = AppendMenuW(menu, MF_STRING, 8, PCWSTR(out_lbl.as_ptr()));
            }

            if !multi && !selected_items[0].is_virtual {
                let _ = AppendMenuW(menu, MF_STRING, 4, w!("重命名\tF2"));
            }
            let copy_lbl = if multi {
                HSTRING::from(format!("复制完整路径 ({count})"))
            } else {
                HSTRING::from("复制完整路径")
            };
            let _ = AppendMenuW(menu, MF_STRING, 5, PCWSTR(copy_lbl.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let del_lbl = if multi {
                HSTRING::from(format!("删除到回收站 ({count} 项)"))
            } else {
                HSTRING::from("删除到回收站")
            };
            if !selected_items.iter().any(|item| item.is_virtual) {
                let _ = AppendMenuW(menu, MF_STRING, 6, PCWSTR(del_lbl.as_ptr()));
            }
            if !multi {
                let _ = AppendMenuW(menu, MF_STRING, 7, w!("属性"));
            }

            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);

            let id = cmd.0 as usize;
            if let Some((_, target_box_id)) = move_targets.into_iter().find(|(cid, _)| *cid == id) {
                disp.dispatch(AppAction::MoveItemsToBox {
                    item_names: selected_items
                        .into_iter()
                        .map(|it| it.path.to_string_lossy().into_owned())
                        .collect(),
                    target_box_id,
                });
                return;
            }
            let mapped = match id {
                1 => Some(ItemMenuCmd::Open),
                2 => Some(ItemMenuCmd::OpenAsAdmin),
                3 => Some(ItemMenuCmd::OpenInExplorer),
                4 => Some(ItemMenuCmd::Rename),
                5 => Some(ItemMenuCmd::CopyPath),
                6 => Some(ItemMenuCmd::DeleteToRecycleBin),
                7 => Some(ItemMenuCmd::Properties),
                8 => Some(ItemMenuCmd::MoveOutToDesktop),
                9 => Some(ItemMenuCmd::Cut),
                10 => Some(ItemMenuCmd::Copy),
                11 => Some(ItemMenuCmd::Paste),
                _ => None,
            };
            if let Some(c) = mapped {
                disp.dispatch(AppAction::ItemCommand {
                    cmd: c,
                    box_id: Some(data.id),
                    paths: selected_items.into_iter().map(|it| it.path).collect(),
                });
            }
        }
        return;
    }

    if is_loose_layer(&data.id) {
        return;
    }
    // Box management menu
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, 10, w!("整理桌面"));
        let _ = AppendMenuW(menu, MF_STRING, 11, w!("刷新当前盒子"));
        if crate::desktop::clipboard::available() && matches!(data.active_tab_ref().map(|t|&t.source),Some(BoxSource::Organizer{..}|BoxSource::MapFolder{..})) {
            let _=AppendMenuW(menu,MF_STRING,18,w!("粘贴\tCtrl+V"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 12, w!("创建盒子"));
        let _ = AppendMenuW(menu, MF_STRING, 13, w!("创建映射盒子..."));
        if show_text_box_entry {
            let _ = AppendMenuW(menu, MF_STRING, 17, w!("创建文本盒子"));
        }
        if matches!(
            data.active_tab_ref().map(|t| &t.source),
            Some(BoxSource::MapFolder { .. })
        ) {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 14, w!("在映射目录中新建文件夹"));
            let _ = AppendMenuW(menu, MF_STRING, 50, w!("返回上一目录"));
            let _ = AppendMenuW(menu, MF_STRING, 51, w!("前进到下一目录"));
            let _ = AppendMenuW(menu, MF_STRING, 52, w!("刷新映射目录"));
            let _ = AppendMenuW(menu, MF_STRING, 53, w!("更换映射文件夹..."));
        }
        if has_items || has_selection {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if has_items {
                let _ = AppendMenuW(menu, MF_STRING, 15, w!("全选本页内容 (Ctrl+A)"));
            }
            if has_selection {
                let _ = AppendMenuW(menu, MF_STRING, 16, w!("取消选择"));
            }
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        if let Ok(view_sub) = CreatePopupMenu() {
            let _ = AppendMenuW(view_sub, MF_STRING, 20, w!("大图标 (64 px)"));
            let _ = AppendMenuW(view_sub, MF_STRING, 21, w!("中等图标 (48 px)"));
            let _ = AppendMenuW(view_sub, MF_STRING, 22, w!("小图标 (32 px)"));
            let custom = HSTRING::from(match data.icon_size {
                IconSize::Pixels(_) => format!("自定义大小 ({} px)…", data.icon_size.pixel_size()),
                _ => "自定义大小…".to_string(),
            });
            let _ = AppendMenuW(view_sub, MF_STRING, 24, PCWSTR(custom.as_ptr()));
            let _ = AppendMenuW(view_sub, MF_STRING, 23, w!("列表视图"));
            let checked = match data.view_mode {
                ViewMode::List => 23,
                ViewMode::Icon => match data.icon_size {
                    IconSize::Large => 20,
                    IconSize::Medium => 21,
                    IconSize::Small => 22,
                    IconSize::Pixels(_) => 24,
                },
            };
            let _ = CheckMenuItem(view_sub, checked, MF_CHECKED.0);
            let _ = InsertMenuW(
                menu,
                u32::MAX,
                MF_BYPOSITION | MF_POPUP,
                view_sub.0 as usize,
                w!("查看方式"),
            );
        }

        if let Ok(sort_sub) = CreatePopupMenu() {
            let _ = AppendMenuW(sort_sub, MF_STRING, 30, w!("名称"));
            let _ = AppendMenuW(sort_sub, MF_STRING, 31, w!("大小"));
            let _ = AppendMenuW(sort_sub, MF_STRING, 32, w!("项目类型"));
            let _ = AppendMenuW(sort_sub, MF_STRING, 33, w!("修改日期"));
            let _ = AppendMenuW(sort_sub, MF_STRING, 35, w!("打开次数"));
            let _ = AppendMenuW(sort_sub, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(sort_sub, MF_STRING, 34, w!("按修改日期分组"));
            let sort_id = match data.sort_kind {
                SortKind::Name => 30,
                SortKind::Size => 31,
                SortKind::ItemType => 32,
                SortKind::ModifiedTime => 33,
                SortKind::OpenCount => 35,
            };
            let _ = CheckMenuItem(sort_sub, sort_id, MF_CHECKED.0);
            let _ = CheckMenuItem(
                sort_sub,
                34,
                if data.group_by_time {
                    MF_CHECKED.0
                } else {
                    MF_UNCHECKED.0
                },
            );
            let _ = InsertMenuW(
                menu,
                u32::MAX,
                MF_BYPOSITION | MF_POPUP,
                sort_sub.0 as usize,
                w!("排序与分组"),
            );
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 40, w!("重命名盒子..."));
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if data.locked {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            41,
            w!("锁定位置与大小"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if data.pinned_expanded {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            42,
            w!("固定为展开状态"),
        );

        let mut merge_targets: Vec<(usize, String)> = Vec::new();
        if !others.is_empty() {
            if let Ok(merge_sub) = CreatePopupMenu() {
                for (i, (oid, otitle, _)) in others.iter().enumerate() {
                    let cid = 200 + i;
                    let wname = HSTRING::from(otitle.as_str());
                    let _ = AppendMenuW(merge_sub, MF_STRING, cid, PCWSTR(wname.as_ptr()));
                    merge_targets.push((cid, oid.clone()));
                }
                let _ = InsertMenuW(
                    menu,
                    u32::MAX,
                    MF_BYPOSITION | MF_POPUP,
                    merge_sub.0 as usize,
                    w!("合并到组合盒子"),
                );
            }
        }
        if data.tabs.len() > 1 {
            let _ = AppendMenuW(menu, MF_STRING, 43, w!("脱离当前标签为独立盒子"));
            let _ = AppendMenuW(menu, MF_STRING, 44, w!("分离所有组合标签"));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 47, w!("当前盒子外观主题..."));
        let _ = AppendMenuW(menu, MF_STRING, 45, w!("设置中心..."));
        let _ = AppendMenuW(menu, MF_STRING, 46, w!("解散盒子"));

        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        let id = cmd.0 as usize;
        if let Some((_, target_id)) = merge_targets.into_iter().find(|(cid, _)| *cid == id) {
            disp.dispatch(AppAction::MergeBoxes {
                source_id: data.id,
                target_id,
            });
            return;
        }
        match id {
            10 => disp.dispatch(AppAction::OrganizeDesktop),
            11 => disp.dispatch(AppAction::RefreshAll),
            12 => disp.dispatch(AppAction::CreateOrganizerBox),
            13 => disp.dispatch(AppAction::CreateMapBox),
            14 => disp.dispatch(AppAction::NewFolderInBox { box_id: data.id }),
            17 => disp.dispatch(AppAction::CreateTextBox),
            18 => disp.dispatch(AppAction::ItemCommand{cmd:ItemMenuCmd::Paste,box_id:Some(data.id),paths:Vec::new()}),
            50 => disp.dispatch(AppAction::MapFolderBack { box_id: data.id }),
            51 => disp.dispatch(AppAction::MapFolderForward { box_id: data.id }),
            52 => disp.dispatch(AppAction::MapFolderReload { box_id: data.id }),
            53 => disp.dispatch(AppAction::MapFolderChangeDir { box_id: data.id }),
            15 => {
                select_all_items(&mut state_rc.borrow_mut());
                render_state(hwnd, state_rc);
            }
            16 => {
                {
                    let mut st = state_rc.borrow_mut();
                    st.selected_paths.clear();
                    st.selection_anchor = None;
                }
                render_state(hwnd, state_rc);
            }
            20..=22 => disp.dispatch(AppAction::SetIconSize {
                box_id: data.id,
                size: match id {
                    20 => IconSize::Large,
                    21 => IconSize::Medium,
                    _ => IconSize::Small,
                },
            }),
            24 => disp.dispatch(AppAction::PromptIconSize { box_id: data.id }),
            23 => disp.dispatch(AppAction::SetViewMode {
                box_id: data.id,
                mode: ViewMode::List,
            }),
            30 => disp.dispatch(AppAction::SetSort {
                box_id: data.id,
                kind: SortKind::Name,
                asc: if data.sort_kind == SortKind::Name {
                    !data.sort_asc
                } else {
                    true
                },
            }),
            31 => disp.dispatch(AppAction::SetSort {
                box_id: data.id,
                kind: SortKind::Size,
                asc: if data.sort_kind == SortKind::Size {
                    !data.sort_asc
                } else {
                    true
                },
            }),
            32 => disp.dispatch(AppAction::SetSort {
                box_id: data.id,
                kind: SortKind::ItemType,
                asc: if data.sort_kind == SortKind::ItemType {
                    !data.sort_asc
                } else {
                    true
                },
            }),
            33 => disp.dispatch(AppAction::SetSort {
                box_id: data.id,
                kind: SortKind::ModifiedTime,
                asc: if data.sort_kind == SortKind::ModifiedTime {
                    !data.sort_asc
                } else {
                    false
                },
            }),
            34 => disp.dispatch(AppAction::ToggleGroupByTime { box_id: data.id }),
            35 => disp.dispatch(AppAction::SetSort {
                box_id: data.id,
                kind: SortKind::OpenCount,
                asc: if data.sort_kind == SortKind::OpenCount {
                    !data.sort_asc
                } else {
                    false
                },
            }),
            40 => disp.dispatch(AppAction::RenameBox { box_id: data.id }),
            41 => disp.dispatch(AppAction::ToggleLock { box_id: data.id }),
            42 => disp.dispatch(AppAction::TogglePinExpand { box_id: data.id }),
            43 => disp.dispatch(AppAction::DetachTab {
                box_id: data.id,
                tab_idx: data.active_tab,
            }),
            44 => disp.dispatch(AppAction::SeparateAllTabs { box_id: data.id }),
            45 => disp.dispatch(AppAction::OpenSettings { tab: 2 }),
            46 => disp.dispatch(AppAction::DisbandBox { box_id: data.id }),
            47 => disp.dispatch(AppAction::OpenBoxThemeSettings { box_id: data.id }),
            _ => {}
        }
    }
}

fn show_text_box_context_menu(
    hwnd: HWND,
    state_rc: &Rc<RefCell<BoxViewState>>,
    hit_note_id: Option<String>,
) {
    let (data, disp, hit_note) = {
        let st = state_rc.borrow();
        let note = hit_note_id.as_deref().and_then(|nid| {
            if let Some(BoxSource::TextBox { items }) = st.data.active_tab_ref().map(|t| &t.source)
            {
                items.iter().find(|n| n.id == nid).cloned()
            } else {
                None
            }
        });
        (st.data.clone(), st.dispatcher.clone(), note)
    };

    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }

    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("新建文本..."));
        if let Some(ref note) = hit_note {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 2, w!("重命名 / 编辑(&M)..."));
            if note.strikethrough {
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("移除删除线"));
            } else {
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("添加删除线"));
            }
            let _ = AppendMenuW(menu, MF_STRING, 4, w!("设置提醒时间..."));
            if note.remind_at.is_some() {
                let _ = AppendMenuW(menu, MF_STRING, 5, w!("取消提醒"));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 6, w!("复制(&C)"));
            let _ = AppendMenuW(menu, MF_STRING, 9, w!("删除(&D)"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 7, w!("粘贴(&P)（按行拆条）"));
        let _ = AppendMenuW(menu, MF_STRING, 8, w!("粘贴为单条(&M)"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 40, w!("重命名盒子..."));
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if data.locked {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            41,
            w!("锁定位置与大小"),
        );
        let _ = AppendMenuW(menu, MF_STRING, 47, w!("当前盒子外观主题..."));
        let _ = AppendMenuW(menu, MF_STRING, 45, w!("设置中心..."));
        let _ = AppendMenuW(menu, MF_STRING, 46, w!("解散文本盒子"));

        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        let id = cmd.0 as usize;
        match id {
            1 => disp.dispatch(AppAction::TextNoteAdd { box_id: data.id }),
            2 => {
                if let Some(n) = hit_note {
                    disp.dispatch(AppAction::TextNoteEdit {
                        box_id: data.id,
                        note_id: n.id,
                    });
                }
            }
            3 => {
                if let Some(n) = hit_note {
                    disp.dispatch(AppAction::TextNoteToggleStrike {
                        box_id: data.id,
                        note_id: n.id,
                    });
                }
            }
            4 => {
                if let Some(n) = hit_note {
                    disp.dispatch(AppAction::TextNotePromptReminder {
                        box_id: data.id,
                        note_id: n.id,
                    });
                }
            }
            5 => {
                if let Some(n) = hit_note {
                    disp.dispatch(AppAction::TextNoteSetReminder {
                        box_id: data.id,
                        note_id: n.id,
                        remind_at: None,
                        repeat: TextRepeat::Once,
                    });
                }
            }
            6 => {
                if let Some(n) = hit_note {
                    disp.dispatch(AppAction::TextNoteCopy {
                        box_id: data.id,
                        note_id: n.id,
                    });
                }
            }
            7 => disp.dispatch(AppAction::TextNotePaste {
                box_id: data.id,
                merge_single: false,
            }),
            8 => disp.dispatch(AppAction::TextNotePaste {
                box_id: data.id,
                merge_single: true,
            }),
            9 => {
                if let Some(n) = hit_note {
                    disp.dispatch(AppAction::TextNoteDelete {
                        box_id: data.id,
                        note_id: n.id,
                    });
                }
            }
            40 => disp.dispatch(AppAction::RenameBox { box_id: data.id }),
            41 => disp.dispatch(AppAction::ToggleLock { box_id: data.id }),
            45 => disp.dispatch(AppAction::OpenSettings { tab: 2 }),
            46 => disp.dispatch(AppAction::DisbandBox { box_id: data.id }),
            47 => disp.dispatch(AppAction::OpenBoxThemeSettings { box_id: data.id }),
            _ => {}
        }
    }
}
