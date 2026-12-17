use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, GetStockObject, SetBkMode, SetTextColor,
    DEFAULT_GUI_FONT, HBRUSH, HDC, HFONT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, TBM_SETPOS,
    TBM_SETRANGE, TRACKBAR_CLASSW,
};
use windows::Win32::UI::WindowsAndMessaging::WM_USER;

const TBM_GETPOS: u32 = WM_USER;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, IsWindow, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX,
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, GWLP_USERDATA, HMENU,
    LBS_NOTIFY, LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, SW_HIDE, SW_SHOW,
    WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_HSCROLL,
    WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME,
    WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::config::{AppConfig, BoxTheme, CategoryRule, LayoutEntry};
use crate::desktop::shell::open_file_dialog;
use crate::logging;
use crate::ui::actions::{ActionDispatcher, AppAction};

const ID_NAV_LIST: usize = 4000;
const ID_BTN_APPLY: usize = 4001;
const ID_BTN_CLOSE: usize = 4002;

// General tab
const ID_CB_BOOT: usize = 4101;
const ID_CB_AUTO_EXPAND: usize = 4102;
const ID_CB_AUTO_TAB: usize = 4103;
const ID_CB_INTERNAL_FOLDER: usize = 4104;
const ID_CB_DCLICK_HIDE: usize = 4105;
const ID_CB_SHOW_BOXES: usize = 4106;
const ID_CB_FORCE_SHOW_ICONS: usize = 4107;

// Rules tab
const ID_CB_ORG_REARRANGE: usize = 4201;
const ID_CB_ORG_HIDDEN: usize = 4202;
const ID_CB_ORG_STARTUP: usize = 4203;
const ID_CB_ORG_REALTIME: usize = 4204;
const ID_LB_RULES: usize = 4205;
const ID_ED_RULE_TITLE: usize = 4206;
const ID_ED_RULE_KW: usize = 4207;
const ID_ED_RULE_EXTS: usize = 4208;
const ID_CB_RULE_EN: usize = 4209;
const ID_BTN_RULE_SAVE_ONE: usize = 4210;
const ID_BTN_RULE_ADD: usize = 4211;
const ID_BTN_RULE_DEL: usize = 4212;
const ID_BTN_RULE_UP: usize = 4213;
const ID_BTN_RULE_DOWN: usize = 4214;
const ID_BTN_RULE_RESET: usize = 4215;
const ID_BTN_RULE_IMPORT_LEGACY: usize = 4216;
const ID_BTN_CLEAR_PINNED: usize = 4217;
const ID_CB_ORG_RENAME: usize = 4218;
const ID_CB_ORG_FOLDER_LNK: usize = 4219;
const ID_BTN_RULE_EXPORT: usize = 4220;
const ID_BTN_RULE_IMPORT: usize = 4221;

// Box theme tab
const ID_SL_BOX_ALPHA: usize = 4301;
const ID_ED_BOX_COLOR: usize = 4302;
const ID_CB_HOVER_FULL: usize = 4303;
const ID_CB_BORDER: usize = 4304;
const ID_CB_ROUND: usize = 4305;
const ID_CB_CAPTION: usize = 4306;
const ID_ED_BK_IMAGE: usize = 4307;
const ID_BTN_BK_BROWSE: usize = 4308;
const ID_BTN_THEME_RESET: usize = 4309;
const ID_ED_CORNER_RADIUS: usize = 4310;
const ID_CB_TITLE_ALIGNED: usize = 4311;
const ID_CB_SHOW_FOLDER_ICON: usize = 4312;
const ID_CB_SEL_LIGHT: usize = 4313;

// Icon theme tab
const ID_ED_ICON_FONT_SZ: usize = 4401;
const ID_CB_LNK_ARROW: usize = 4402;
const ID_CB_ONLY_ICON: usize = 4403;
const ID_ED_ICON_SPACING_X: usize = 4404;
const ID_ED_ICON_SPACING_Y: usize = 4405;

// Layout tab
const ID_BTN_EXPORT: usize = 4501;
const ID_BTN_IMPORT: usize = 4502;
const ID_CB_DAILY_BACKUP: usize = 4503;
const ID_LB_LAYOUTS: usize = 4504;
const ID_BTN_BACKUP_NOW: usize = 4505;
const ID_BTN_LAYOUT_APPLY: usize = 4506;
const ID_BTN_LAYOUT_DEL: usize = 4507;
const ID_BTN_COODESK_FILE: usize = 4508;
const ID_ED_BACKUP_DAYS: usize = 4509;

// QuickBox tab
const ID_CB_QUICK_EN: usize = 4601;
const ID_CB_QUICK_DALT: usize = 4602;
const ID_CB_QUICK_TOP: usize = 4603;
const ID_CB_QUICK_FOCUS: usize = 4604;
const ID_ED_QUICK_HOTKEY: usize = 4605;
const ID_CB_QUICK_BLUR: usize = 4606;

// Advanced & About tab
const ID_CB_ANIM: usize = 4701;
const ID_CB_DISPLAY_CHG: usize = 4702;
const ID_BTN_OPEN_LOGS: usize = 4703;
const ID_ED_PEEK_HOTKEY: usize = 4704;
const ID_ED_ORG_HOTKEY: usize = 4705;
const ID_CB_BOX_BLUR: usize = 4706;
const ID_SL_BLUR_DEGREE: usize = 4707;
const ID_CB_SHOW_TEXT_BOX: usize = 4708;
const ID_CB_HARDWARE_ACCELERATION: usize = 4709;

const LBN_SELCHANGE: u32 = 1;
const BST_CHECKED_VAL: usize = 1;

pub struct SettingsWindow {
    hwnd: HWND,
    state: Rc<RefCell<SettingsState>>,
}

struct SettingsState {
    cfg: AppConfig,
    layouts: Vec<LayoutEntry>,
    active_tab: usize,
    tab_controls: [Vec<HWND>; 7],
    nav_hwnd: HWND,
    font: HFONT,
    bg_brush: HBRUSH,
    dispatcher: ActionDispatcher,
    selected_rule: Option<usize>,
}

impl SettingsWindow {
    pub fn register_class() {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
            };
            let _ = InitCommonControlsEx(&icc);

            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(settings_wndproc),
                hInstance: hinst.into(),
                hbrBackground: CreateSolidBrush(COLORREF(0x00F9_F7F5)),
                lpszClassName: w!("RustCoodeskSettingsWnd"),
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

    pub fn open_or_focus(
        existing: &mut Option<SettingsWindow>,
        cfg: &AppConfig,
        tab: usize,
        dispatcher: ActionDispatcher,
    ) {
        if let Some(ref win) = existing {
            if unsafe { IsWindow(win.hwnd).as_bool() } {
                win.refresh(cfg, tab);
                unsafe {
                    let _ = ShowWindow(win.hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(win.hwnd);
                }
                return;
            }
        }
        if let Some(win) = Self::create(cfg.clone(), tab, dispatcher) {
            *existing = Some(win);
        }
    }

    pub fn create(
        cfg: AppConfig,
        initial_tab: usize,
        dispatcher: ActionDispatcher,
    ) -> Option<Self> {
        let layouts = cfg.list_layouts().unwrap_or_default();
        let font = unsafe {
            CreateFontW(
                -14,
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
        let bg_brush = unsafe { CreateSolidBrush(COLORREF(0x00F9_F7F5)) };

        let state = Rc::new(RefCell::new(SettingsState {
            cfg,
            layouts,
            active_tab: initial_tab.min(6),
            tab_controls: Default::default(),
            nav_hwnd: HWND::default(),
            font,
            bg_brush,
            dispatcher,
            selected_rule: Some(0),
        }));

        let raw = Rc::into_raw(Rc::clone(&state));
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_DLGMODALFRAME,
                w!("RustCoodeskSettingsWnd"),
                w!("设置中心 - RustCoodesk"),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN | WS_VISIBLE,
                220,
                140,
                740,
                540,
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

        build_ui(hwnd, &state);
        sync_controls_from_cfg(hwnd, &state);
        switch_tab(&state, initial_tab.min(6));
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }

        Some(Self { hwnd, state })
    }

    pub fn refresh(&self, cfg: &AppConfig, tab: usize) {
        {
            let mut st = self.state.borrow_mut();
            st.cfg = cfg.clone();
            st.layouts = cfg.list_layouts().unwrap_or_default();
        }
        sync_controls_from_cfg(self.hwnd, &self.state);
        switch_tab(&self.state, tab.min(6));
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() && unsafe { IsWindow(self.hwnd).as_bool() } {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn ctrl_hwnd(parent: HWND, id: usize) -> HWND {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetDlgItem(parent, id as i32).unwrap_or_default()
    }
}

#[allow(clippy::too_many_arguments)]
fn make_ctrl(
    parent: HWND,
    cls: PCWSTR,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> HWND {
    let wtext = HSTRING::from(text);
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            Default::default(),
            cls,
            PCWSTR(wtext.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
            x,
            y,
            w,
            h,
            parent,
            HMENU(id as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        let use_f = if !font.0.is_null() {
            font
        } else {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        };
        let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(use_f.0 as usize), LPARAM(1));
        hwnd
    }
}

fn build_ui(hwnd: HWND, state_rc: &Rc<RefCell<SettingsState>>) {
    let font = state_rc.borrow().font;

    // Left navigation list
    let nav = make_ctrl(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_BORDER.0 | (LBS_NOTIFY as u32) | WS_TABSTOP.0,
        16,
        16,
        148,
        420,
        ID_NAV_LIST,
        font,
    );
    for label in [
        "常规设置",
        "整理规则",
        "盒子主题",
        "图标主题",
        "布局备份",
        "精灵盒子",
        "高级与关于",
    ] {
        let wl = HSTRING::from(label);
        unsafe {
            let _ = SendMessageW(nav, LB_ADDSTRING, WPARAM(0), LPARAM(wl.as_ptr() as isize));
        }
    }
    state_rc.borrow_mut().nav_hwnd = nav;

    // Bottom global action buttons
    make_ctrl(
        hwnd,
        w!("BUTTON"),
        "保存并应用",
        BS_DEFPUSHBUTTON as u32 | WS_TABSTOP.0,
        516,
        456,
        100,
        32,
        ID_BTN_APPLY,
        font,
    );
    make_ctrl(
        hwnd,
        w!("BUTTON"),
        "关闭",
        BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
        626,
        456,
        84,
        32,
        ID_BTN_CLOSE,
        font,
    );

    let px = 184;
    let mut tabs: [Vec<HWND>; 7] = Default::default();

    // Tab 0: General
    tabs[0].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "常规设置",
        0,
        px,
        20,
        400,
        22,
        0,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "开机自动启动 RustCoodesk",
        BS_AUTOCHECKBOX as u32,
        px,
        56,
        360,
        24,
        ID_CB_BOOT,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "鼠标移动到标题栏自动展开盒子",
        BS_AUTOCHECKBOX as u32,
        px,
        90,
        380,
        24,
        ID_CB_AUTO_EXPAND,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "鼠标移动到标签时自动切换标签",
        BS_AUTOCHECKBOX as u32,
        px,
        124,
        380,
        24,
        ID_CB_AUTO_TAB,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "在映射盒子中双击文件夹查看内部文件",
        BS_AUTOCHECKBOX as u32,
        px,
        158,
        420,
        24,
        ID_CB_INTERNAL_FOLDER,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "双击桌面空白处隐藏 / 显示桌面图标",
        BS_AUTOCHECKBOX as u32,
        px,
        192,
        420,
        24,
        ID_CB_DCLICK_HIDE,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "显示桌面收纳盒子",
        BS_AUTOCHECKBOX as u32,
        px,
        226,
        320,
        24,
        ID_CB_SHOW_BOXES,
        font,
    ));
    tabs[0].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "启动时强制显示桌面图标",
        BS_AUTOCHECKBOX as u32,
        px,
        260,
        360,
        24,
        ID_CB_FORCE_SHOW_ICONS,
        font,
    ));

    // Tab 1: Rules
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "整理完成后自动重排图标",
        BS_AUTOCHECKBOX as u32,
        px,
        20,
        240,
        24,
        ID_CB_ORG_REARRANGE,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "整理隐藏文件",
        BS_AUTOCHECKBOX as u32,
        px + 250,
        20,
        200,
        24,
        ID_CB_ORG_HIDDEN,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "程序启动时自动整理",
        BS_AUTOCHECKBOX as u32,
        px,
        50,
        240,
        24,
        ID_CB_ORG_STARTUP,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "新增文件实时自动整理",
        BS_AUTOCHECKBOX as u32,
        px + 250,
        50,
        240,
        24,
        ID_CB_ORG_REALTIME,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "文件重命名时重新整理",
        BS_AUTOCHECKBOX as u32,
        px,
        78,
        240,
        24,
        ID_CB_ORG_RENAME,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "将文件夹快捷方式视为文件夹",
        BS_AUTOCHECKBOX as u32,
        px + 250,
        78,
        260,
        24,
        ID_CB_ORG_FOLDER_LNK,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_BORDER.0 | (LBS_NOTIFY as u32) | WS_VSCROLL.0,
        px,
        108,
        520,
        122,
        ID_LB_RULES,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "标题:",
        0,
        px,
        242,
        46,
        22,
        0,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 50,
        238,
        120,
        26,
        ID_ED_RULE_TITLE,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "文件名:",
        0,
        px + 180,
        242,
        54,
        22,
        0,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 236,
        238,
        130,
        26,
        ID_ED_RULE_KW,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "启用",
        BS_AUTOCHECKBOX as u32,
        px + 382,
        238,
        70,
        24,
        ID_CB_RULE_EN,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "后缀:",
        0,
        px,
        276,
        46,
        22,
        0,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 50,
        272,
        360,
        26,
        ID_ED_RULE_EXTS,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "更新规则",
        BS_PUSHBUTTON as u32,
        px + 420,
        272,
        98,
        26,
        ID_BTN_RULE_SAVE_ONE,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "添加",
        BS_PUSHBUTTON as u32,
        px,
        314,
        72,
        28,
        ID_BTN_RULE_ADD,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "删除",
        BS_PUSHBUTTON as u32,
        px + 80,
        314,
        72,
        28,
        ID_BTN_RULE_DEL,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "上移",
        BS_PUSHBUTTON as u32,
        px + 160,
        314,
        72,
        28,
        ID_BTN_RULE_UP,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "下移",
        BS_PUSHBUTTON as u32,
        px + 240,
        314,
        72,
        28,
        ID_BTN_RULE_DOWN,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "恢复默认",
        BS_PUSHBUTTON as u32,
        px + 320,
        314,
        88,
        28,
        ID_BTN_RULE_RESET,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "导入旧版规则",
        BS_PUSHBUTTON as u32,
        px + 416,
        314,
        104,
        28,
        ID_BTN_RULE_IMPORT_LEGACY,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "已显式移出到桌面的图标不会再被自动收回盒子：",
        0,
        px,
        360,
        326,
        22,
        0,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "清空留桌白名单 (0项)",
        BS_PUSHBUTTON as u32,
        px + 332,
        356,
        188,
        28,
        ID_BTN_CLEAR_PINNED,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "导出规则...",
        BS_PUSHBUTTON as u32,
        px,
        392,
        110,
        28,
        ID_BTN_RULE_EXPORT,
        font,
    ));
    tabs[1].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "导入规则...",
        BS_PUSHBUTTON as u32,
        px + 120,
        392,
        110,
        28,
        ID_BTN_RULE_IMPORT,
        font,
    ));

    // Tab 2: Box Theme
    tabs[2].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "盒子透明度 (0~100):",
        0,
        px,
        24,
        160,
        22,
        0,
        font,
    ));
    let sl = make_ctrl(
        hwnd,
        TRACKBAR_CLASSW,
        "",
        0,
        px + 165,
        20,
        240,
        30,
        ID_SL_BOX_ALPHA,
        font,
    );
    unsafe {
        let _ = SendMessageW(sl, TBM_SETRANGE, WPARAM(1), LPARAM((100 << 16) as isize));
    }
    tabs[2].push(sl);
    tabs[2].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "背景色 (RRGGBB):",
        0,
        px,
        68,
        160,
        22,
        0,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 165,
        64,
        110,
        26,
        ID_ED_BOX_COLOR,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "恢复默认主题",
        BS_PUSHBUTTON as u32,
        px + 290,
        64,
        118,
        26,
        ID_BTN_THEME_RESET,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "鼠标悬停时完全可见",
        BS_AUTOCHECKBOX as u32,
        px,
        108,
        300,
        24,
        ID_CB_HOVER_FULL,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "显示盒子边框",
        BS_AUTOCHECKBOX as u32,
        px,
        142,
        200,
        24,
        ID_CB_BORDER,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "盒子圆角显示",
        BS_AUTOCHECKBOX as u32,
        px + 210,
        142,
        130,
        24,
        ID_CB_ROUND,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "圆角(px):",
        0,
        px + 346,
        145,
        64,
        22,
        0,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 412,
        142,
        54,
        24,
        ID_ED_CORNER_RADIUS,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "显示盒子标题",
        BS_AUTOCHECKBOX as u32,
        px,
        176,
        160,
        24,
        ID_CB_CAPTION,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "盒子标题与标签保持一致",
        BS_AUTOCHECKBOX as u32,
        px + 180,
        176,
        240,
        24,
        ID_CB_TITLE_ALIGNED,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "映射盒子标题栏显示文件夹图标",
        BS_AUTOCHECKBOX as u32,
        px,
        210,
        240,
        24,
        ID_CB_SHOW_FOLDER_ICON,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "鼠标选中区域用浅色背景",
        BS_AUTOCHECKBOX as u32,
        px + 250,
        210,
        230,
        24,
        ID_CB_SEL_LIGHT,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "背景图片:",
        0,
        px,
        252,
        80,
        22,
        0,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 84,
        248,
        330,
        26,
        ID_ED_BK_IMAGE,
        font,
    ));
    tabs[2].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "浏览...",
        BS_PUSHBUTTON as u32,
        px + 424,
        248,
        80,
        26,
        ID_BTN_BK_BROWSE,
        font,
    ));

    // Tab 3: Icon Theme
    tabs[3].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "图标文字字号 (px):",
        0,
        px,
        26,
        150,
        22,
        0,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 156,
        22,
        70,
        26,
        ID_ED_ICON_FONT_SZ,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "显示快捷方式小箭头",
        BS_AUTOCHECKBOX as u32,
        px,
        68,
        260,
        24,
        ID_CB_LNK_ARROW,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "仅显示图标（隐藏文字标签）",
        BS_AUTOCHECKBOX as u32,
        px,
        102,
        320,
        24,
        ID_CB_ONLY_ICON,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "图标横向间距 (px):",
        0,
        px,
        144,
        150,
        22,
        0,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 156,
        140,
        70,
        26,
        ID_ED_ICON_SPACING_X,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "图标纵向间距 (px):",
        0,
        px + 250,
        144,
        150,
        22,
        0,
        font,
    ));
    tabs[3].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 406,
        140,
        70,
        26,
        ID_ED_ICON_SPACING_Y,
        font,
    ));

    // Tab 4: Layout Backup
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "导出配置...",
        BS_PUSHBUTTON as u32,
        px,
        20,
        110,
        28,
        ID_BTN_EXPORT,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "导入配置...",
        BS_PUSHBUTTON as u32,
        px + 122,
        20,
        110,
        28,
        ID_BTN_IMPORT,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "还原 Coodesker 备份文件...",
        BS_PUSHBUTTON as u32,
        px + 244,
        20,
        200,
        28,
        ID_BTN_COODESK_FILE,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "每天自动备份布局，最多保留",
        BS_AUTOCHECKBOX as u32,
        px,
        60,
        220,
        24,
        ID_CB_DAILY_BACKUP,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 224,
        60,
        46,
        24,
        ID_ED_BACKUP_DAYS,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "天",
        0,
        px + 276,
        63,
        30,
        22,
        0,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_BORDER.0 | (LBS_NOTIFY as u32) | WS_VSCROLL.0,
        px,
        96,
        510,
        230,
        ID_LB_LAYOUTS,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "立即备份",
        BS_PUSHBUTTON as u32,
        px,
        340,
        100,
        28,
        ID_BTN_BACKUP_NOW,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "应用选中布局",
        BS_PUSHBUTTON as u32,
        px + 112,
        340,
        120,
        28,
        ID_BTN_LAYOUT_APPLY,
        font,
    ));
    tabs[4].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "删除备份",
        BS_PUSHBUTTON as u32,
        px + 244,
        340,
        100,
        28,
        ID_BTN_LAYOUT_DEL,
        font,
    ));

    // Tab 5: QuickBox
    tabs[5].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "开启精灵盒子（快速搜索与启动）",
        BS_AUTOCHECKBOX as u32,
        px,
        24,
        360,
        24,
        ID_CB_QUICK_EN,
        font,
    ));
    tabs[5].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "双击 Alt 键显示或隐藏精灵盒子",
        BS_AUTOCHECKBOX as u32,
        px,
        60,
        360,
        24,
        ID_CB_QUICK_DALT,
        font,
    ));
    tabs[5].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "精灵盒子始终显示在最顶层",
        BS_AUTOCHECKBOX as u32,
        px,
        96,
        360,
        24,
        ID_CB_QUICK_TOP,
        font,
    ));
    tabs[5].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "失去焦点时自动隐藏精灵盒子",
        BS_AUTOCHECKBOX as u32,
        px,
        132,
        360,
        24,
        ID_CB_QUICK_FOCUS,
        font,
    ));
    tabs[5].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "开启毛玻璃背景效果",
        BS_AUTOCHECKBOX as u32,
        px,
        166,
        320,
        24,
        ID_CB_QUICK_BLUR,
        font,
    ));
    tabs[5].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "全局快捷键 (如 Alt+Space):",
        0,
        px,
        208,
        180,
        22,
        0,
        font,
    ));
    tabs[5].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 186,
        204,
        160,
        26,
        ID_ED_QUICK_HOTKEY,
        font,
    ));

    // Tab 6: Advanced & About
    tabs[6].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "置顶桌面快捷键:",
        0,
        px,
        24,
        126,
        22,
        0,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 130,
        20,
        120,
        26,
        ID_ED_PEEK_HOTKEY,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "整理桌面快捷键:",
        0,
        px + 266,
        24,
        126,
        22,
        0,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("EDIT"),
        "",
        WS_BORDER.0 | ES_AUTOHSCROLL as u32,
        px + 396,
        20,
        120,
        26,
        ID_ED_ORG_HOTKEY,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "开启盒子毛玻璃背景效果",
        BS_AUTOCHECKBOX as u32,
        px,
        58,
        220,
        24,
        ID_CB_BOX_BLUR,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "模糊度:",
        0,
        px + 230,
        61,
        56,
        22,
        0,
        font,
    ));
    let sl_blur = make_ctrl(
        hwnd,
        TRACKBAR_CLASSW,
        "",
        0,
        px + 290,
        56,
        190,
        28,
        ID_SL_BLUR_DEGREE,
        font,
    );
    unsafe {
        let _ = SendMessageW(
            sl_blur,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM((100 << 16) as isize),
        );
    }
    tabs[6].push(sl_blur);
    tabs[6].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "开启盒子动画与平滑过渡",
        BS_AUTOCHECKBOX as u32,
        px,
        94,
        240,
        24,
        ID_CB_ANIM,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "显示文本盒子菜单入口",
        BS_AUTOCHECKBOX as u32,
        px + 250,
        94,
        240,
        24,
        ID_CB_SHOW_TEXT_BOX,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "分辨率变化时自动重排盒子避免越界",
        BS_AUTOCHECKBOX as u32,
        px,
        128,
        248,
        24,
        ID_CB_DISPLAY_CHG,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "桌面硬件加速 (Direct2D)",
        BS_AUTOCHECKBOX as u32,
        px + 250,
        128,
        255,
        24,
        ID_CB_HARDWARE_ACCELERATION,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        "RustCoodesk v0.2.0 (对标 Coodesker 2.2.2.6) - 纯 Rust 原生 Win32 重写版\n支持文本待办与定时提醒、映射前进/后退导航、打开次数排序、毛玻璃主题与自定义热键。",
        0,
        px,
        166,
        516,
        52,
        0,
        font,
    ));
    tabs[6].push(make_ctrl(
        hwnd,
        w!("BUTTON"),
        "打开运行日志目录",
        BS_PUSHBUTTON as u32,
        px,
        226,
        150,
        30,
        ID_BTN_OPEN_LOGS,
        font,
    ));
    let log_dir_str = format!("日志路径: {}", logging::log_dir().display());
    tabs[6].push(make_ctrl(
        hwnd,
        w!("STATIC"),
        &log_dir_str,
        0,
        px,
        266,
        510,
        36,
        0,
        font,
    ));

    state_rc.borrow_mut().tab_controls = tabs;
}

fn switch_tab(state_rc: &Rc<RefCell<SettingsState>>, tab: usize) {
    let nav = {
        let mut st = state_rc.borrow_mut();
        st.active_tab = tab;
        for (i, ctrls) in st.tab_controls.iter().enumerate() {
            let cmd = if i == tab { SW_SHOW } else { SW_HIDE };
            for &h in ctrls {
                unsafe {
                    let _ = ShowWindow(h, cmd);
                }
            }
        }
        st.nav_hwnd
    };
    unsafe {
        let _ = SendMessageW(nav, LB_SETCURSEL, WPARAM(tab), LPARAM(0));
    }
}

fn set_check(hwnd: HWND, id: usize, checked: bool) {
    let h = ctrl_hwnd(hwnd, id);
    unsafe {
        let _ = SendMessageW(
            h,
            BM_SETCHECK,
            WPARAM(if checked { BST_CHECKED_VAL } else { 0 }),
            LPARAM(0),
        );
    }
}

fn get_check(hwnd: HWND, id: usize) -> bool {
    let h = ctrl_hwnd(hwnd, id);
    unsafe { SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize == BST_CHECKED_VAL }
}

fn set_text(hwnd: HWND, id: usize, text: &str) {
    let h = ctrl_hwnd(hwnd, id);
    let wt = HSTRING::from(text);
    unsafe {
        let _ = SetWindowTextW(h, PCWSTR(wt.as_ptr()));
    }
}

fn get_text(hwnd: HWND, id: usize) -> String {
    let h = ctrl_hwnd(hwnd, id);
    unsafe {
        let len = GetWindowTextLengthW(h) as usize;
        let mut buf = vec![0u16; len + 1];
        let copied = GetWindowTextW(h, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..copied])
    }
}

fn sync_controls_from_cfg(hwnd: HWND, state_rc: &Rc<RefCell<SettingsState>>) {
    let (cfg, layouts, sel_rule) = {
        let st = state_rc.borrow();
        (st.cfg.clone(), st.layouts.clone(), st.selected_rule)
    };

    set_check(hwnd, ID_CB_BOOT, cfg.general.auto_start);
    set_check(hwnd, ID_CB_AUTO_EXPAND, cfg.general.auto_expand_on_hover);
    set_check(hwnd, ID_CB_AUTO_TAB, cfg.general.auto_switch_tab_on_hover);
    set_check(
        hwnd,
        ID_CB_INTERNAL_FOLDER,
        cfg.general.open_internal_folder_in_mapbox,
    );
    set_check(hwnd, ID_CB_DCLICK_HIDE, cfg.general.double_click_hide_icons);
    set_check(hwnd, ID_CB_SHOW_BOXES, cfg.general.show_boxes);
    set_check(
        hwnd,
        ID_CB_FORCE_SHOW_ICONS,
        cfg.general.force_show_desktop_icons_on_startup,
    );

    set_check(
        hwnd,
        ID_CB_ORG_REARRANGE,
        cfg.organize.rearrange_after_organize,
    );
    set_check(hwnd, ID_CB_ORG_HIDDEN, cfg.organize.organize_hidden_files);
    set_check(
        hwnd,
        ID_CB_ORG_STARTUP,
        cfg.organize.auto_arrange_on_startup,
    );
    set_check(hwnd, ID_CB_ORG_REALTIME, cfg.organize.realtime_arrange);
    set_check(hwnd, ID_CB_ORG_RENAME, cfg.organize.reorganize_on_rename);
    set_check(
        hwnd,
        ID_CB_ORG_FOLDER_LNK,
        cfg.organize.treat_folder_link_as_folder,
    );

    refresh_rules_listbox(hwnd, &cfg.categories, sel_rule);
    set_text(
        hwnd,
        ID_BTN_CLEAR_PINNED,
        &format!("清空留桌白名单 ({}项)", cfg.desktop_pinned_items.len()),
    );

    unsafe {
        let sl = ctrl_hwnd(hwnd, ID_SL_BOX_ALPHA);
        let _ = SendMessageW(
            sl,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(cfg.theme.box_alpha as isize),
        );
    }
    set_text(
        hwnd,
        ID_ED_BOX_COLOR,
        &format!("{:06X}", cfg.theme.box_color & 0x00FF_FFFF),
    );
    set_check(hwnd, ID_CB_HOVER_FULL, cfg.theme.hover_full_visible);
    set_check(hwnd, ID_CB_BORDER, cfg.theme.show_border);
    set_check(hwnd, ID_CB_ROUND, cfg.theme.round_corner);
    set_text(
        hwnd,
        ID_ED_CORNER_RADIUS,
        &cfg.theme.corner_radius.to_string(),
    );
    set_check(hwnd, ID_CB_CAPTION, cfg.theme.show_caption);
    set_check(
        hwnd,
        ID_CB_TITLE_ALIGNED,
        cfg.theme.title_aligned_with_label,
    );
    set_check(hwnd, ID_CB_SHOW_FOLDER_ICON, cfg.theme.show_folder_icon);
    set_check(hwnd, ID_CB_SEL_LIGHT, cfg.theme.selection_light_theme);
    set_text(hwnd, ID_ED_BK_IMAGE, &cfg.theme.bk_image);

    set_text(
        hwnd,
        ID_ED_ICON_FONT_SZ,
        &cfg.theme.icon_font_size.to_string(),
    );
    set_check(hwnd, ID_CB_LNK_ARROW, cfg.theme.show_lnk_arrow);
    set_check(hwnd, ID_CB_ONLY_ICON, cfg.theme.only_icon);
    set_text(
        hwnd,
        ID_ED_ICON_SPACING_X,
        &cfg.theme.icon_spacing_x.to_string(),
    );
    set_text(
        hwnd,
        ID_ED_ICON_SPACING_Y,
        &cfg.theme.icon_spacing_y.to_string(),
    );

    set_check(hwnd, ID_CB_DAILY_BACKUP, cfg.layout.daily_auto_backup);
    set_text(
        hwnd,
        ID_ED_BACKUP_DAYS,
        &cfg.layout.backup_keep_days.to_string(),
    );
    let lb_lay = ctrl_hwnd(hwnd, ID_LB_LAYOUTS);
    unsafe {
        let _ = SendMessageW(lb_lay, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for entry in &layouts {
            let tag = if entry.is_coodesker {
                "原版"
            } else if entry.manual {
                "手动"
            } else {
                "自动"
            };
            let line = HSTRING::from(format!("[{tag}] {}", entry.title));
            let _ = SendMessageW(
                lb_lay,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(line.as_ptr() as isize),
            );
        }
    }

    set_check(hwnd, ID_CB_QUICK_EN, cfg.quick_box.enabled);
    set_check(hwnd, ID_CB_QUICK_DALT, cfg.quick_box.double_alt_toggle);
    set_check(hwnd, ID_CB_QUICK_TOP, cfg.quick_box.topmost);
    set_check(
        hwnd,
        ID_CB_QUICK_FOCUS,
        cfg.quick_box.auto_hide_on_focus_loss,
    );
    set_check(hwnd, ID_CB_QUICK_BLUR, cfg.quick_box.blur);
    set_text(hwnd, ID_ED_QUICK_HOTKEY, &cfg.quick_box.hotkey);

    set_text(hwnd, ID_ED_PEEK_HOTKEY, &cfg.advanced.peek_hotkey);
    set_text(hwnd, ID_ED_ORG_HOTKEY, &cfg.advanced.organize_hotkey);
    set_check(hwnd, ID_CB_BOX_BLUR, cfg.advanced.box_blur);
    set_check(
        hwnd,
        ID_CB_HARDWARE_ACCELERATION,
        cfg.advanced.hardware_acceleration,
    );
    unsafe {
        let sl_b = ctrl_hwnd(hwnd, ID_SL_BLUR_DEGREE);
        let _ = SendMessageW(
            sl_b,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(cfg.advanced.blur_degree as isize),
        );
    }
    set_check(hwnd, ID_CB_ANIM, cfg.advanced.box_animation);
    set_check(hwnd, ID_CB_SHOW_TEXT_BOX, cfg.advanced.show_text_box_entry);
    set_check(hwnd, ID_CB_DISPLAY_CHG, cfg.advanced.handle_display_change);
}

fn refresh_rules_listbox(hwnd: HWND, rules: &[CategoryRule], sel: Option<usize>) {
    let lb = ctrl_hwnd(hwnd, ID_LB_RULES);
    unsafe {
        let _ = SendMessageW(lb, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for r in rules {
            let mark = if r.enabled { "✓" } else { "✗" };
            let line = HSTRING::from(format!(
                "[{mark}] {} | 关键词:{} | 后缀:{}",
                r.title, r.keywords, r.exts
            ));
            let _ = SendMessageW(lb, LB_ADDSTRING, WPARAM(0), LPARAM(line.as_ptr() as isize));
        }
        if let Some(i) = sel {
            if i < rules.len() {
                let _ = SendMessageW(lb, LB_SETCURSEL, WPARAM(i), LPARAM(0));
            }
        }
    }
    if let Some(i) = sel {
        if let Some(r) = rules.get(i) {
            set_text(hwnd, ID_ED_RULE_TITLE, &r.title);
            set_text(hwnd, ID_ED_RULE_KW, &r.keywords);
            set_text(hwnd, ID_ED_RULE_EXTS, &r.exts);
            set_check(hwnd, ID_CB_RULE_EN, r.enabled);
        }
    }
}

fn read_controls_into_cfg(hwnd: HWND, cfg: &mut AppConfig) {
    cfg.general.auto_start = get_check(hwnd, ID_CB_BOOT);
    cfg.general.auto_expand_on_hover = get_check(hwnd, ID_CB_AUTO_EXPAND);
    cfg.general.auto_switch_tab_on_hover = get_check(hwnd, ID_CB_AUTO_TAB);
    cfg.general.open_internal_folder_in_mapbox = get_check(hwnd, ID_CB_INTERNAL_FOLDER);
    cfg.general.double_click_hide_icons = get_check(hwnd, ID_CB_DCLICK_HIDE);
    cfg.general.show_boxes = get_check(hwnd, ID_CB_SHOW_BOXES);
    cfg.general.force_show_desktop_icons_on_startup = get_check(hwnd, ID_CB_FORCE_SHOW_ICONS);

    cfg.organize.rearrange_after_organize = get_check(hwnd, ID_CB_ORG_REARRANGE);
    cfg.organize.organize_hidden_files = get_check(hwnd, ID_CB_ORG_HIDDEN);
    cfg.organize.auto_arrange_on_startup = get_check(hwnd, ID_CB_ORG_STARTUP);
    cfg.organize.realtime_arrange = get_check(hwnd, ID_CB_ORG_REALTIME);
    cfg.organize.reorganize_on_rename = get_check(hwnd, ID_CB_ORG_RENAME);
    cfg.organize.treat_folder_link_as_folder = get_check(hwnd, ID_CB_ORG_FOLDER_LNK);

    let alpha_pos = unsafe {
        let sl = ctrl_hwnd(hwnd, ID_SL_BOX_ALPHA);
        SendMessageW(sl, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32
    };
    cfg.theme.box_alpha = alpha_pos.clamp(5, 100) as u8;
    let hex_str = get_text(hwnd, ID_ED_BOX_COLOR);
    if let Ok(rgb) = u32::from_str_radix(hex_str.trim().trim_start_matches('#'), 16) {
        cfg.theme.box_color = rgb & 0x00FF_FFFF;
    }
    cfg.theme.hover_full_visible = get_check(hwnd, ID_CB_HOVER_FULL);
    cfg.theme.show_border = get_check(hwnd, ID_CB_BORDER);
    cfg.theme.round_corner = get_check(hwnd, ID_CB_ROUND);
    if let Ok(r) = get_text(hwnd, ID_ED_CORNER_RADIUS).trim().parse::<i32>() {
        cfg.theme.corner_radius = r.clamp(0, 28);
    }
    cfg.theme.show_caption = get_check(hwnd, ID_CB_CAPTION);
    cfg.theme.title_aligned_with_label = get_check(hwnd, ID_CB_TITLE_ALIGNED);
    cfg.theme.show_folder_icon = get_check(hwnd, ID_CB_SHOW_FOLDER_ICON);
    cfg.theme.selection_light_theme = get_check(hwnd, ID_CB_SEL_LIGHT);
    cfg.theme.bk_image = get_text(hwnd, ID_ED_BK_IMAGE).trim().to_string();

    if let Ok(sz) = get_text(hwnd, ID_ED_ICON_FONT_SZ).trim().parse::<u16>() {
        cfg.theme.icon_font_size = sz.clamp(9, 28);
    }
    cfg.theme.show_lnk_arrow = get_check(hwnd, ID_CB_LNK_ARROW);
    cfg.theme.only_icon = get_check(hwnd, ID_CB_ONLY_ICON);
    if let Ok(sx) = get_text(hwnd, ID_ED_ICON_SPACING_X).trim().parse::<i32>() {
        cfg.theme.icon_spacing_x = sx.clamp(0, 40);
    }
    if let Ok(sy) = get_text(hwnd, ID_ED_ICON_SPACING_Y).trim().parse::<i32>() {
        cfg.theme.icon_spacing_y = sy.clamp(0, 40);
    }

    cfg.layout.daily_auto_backup = get_check(hwnd, ID_CB_DAILY_BACKUP);
    if let Ok(days) = get_text(hwnd, ID_ED_BACKUP_DAYS).trim().parse::<u32>() {
        cfg.layout.backup_keep_days = days.clamp(1, 365);
    }

    cfg.quick_box.enabled = get_check(hwnd, ID_CB_QUICK_EN);
    cfg.quick_box.double_alt_toggle = get_check(hwnd, ID_CB_QUICK_DALT);
    cfg.quick_box.topmost = get_check(hwnd, ID_CB_QUICK_TOP);
    cfg.quick_box.auto_hide_on_focus_loss = get_check(hwnd, ID_CB_QUICK_FOCUS);
    cfg.quick_box.blur = get_check(hwnd, ID_CB_QUICK_BLUR);
    let qh = get_text(hwnd, ID_ED_QUICK_HOTKEY).trim().to_string();
    if !qh.is_empty() {
        cfg.quick_box.hotkey = qh;
    }

    let ph = get_text(hwnd, ID_ED_PEEK_HOTKEY).trim().to_string();
    if !ph.is_empty() {
        cfg.advanced.peek_hotkey = ph;
    }
    let oh = get_text(hwnd, ID_ED_ORG_HOTKEY).trim().to_string();
    if !oh.is_empty() {
        cfg.advanced.organize_hotkey = oh;
    }
    cfg.advanced.box_blur = get_check(hwnd, ID_CB_BOX_BLUR);
    cfg.advanced.hardware_acceleration = get_check(hwnd, ID_CB_HARDWARE_ACCELERATION);
    let blur_pos = unsafe {
        let sl_b = ctrl_hwnd(hwnd, ID_SL_BLUR_DEGREE);
        SendMessageW(sl_b, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32
    };
    cfg.advanced.blur_degree = blur_pos.clamp(5, 100) as u8;
    cfg.advanced.box_animation = get_check(hwnd, ID_CB_ANIM);
    cfg.advanced.show_text_box_entry = get_check(hwnd, ID_CB_SHOW_TEXT_BOX);
    cfg.advanced.handle_display_change = get_check(hwnd, ID_CB_DISPLAY_CHG);
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_CREATE {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return LRESULT(0);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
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
            if !st.bg_brush.0.is_null() {
                let _ = DeleteObject(st.bg_brush);
            }
            return LRESULT(0);
        }

        let rc = Rc::from_raw(ptr);
        let res = handle_settings_msg(hwnd, msg, wparam, lparam, &rc);
        let _ = Rc::into_raw(rc);
        res
    }
}

unsafe fn handle_settings_msg(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    state_rc: &Rc<RefCell<SettingsState>>,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut _);
            unsafe {
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x0022_2222));
            }
            LRESULT(state_rc.borrow().bg_brush.0 as isize)
        }
        WM_HSCROLL => {
            let (cfg, disp) = {
                let mut st = state_rc.borrow_mut();
                read_controls_into_cfg(hwnd, &mut st.cfg);
                (st.cfg.clone(), st.dispatcher.clone())
            };
            disp.dispatch(AppAction::ApplyConfig(Box::new(cfg)));
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            match id {
                ID_NAV_LIST if code == LBN_SELCHANGE => {
                    let sel = unsafe {
                        SendMessageW(
                            ctrl_hwnd(hwnd, ID_NAV_LIST),
                            LB_GETCURSEL,
                            WPARAM(0),
                            LPARAM(0),
                        )
                        .0
                    };
                    if sel >= 0 {
                        switch_tab(state_rc, (sel as usize).min(6));
                    }
                    LRESULT(0)
                }
                ID_LB_RULES if code == LBN_SELCHANGE => {
                    let sel = unsafe {
                        SendMessageW(
                            ctrl_hwnd(hwnd, ID_LB_RULES),
                            LB_GETCURSEL,
                            WPARAM(0),
                            LPARAM(0),
                        )
                        .0
                    };
                    if sel >= 0 {
                        let idx = sel as usize;
                        let rule = {
                            let mut st = state_rc.borrow_mut();
                            st.selected_rule = Some(idx);
                            st.cfg.categories.get(idx).cloned()
                        };
                        if let Some(r) = rule {
                            set_text(hwnd, ID_ED_RULE_TITLE, &r.title);
                            set_text(hwnd, ID_ED_RULE_KW, &r.keywords);
                            set_text(hwnd, ID_ED_RULE_EXTS, &r.exts);
                            set_check(hwnd, ID_CB_RULE_EN, r.enabled);
                        }
                    }
                    LRESULT(0)
                }
                ID_BTN_RULE_SAVE_ONE => {
                    let (rules, sel) = {
                        let mut st = state_rc.borrow_mut();
                        if let Some(idx) = st.selected_rule {
                            if let Some(r) = st.cfg.categories.get_mut(idx) {
                                let t = get_text(hwnd, ID_ED_RULE_TITLE).trim().to_string();
                                if !t.is_empty() {
                                    r.title = t;
                                }
                                let kw = get_text(hwnd, ID_ED_RULE_KW).trim().to_string();
                                r.keywords = if kw.is_empty() { "*".to_string() } else { kw };
                                let ex = get_text(hwnd, ID_ED_RULE_EXTS).trim().to_string();
                                r.exts = if ex.is_empty() { "*".to_string() } else { ex };
                                r.enabled = get_check(hwnd, ID_CB_RULE_EN);
                            }
                        }
                        (st.cfg.categories.clone(), st.selected_rule)
                    };
                    refresh_rules_listbox(hwnd, &rules, sel);
                    LRESULT(0)
                }
                ID_BTN_RULE_ADD => {
                    let (rules, sel) = {
                        let mut st = state_rc.borrow_mut();
                        let next_id =
                            st.cfg.categories.iter().map(|c| c.id).max().unwrap_or(1006) + 1;
                        let title = format!("新分类 {next_id}");
                        st.cfg.categories.push(CategoryRule {
                            id: next_id,
                            title,
                            keywords: "*".to_string(),
                            exts: ".txt".to_string(),
                            tag: format!("__catg_{next_id}_"),
                            enabled: true,
                        });
                        let idx = st.cfg.categories.len() - 1;
                        st.selected_rule = Some(idx);
                        (st.cfg.categories.clone(), st.selected_rule)
                    };
                    refresh_rules_listbox(hwnd, &rules, sel);
                    LRESULT(0)
                }
                ID_BTN_RULE_DEL => {
                    let (rules, sel) = {
                        let mut st = state_rc.borrow_mut();
                        if let Some(idx) = st.selected_rule {
                            if idx < st.cfg.categories.len() && st.cfg.categories.len() > 1 {
                                st.cfg.categories.remove(idx);
                                st.selected_rule = Some(idx.min(st.cfg.categories.len() - 1));
                            }
                        }
                        (st.cfg.categories.clone(), st.selected_rule)
                    };
                    refresh_rules_listbox(hwnd, &rules, sel);
                    LRESULT(0)
                }
                ID_BTN_RULE_UP => {
                    let (rules, sel) = {
                        let mut st = state_rc.borrow_mut();
                        if let Some(idx) = st.selected_rule {
                            if idx > 0 && idx < st.cfg.categories.len() {
                                st.cfg.categories.swap(idx, idx - 1);
                                st.selected_rule = Some(idx - 1);
                            }
                        }
                        (st.cfg.categories.clone(), st.selected_rule)
                    };
                    refresh_rules_listbox(hwnd, &rules, sel);
                    LRESULT(0)
                }
                ID_BTN_RULE_DOWN => {
                    let (rules, sel) = {
                        let mut st = state_rc.borrow_mut();
                        if let Some(idx) = st.selected_rule {
                            if idx + 1 < st.cfg.categories.len() {
                                st.cfg.categories.swap(idx, idx + 1);
                                st.selected_rule = Some(idx + 1);
                            }
                        }
                        (st.cfg.categories.clone(), st.selected_rule)
                    };
                    refresh_rules_listbox(hwnd, &rules, sel);
                    LRESULT(0)
                }
                ID_BTN_RULE_RESET => {
                    let (rules, sel) = {
                        let mut st = state_rc.borrow_mut();
                        st.cfg.categories = CategoryRule::defaults();
                        st.selected_rule = Some(0);
                        (st.cfg.categories.clone(), st.selected_rule)
                    };
                    refresh_rules_listbox(hwnd, &rules, sel);
                    LRESULT(0)
                }
                ID_BTN_RULE_IMPORT_LEGACY => {
                    let disp = state_rc.borrow().dispatcher.clone();
                    disp.dispatch(AppAction::ImportLegacyRules);
                    LRESULT(0)
                }
                ID_BTN_CLEAR_PINNED => {
                    let disp = {
                        let mut st = state_rc.borrow_mut();
                        st.cfg.clear_desktop_pinned();
                        st.dispatcher.clone()
                    };
                    set_text(hwnd, ID_BTN_CLEAR_PINNED, "清空留桌白名单 (0项)");
                    disp.dispatch(AppAction::ClearDesktopPinnedWhitelist);
                    LRESULT(0)
                }
                ID_BTN_RULE_EXPORT => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::ExportRules);
                    LRESULT(0)
                }
                ID_BTN_RULE_IMPORT => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::ImportRules);
                    LRESULT(0)
                }
                ID_BTN_BK_BROWSE => {
                    if let Some(p) = open_file_dialog(
                        hwnd,
                        "选择盒子背景图片",
                        &[("图片文件 (*.png;*.jpg;*.bmp)", "*.png;*.jpg;*.jpeg;*.bmp")],
                    ) {
                        set_text(hwnd, ID_ED_BK_IMAGE, &p.display().to_string());
                    }
                    LRESULT(0)
                }
                ID_BTN_THEME_RESET => {
                    {
                        let mut st = state_rc.borrow_mut();
                        st.cfg.theme = BoxTheme::default();
                    }
                    sync_controls_from_cfg(hwnd, state_rc);
                    LRESULT(0)
                }
                ID_BTN_EXPORT => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::ExportConfig);
                    LRESULT(0)
                }
                ID_BTN_IMPORT => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::ImportConfig);
                    LRESULT(0)
                }
                ID_BTN_COODESK_FILE => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::ImportCoodeskerFile);
                    LRESULT(0)
                }
                ID_BTN_BACKUP_NOW => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::BackupLayoutManual);
                    LRESULT(0)
                }
                ID_BTN_LAYOUT_APPLY => {
                    let sel = unsafe {
                        SendMessageW(
                            ctrl_hwnd(hwnd, ID_LB_LAYOUTS),
                            LB_GETCURSEL,
                            WPARAM(0),
                            LPARAM(0),
                        )
                        .0
                    };
                    if sel >= 0 {
                        let path: Option<PathBuf> = {
                            let st = state_rc.borrow();
                            st.layouts.get(sel as usize).map(|e| e.file_path.clone())
                        };
                        if let Some(p) = path {
                            state_rc
                                .borrow()
                                .dispatcher
                                .dispatch(AppAction::ApplyLayoutBackup(p));
                        }
                    }
                    LRESULT(0)
                }
                ID_BTN_LAYOUT_DEL => {
                    let sel = unsafe {
                        SendMessageW(
                            ctrl_hwnd(hwnd, ID_LB_LAYOUTS),
                            LB_GETCURSEL,
                            WPARAM(0),
                            LPARAM(0),
                        )
                        .0
                    };
                    if sel >= 0 {
                        let target = {
                            let st = state_rc.borrow();
                            st.layouts
                                .get(sel as usize)
                                .filter(|e| !e.is_coodesker)
                                .map(|e| e.file_path.clone())
                        };
                        if let Some(p) = target {
                            state_rc
                                .borrow()
                                .dispatcher
                                .dispatch(AppAction::DeleteLayoutBackup(p));
                        }
                    }
                    LRESULT(0)
                }
                ID_BTN_OPEN_LOGS => {
                    state_rc
                        .borrow()
                        .dispatcher
                        .dispatch(AppAction::OpenLogFolder);
                    LRESULT(0)
                }
                ID_BTN_APPLY => {
                    let (cfg, disp) = {
                        let mut st = state_rc.borrow_mut();
                        read_controls_into_cfg(hwnd, &mut st.cfg);
                        (st.cfg.clone(), st.dispatcher.clone())
                    };
                    disp.dispatch(AppAction::ApplyConfig(Box::new(cfg)));
                    LRESULT(0)
                }
                ID_BTN_CLOSE => {
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    LRESULT(0)
                }
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
