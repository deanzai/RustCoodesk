use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowRect,
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, TranslateMessage, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_SWITCHEND, MSG, SW_HIDE,
    SW_SHOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
};

use crate::config::{AppConfig, BoxSource, DeskBox, TextNoteItem, TextRepeat};
use crate::desktop::host::{
    clamp_box_to_work_area, current_display_environment, hit_test_desktop_point, primary_work_area,
    sync_desktop_boxes_z_order, DesktopPointHit,
};
use crate::desktop::shell::{
    browse_for_folder, create_new_folder, delete_to_recycle_bin, enumerate_folder_items,
    enumerate_recent_items, get_clipboard_text, move_items_to_dir, open_file_dialog,
    open_in_explorer, open_item, open_item_as_admin, open_properties, public_desktop_dir,
    rename_item, save_file_dialog, set_clipboard_text, user_desktop_dir, IconBitmap, IconCache,
};
use crate::desktop::watcher::{
    import_legacy_coodesker_rules, set_auto_start, FolderWatcherPool, WM_APP_DESKTOP_MOUSE,
    WM_APP_DOUBLE_ALT, WM_APP_DOUBLE_CLICK_DESKTOP, WM_APP_FOREGROUND_CHANGED, WM_APP_FS_CHANGED,
};
use crate::desktop::{
    cabinet::{protects_launcher, CabinetLayout},
    logical,
    visibility::Visibility,
};
use crate::logging;
use crate::rules::{classify_item_with_options, sort_items_with_counts, DesktopItem};
use crate::ui::actions::{ActionDispatcher, AppAction, ItemMenuCmd, WM_APP_ACTION};
use crate::ui::box_window::{BoxWindow, MarqueeOverlayWindow};
use crate::ui::gdi::GdiPlusGuard;
use crate::ui::prompt::prompt_text;
use crate::ui::quick_box::QuickBoxWindow;
use crate::ui::settings_window::SettingsWindow;
use crate::ui::tray::{
    GlobalShortcutsAndHooks, TrayIcon, DESKTOP_MARQUEE_ACTIVE, HOTKEY_ID_ORGANIZE, HOTKEY_ID_PEEK,
    HOTKEY_ID_QUICK, WM_APP_TRAY,
};

const TIMER_DEBOUNCE_FS: usize = 1;
const TIMER_RETRY_HIDE_ICONS: usize = 2;
const TIMER_ZORDER_SETTLE: usize = 3;
const TIMER_WATCHDOG_ZORDER: usize = 4;
const TIMER_DISPLAY_CHANGE: usize = 5;
const TIMER_REMINDER_CHECK: usize = 6;
const CF_UNICODETEXT_VAL: u32 = 13;
const WM_APP_NATIVE_SPEC: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 205;

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct NativeDesktopSnapshot {
    spec: logical::DesktopViewSpec,
    virtual_items: Option<Vec<DesktopItem>>,
    host: usize,
    epoch: u64,
}

static CONTROLLER_HWND: AtomicUsize = AtomicUsize::new(0);
static PENDING_ZORDER_SYNC: AtomicBool = AtomicBool::new(false);
static NATIVE_POLL_IN_FLIGHT: Mutex<Option<(usize, std::time::Instant)>> = Mutex::new(None);
static NATIVE_POLL_EPOCH: AtomicU64 = AtomicU64::new(1);
static PENDING_NATIVE_SPEC: Mutex<Option<NativeDesktopSnapshot>> = Mutex::new(None);

pub fn run_app() {
    run_app_ex(false);
}

pub fn run_app_ex(skip_startup_organize: bool) {
    // Prevent duplicate instances (matches 0x140122ce0 mutex GUID)
    let Some(_mutex) = crate::lifecycle::acquire_single_instance_mutex(
        crate::lifecycle::ORIGINAL_SINGLE_INSTANCE_MUTEX,
    ) else {
        crate::log_info!("Another instance is already running, notifying user.");
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                HWND::default(),
                w!("RustCoodesk 正在运行中 (*^_^*)\n请在右下角系统托盘图标或桌面盒子菜单中操作。"),
                w!("RustCoodesk"),
                windows::Win32::UI::WindowsAndMessaging::MB_OK
                    | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
            );
        }
        return;
    };

    let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });
    let _gdi = GdiPlusGuard::init();

    BoxWindow::register_class();
    QuickBoxWindow::register_class();
    SettingsWindow::register_class();
    register_controller_class();

    let controller_hwnd = create_controller_window();
    if controller_hwnd.0.is_null() {
        crate::log_error!("Failed to create controller window");
        return;
    }
    CONTROLLER_HWND.store(controller_hwnd.0 as usize, Ordering::SeqCst);

    let (tx, rx) = mpsc::channel::<AppAction>();
    let dispatcher = ActionDispatcher::new(tx, controller_hwnd);

    let disp_env = current_display_environment();
    let mut cfg = AppConfig::load_or_default();
    let layout = CabinetLayout::live();
    if let Err(e) = logical::migrate(
        &layout,
        &mut cfg,
        &AppConfig::config_path(),
        controller_hwnd,
    ) {
        crate::log_error!("Migration paused: {e}");
        let msg = HSTRING::from(format!(
            "旧版文件归位未完成。已保留恢复清单，请处理后重新启动。\n{e}"
        ));
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                HWND::default(),
                &msg,
                w!("RustCoodesk"),
                windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
        return;
    }
    let (_, changed) = logical::scan(&layout, &mut cfg);
    if changed {
        let _ = cfg.save();
    }
    if cfg.boxes.is_empty() {
        let wa = disp_env.primary_work;
        cfg.seed_default_boxes(wa.width(), wa.height());
        cfg.record_display_snapshot(&disp_env);
    } else if cfg.advanced.handle_display_change {
        let _ = cfg.sync_display_profile(&disp_env);
    } else if cfg.active_display_profile.is_empty() {
        cfg.record_display_snapshot(&disp_env);
    }
    cfg.maybe_daily_auto_backup();
    let _ = cfg.save();

    let tray = TrayIcon::create(controller_hwnd);
    let hooks = GlobalShortcutsAndHooks::install(
        controller_hwnd,
        &cfg.quick_box.hotkey,
        &cfg.advanced.peek_hotkey,
        &cfg.advanced.organize_hotkey,
    );
    let fg_hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_DESKTOPSWITCH,
            None,
            Some(win_event_fg_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    let force_show_icons = cfg.general.force_show_desktop_icons_on_startup;
    let mut state = AppRuntime {
        hwnd: controller_hwnd,
        cfg,
        dispatcher,
        rx,
        tray,
        hooks,
        box_windows: HashMap::new(),
        quick_box: None,
        settings_win: None,
        icon_cache: IconCache::new(),
        watcher: FolderWatcherPool::new(controller_hwnd),
        cabinet_layout: layout,
        visibility: Visibility::new_with_force(force_show_icons),
        layer_ready: false,
        should_poll_native_spec: false,
        native_poll_ticks: 0,
        cached_virtual_items: None,
        cached_native_spec: logical::DesktopViewSpec::default(),
        cached_loose_positions: HashMap::new(),
        last_native_view_fp: None,
        map_nav_history: HashMap::new(),
        desktop_items: Vec::new(),
        peek_topmost: false,
        hide_retry_count: 0,
        netscreen_hidden: false,
        restore_native_icons_on_unhide: false,
        display_change_pending: false,
        desktop_marquee: None,
    };

    state.cfg.general.hide_desktop_icons = false;
    state.quick_box = QuickBoxWindow::create(state.cfg.quick_box.clone(), state.dispatcher.clone());
    if state.cfg.general.show_boxes
        && state.cfg.organize.auto_arrange_on_startup
        && !skip_startup_organize
    {
        state.organize_desktop();
    } else {
        state.reload_all_views();
    }
    state.sync_watchers();

    let state_ptr = Box::into_raw(Box::new(state));
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            controller_hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            state_ptr as isize,
        );
    }

    crate::log_info!("RustCoodesk message loop started");
    unsafe {
        let _ = SetTimer(controller_hwnd, TIMER_WATCHDOG_ZORDER, 650, None);
        let _ = SetTimer(controller_hwnd, TIMER_REMINDER_CHECK, 15_000, None);
    }
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    CONTROLLER_HWND.store(0, Ordering::SeqCst);
    unsafe {
        let _ = KillTimer(controller_hwnd, TIMER_WATCHDOG_ZORDER);
        let _ = KillTimer(controller_hwnd, TIMER_ZORDER_SETTLE);
        let _ = KillTimer(controller_hwnd, TIMER_DISPLAY_CHANGE);
        let _ = KillTimer(controller_hwnd, TIMER_REMINDER_CHECK);
        if !fg_hook.0.is_null() {
            let _ = UnhookWinEvent(fg_hook);
        }
        let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            controller_hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut AppRuntime;
        if !ptr.is_null() {
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                controller_hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                0,
            );
            let boxed = Box::from_raw(ptr);
            DESKTOP_MARQUEE_ACTIVE.store(false, Ordering::Release);
            let _ = boxed.cfg.save();
        }
        let _ = DestroyWindow(controller_hwnd);
    }
    crate::log_info!("RustCoodesk exited cleanly");
}

type MapNavStacks = (Vec<Option<PathBuf>>, Vec<Option<PathBuf>>);

struct DesktopMarquee {
    start: POINT,
    cur: POINT,
    ctrl: bool,
    shift: bool,
    moved: bool,
    last_render_ms: u64,
    base_selected: HashMap<String, HashSet<PathBuf>>,
    overlay: Option<MarqueeOverlayWindow>,
}

struct AppRuntime {
    hwnd: HWND,
    cfg: AppConfig,
    dispatcher: ActionDispatcher,
    rx: Receiver<AppAction>,
    tray: TrayIcon,
    hooks: GlobalShortcutsAndHooks,
    box_windows: HashMap<String, BoxWindow>,
    quick_box: Option<QuickBoxWindow>,
    settings_win: Option<SettingsWindow>,
    icon_cache: IconCache,
    watcher: FolderWatcherPool,
    cabinet_layout: CabinetLayout,
    visibility: Visibility,
    layer_ready: bool,
    should_poll_native_spec: bool,
    native_poll_ticks: u8,
    cached_virtual_items: Option<Vec<DesktopItem>>,
    cached_native_spec: logical::DesktopViewSpec,
    cached_loose_positions: HashMap<String, [i32; 2]>,
    last_native_view_fp: Option<(i32, i32, i32, bool, bool, u64)>,
    map_nav_history: HashMap<String, MapNavStacks>,
    desktop_items: Vec<DesktopItem>,
    peek_topmost: bool,
    hide_retry_count: u8,
    netscreen_hidden: bool,
    restore_native_icons_on_unhide: bool,
    display_change_pending: bool,
    desktop_marquee: Option<DesktopMarquee>,
}

impl AppRuntime {
    fn save_with_display_snapshot(&mut self) {
        let env = current_display_environment();
        self.cfg.record_display_snapshot(&env);
        let _ = self.cfg.save();
    }

    fn sync_boxes_z_order(&self) {
        let visible = self.cfg.general.show_boxes && !self.netscreen_hidden;
        let hwnds: Vec<HWND> = self.box_windows.values().map(|w| w.hwnd()).collect();
        sync_desktop_boxes_z_order(&hwnds, visible, self.peek_topmost);
    }

    fn apply_hide_desktop_icons(&mut self) {
        let hide = self.netscreen_hidden || (self.cfg.general.show_boxes && self.layer_ready);
        if !self.visibility.apply(hide) && self.hide_retry_count < 8 {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_RETRY_HIDE_ICONS, 400, None);
            }
        } else {
            self.hide_retry_count = 0;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_RETRY_HIDE_ICONS);
            }
        }
    }

    fn apply_show_boxes_state(&mut self, next_show: bool) {
        self.cfg.general.show_boxes = next_show;
        self.cfg.general.hide_desktop_icons = false;
        self.netscreen_hidden = false;
        self.peek_topmost = false;
        self.restore_native_icons_on_unhide = false;

        self.reload_all_views_cached();
        self.sync_boxes_z_order();
        let _ = self.cfg.save();
    }

    fn finish_layout_restore(&mut self) {
        self.cfg.general.hide_desktop_icons = false;
        self.netscreen_hidden = false;
        let env = current_display_environment();
        self.cfg.reset_display_layouts(&env);
        let _ = self.cfg.save();
        self.hide_retry_count = 0;
        self.box_windows.clear();
        self.sync_watchers();
        self.reload_all_views_cached();
        if let Some(ref sw) = self.settings_win {
            sw.refresh(&self.cfg, 4);
        }
    }
    fn drain_actions(&mut self) {
        while let Ok(act) = self.rx.try_recv() {
            self.handle_action(act);
        }
    }

    fn handle_action(&mut self, action: AppAction) {
        match action {
            AppAction::RefreshAll => self.reload_all_views(),
            AppAction::OrganizeDesktop => self.organize_desktop(),
            AppAction::CreateOrganizerBox => {
                if let Some(title) =
                    prompt_text(self.hwnd, "创建盒子", "请输入新盒子名称:", "新盒子")
                {
                    let t = title.trim();
                    if !t.is_empty() {
                        let wa = primary_work_area();
                        let id = self.cfg.alloc_box_id();
                        let offset = ((self.cfg.boxes.len() % 5) as i32) * 28;
                        let b = DeskBox::new_organizer(
                            id,
                            t.to_string(),
                            None,
                            wa.left + 80 + offset,
                            wa.top + 80 + offset,
                            300,
                            260,
                        );
                        self.cfg.boxes.push(b);
                        self.save_with_display_snapshot();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::CreateMapBox => {
                if let Some(folder) = browse_for_folder(self.hwnd, "选择要映射到桌面的文件夹")
                {
                    let title = folder
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("映射文件夹")
                        .to_string();
                    let wa = primary_work_area();
                    let id = self.cfg.alloc_box_id();
                    let offset = ((self.cfg.boxes.len() % 5) as i32) * 28;
                    let b = DeskBox::new_map_folder(
                        id,
                        title,
                        folder,
                        wa.left + 100 + offset,
                        wa.top + 100 + offset,
                        320,
                        280,
                    );
                    self.cfg.boxes.push(b);
                    self.save_with_display_snapshot();
                    self.sync_watchers();
                    self.reload_all_views_cached();
                }
            }
            AppAction::CreateRecentBox => {
                let wa = primary_work_area();
                let id = self.cfg.alloc_box_id();
                let b = DeskBox::new_recent(id, wa.right - 340, wa.top + 40, 310, 320);
                self.cfg.boxes.push(b);
                self.save_with_display_snapshot();
                self.reload_all_views_cached();
            }
            AppAction::CreateTextBox => {
                if let Some(title) =
                    prompt_text(self.hwnd, "创建文本盒子", "请输入文本盒子名称:", "待办事项")
                {
                    let t = title.trim();
                    if !t.is_empty() {
                        let wa = primary_work_area();
                        let id = self.cfg.alloc_box_id();
                        let offset = ((self.cfg.boxes.len() % 5) as i32) * 28;
                        let b = DeskBox::new_text_box(
                            id,
                            t.to_string(),
                            wa.left + 120 + offset,
                            wa.top + 120 + offset,
                            320,
                            300,
                        );
                        self.cfg.boxes.push(b);
                        self.save_with_display_snapshot();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::TextNoteAdd { box_id } => {
                if let Some(text) = prompt_text(self.hwnd, "新建文本", "请输入待办或笔记内容:", "")
                {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let now_ts = chrono::Local::now().timestamp_millis();
                        if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                            if let Some(tab) = b.active_tab_mut() {
                                if let BoxSource::TextBox { ref mut items } = tab.source {
                                    items.push(TextNoteItem {
                                        id: format!("note-{now_ts}-{}", items.len()),
                                        text: trimmed.to_string(),
                                        strikethrough: false,
                                        remind_at: None,
                                        repeat: TextRepeat::Once,
                                        monthly_day: None,
                                        created_at: now_ts,
                                    });
                                }
                            }
                        }
                        let _ = self.cfg.save();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::TextNoteEdit { box_id, note_id } => {
                let current_text = self
                    .cfg
                    .boxes
                    .iter()
                    .find(|b| b.id == box_id)
                    .and_then(|b| b.active_tab_ref())
                    .and_then(|t| match &t.source {
                        BoxSource::TextBox { items } => items
                            .iter()
                            .find(|n| n.id == note_id)
                            .map(|n| n.text.clone()),
                        _ => None,
                    });
                if let Some(old_text) = current_text {
                    if let Some(new_text) =
                        prompt_text(self.hwnd, "编辑文本", "修改待办/笔记内容:", &old_text)
                    {
                        let trimmed = new_text.trim();
                        if !trimmed.is_empty() {
                            if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                                if let Some(tab) = b.active_tab_mut() {
                                    if let BoxSource::TextBox { ref mut items } = tab.source {
                                        if let Some(note) =
                                            items.iter_mut().find(|n| n.id == note_id)
                                        {
                                            note.text = trimmed.to_string();
                                        }
                                    }
                                }
                            }
                            let _ = self.cfg.save();
                            self.reload_all_views_cached();
                        }
                    }
                }
            }
            AppAction::TextNoteToggleStrike { box_id, note_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if let Some(tab) = b.active_tab_mut() {
                        if let BoxSource::TextBox { ref mut items } = tab.source {
                            if let Some(note) = items.iter_mut().find(|n| n.id == note_id) {
                                note.strikethrough = !note.strikethrough;
                            }
                        }
                    }
                }
                let _ = self.cfg.save();
                self.reload_all_views_cached();
            }
            AppAction::TextNoteDelete { box_id, note_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if let Some(tab) = b.active_tab_mut() {
                        if let BoxSource::TextBox { ref mut items } = tab.source {
                            items.retain(|n| n.id != note_id);
                        }
                    }
                }
                let _ = self.cfg.save();
                self.reload_all_views_cached();
            }
            AppAction::TextNoteSetReminder {
                box_id,
                note_id,
                remind_at,
                repeat,
            } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if let Some(tab) = b.active_tab_mut() {
                        if let BoxSource::TextBox { ref mut items } = tab.source {
                            if let Some(note) = items.iter_mut().find(|n| n.id == note_id) {
                                if note.remind_at != remind_at || note.repeat != repeat {
                                    note.monthly_day = None;
                                }
                                note.remind_at = remind_at;
                                note.repeat = repeat;
                            }
                        }
                    }
                }
                let _ = self.cfg.save();
                self.reload_all_views_cached();
            }
            AppAction::TextNotePromptReminder { box_id, note_id } => {
                let default_val = chrono::Local::now()
                    .checked_add_signed(chrono::Duration::minutes(30))
                    .unwrap_or_else(chrono::Local::now)
                    .format("%Y-%m-%d %H:%M")
                    .to_string();
                let current_val = self
                    .cfg
                    .boxes
                    .iter()
                    .find(|b| b.id == box_id)
                    .and_then(|b| b.active_tab_ref())
                    .and_then(|t| match &t.source {
                        BoxSource::TextBox { items } => {
                            items.iter().find(|n| n.id == note_id).map(|n| {
                                let t_str =
                                    n.remind_at.clone().unwrap_or_else(|| default_val.clone());
                                match n.repeat {
                                    TextRepeat::Once => t_str,
                                    TextRepeat::Daily => format!("{t_str} /每天"),
                                    TextRepeat::Weekly => format!("{t_str} /每周"),
                                    TextRepeat::Monthly => format!("{t_str} /每月"),
                                }
                            })
                        }
                        _ => None,
                    })
                    .unwrap_or(default_val);
                if let Some(input) = prompt_text(
                    self.hwnd,
                    "设置提醒时间",
                    "格式: YYYY-MM-DD HH:MM 或 HH:MM（可加 /每天 /每周 /每月，留空取消）:",
                    &current_val,
                ) {
                    let trimmed = input.trim();
                    if trimmed.is_empty() {
                        self.handle_action(AppAction::TextNoteSetReminder {
                            box_id,
                            note_id,
                            remind_at: None,
                            repeat: TextRepeat::Once,
                        });
                    } else if let Some((normalized, repeat)) = parse_reminder_input(trimmed) {
                        self.handle_action(AppAction::TextNoteSetReminder {
                            box_id,
                            note_id,
                            remind_at: Some(normalized),
                            repeat,
                        });
                    }
                }
            }
            AppAction::TextNoteCopy { box_id, note_id } => {
                if let Some(text) = self
                    .cfg
                    .boxes
                    .iter()
                    .find(|b| b.id == box_id)
                    .and_then(|b| b.active_tab_ref())
                    .and_then(|t| match &t.source {
                        BoxSource::TextBox { items } => items
                            .iter()
                            .find(|n| n.id == note_id)
                            .map(|n| n.text.clone()),
                        _ => None,
                    })
                {
                    let _ = set_clipboard_text(&text);
                }
            }
            AppAction::TextNotePaste {
                box_id,
                merge_single,
            } => {
                if let Some(clip) = get_clipboard_text() {
                    let now_ts = chrono::Local::now().timestamp_millis();
                    let entries: Vec<String> = if merge_single {
                        let merged = clip
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        if merged.is_empty() {
                            Vec::new()
                        } else {
                            vec![merged]
                        }
                    } else {
                        clip.lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(String::from)
                            .collect()
                    };
                    if !entries.is_empty() {
                        if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                            if let Some(tab) = b.active_tab_mut() {
                                if let BoxSource::TextBox { ref mut items } = tab.source {
                                    for (i, line) in entries.into_iter().enumerate() {
                                        items.push(TextNoteItem {
                                            id: format!("note-{now_ts}-{i}-{}", items.len()),
                                            text: line,
                                            strikethrough: false,
                                            remind_at: None,
                                            repeat: TextRepeat::Once,
                                            monthly_day: None,
                                            created_at: now_ts,
                                        });
                                    }
                                }
                            }
                        }
                        let _ = self.cfg.save();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::MapFolderBack { box_id } => {
                let current_sub = self.current_map_subpath(&box_id);
                let prev = {
                    let entry = self.map_nav_history.entry(box_id.clone()).or_default();
                    if let Some(p) = entry.0.pop() {
                        entry.1.push(current_sub);
                        Some(p)
                    } else {
                        None
                    }
                };
                if let Some(target_sub) = prev {
                    self.set_map_subpath_no_history(&box_id, target_sub);
                } else if let Some(Some(cur)) = Some(self.current_map_subpath(&box_id)) {
                    let parent = cur
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| p.to_path_buf());
                    self.set_map_subpath_no_history(&box_id, parent);
                }
            }
            AppAction::MapFolderForward { box_id } => {
                let current_sub = self.current_map_subpath(&box_id);
                let next = {
                    let entry = self.map_nav_history.entry(box_id.clone()).or_default();
                    if let Some(n) = entry.1.pop() {
                        entry.0.push(current_sub);
                        Some(n)
                    } else {
                        None
                    }
                };
                if let Some(target_sub) = next {
                    self.set_map_subpath_no_history(&box_id, target_sub);
                }
            }
            AppAction::MapFolderReload { box_id: _ } => {
                self.reload_all_views_cached();
            }
            AppAction::MapFolderChangeDir { box_id } => {
                if let Some(folder) = browse_for_folder(self.hwnd, "更换映射文件夹") {
                    let new_title = folder
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("映射文件夹")
                        .to_string();
                    if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                        if let Some(tab) = b.active_tab_mut() {
                            if let BoxSource::MapFolder {
                                ref mut root_path,
                                ref mut current_subpath,
                            } = tab.source
                            {
                                *root_path = folder;
                                *current_subpath = None;
                                tab.title = new_title;
                            }
                        }
                    }
                    self.map_nav_history.remove(&box_id);
                    let _ = self.cfg.save();
                    self.sync_watchers();
                    self.reload_all_views_cached();
                }
            }
            AppAction::OpenBoxThemeSettings { box_id: _ } => {
                SettingsWindow::open_or_focus(
                    &mut self.settings_win,
                    &self.cfg,
                    2,
                    self.dispatcher.clone(),
                );
            }
            AppAction::ExportRules => {
                if let Some(dest) = save_file_dialog(
                    self.hwnd,
                    "导出整理规则备份文件",
                    "rust-coodesk-rules.json",
                    &[("整理规则备份文件 (*.json)", "*.json")],
                ) {
                    let _ = self.cfg.export_rules_to_file(&dest);
                }
            }
            AppAction::ImportRules => {
                if let Some(src) = open_file_dialog(
                    self.hwnd,
                    "导入整理规则备份文件",
                    &[("整理规则备份文件 (*.json)", "*.json")],
                ) {
                    if self.cfg.import_rules_from_file(&src).is_ok() {
                        self.organize_desktop();
                        if let Some(ref sw) = self.settings_win {
                            sw.refresh(&self.cfg, 1);
                        }
                    }
                }
            }
            AppAction::UpdateBoxGeometry {
                box_id,
                x,
                y,
                width,
                height,
            } => {
                let (cx, cy, cw, ch) = clamp_box_to_work_area(x, y, width, height);
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.x = cx;
                    b.y = cy;
                    b.width = cw;
                    b.height = ch;
                    self.save_with_display_snapshot();
                }
                self.reload_all_views_cached();
            }
            AppAction::ToggleCollapse { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.collapsed = !b.collapsed;
                    if b.collapsed {
                        b.pinned_expanded = false;
                    }
                    self.save_with_display_snapshot();
                }
                self.reload_all_views_cached();
            }
            AppAction::SetBoxHoverExpand { box_id, expanded } => {
                let _ = (box_id, expanded);
                self.reload_all_views_cached();
            }
            AppAction::TogglePinExpand { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.pinned_expanded = !b.pinned_expanded;
                    if b.pinned_expanded {
                        b.collapsed = false;
                    }
                    let _ = self.cfg.save();
                }
                self.reload_all_views_cached();
            }
            AppAction::ToggleLock { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.locked = !b.locked;
                    let _ = self.cfg.save();
                }
                self.reload_all_views_cached();
            }
            AppAction::SwitchTab { box_id, tab_idx } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if tab_idx < b.tabs.len() {
                        b.active_tab = tab_idx;
                        let _ = self.cfg.save();
                    }
                }
                self.reload_all_views_cached();
            }
            AppAction::SetViewMode { box_id, mode } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.view_mode = mode;
                    let _ = self.cfg.save();
                }
                self.reload_all_views_cached();
            }
            AppAction::PromptIconSize { box_id } => {
                let Some(b) = self.cfg.boxes.iter().find(|b| b.id == box_id) else {
                    return;
                };
                let mut input = b.icon_size.pixel_size().to_string();
                let mut label = "图标边长（16–256 像素）";
                while let Some(value) = prompt_text(self.hwnd, "自定义图标大小", label, &input)
                {
                    if let Ok(px @ 16..=256) = value.trim().parse::<i32>() {
                        self.handle_action(AppAction::SetIconSize {
                            box_id,
                            size: crate::config::IconSize::from_pixels(px),
                        });
                        break;
                    }
                    input = value;
                    label = "请输入 16 到 256 之间的整数";
                }
            }
            AppAction::SetIconSize { box_id, size } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.view_mode = crate::config::ViewMode::Icon;
                    b.icon_size = size;
                    let _ = self.cfg.save();
                }
                self.reload_all_views_cached();
            }
            AppAction::SetSort { box_id, kind, asc } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.sort_kind = kind;
                    b.sort_asc = asc;
                    let _ = self.cfg.save();
                }
                self.reload_all_views_cached();
            }
            AppAction::ToggleGroupByTime { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.group_by_time = !b.group_by_time;
                    let _ = self.cfg.save();
                }
                self.reload_all_views_cached();
            }
            AppAction::RenameBox { box_id } => {
                let current = self
                    .cfg
                    .boxes
                    .iter()
                    .find(|b| b.id == box_id)
                    .map(|b| b.title().to_string())
                    .unwrap_or_default();
                if let Some(new_name) =
                    prompt_text(self.hwnd, "重命名盒子", "请输入新的盒子标题:", &current)
                {
                    let trimmed = new_name.trim();
                    if !trimmed.is_empty() {
                        if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                            if let Some(tab) = b.active_tab_mut() {
                                tab.title = trimmed.to_string();
                            }
                            let _ = self.cfg.save();
                            if self.cfg.organize.reorganize_on_rename {
                                self.organize_desktop();
                                return;
                            }
                        }
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::DisbandBox { box_id } => {
                let mut disbanded_names = Vec::new();
                if let Some(b) = self.cfg.boxes.iter().find(|b| b.id == box_id) {
                    for tab in &b.tabs {
                        if let BoxSource::Organizer { ref items, .. } = tab.source {
                            disbanded_names.extend(items.clone());
                        }
                    }
                }
                for name in disbanded_names {
                    self.cfg.add_desktop_pinned(&name);
                }
                self.cfg.boxes.retain(|b| b.id != box_id);
                self.box_windows.remove(&box_id);
                self.save_with_display_snapshot();
                self.sync_watchers();
                self.reload_all_views_cached();
            }
            AppAction::MergeBoxes {
                source_id,
                target_id,
            } => {
                if source_id != target_id {
                    if let Some(src_pos) = self.cfg.boxes.iter().position(|b| b.id == source_id) {
                        let src_box = self.cfg.boxes.remove(src_pos);
                        if let Some(dst) = self.cfg.boxes.iter_mut().find(|b| b.id == target_id) {
                            dst.tabs.extend(src_box.tabs);
                        } else {
                            self.cfg.boxes.insert(src_pos, src_box);
                        }
                        self.box_windows.remove(&source_id);
                        self.save_with_display_snapshot();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::DetachTab { box_id, tab_idx } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if b.tabs.len() > 1 && tab_idx < b.tabs.len() {
                        let tab = b.tabs.remove(tab_idx);
                        if b.active_tab >= b.tabs.len() {
                            b.active_tab = b.tabs.len() - 1;
                        }
                        let (nx, ny, nw, nh) = (b.x + 32, b.y + 32, b.width, b.height);
                        let nid = self.cfg.alloc_box_id();
                        let mut nb =
                            DeskBox::new_organizer(nid, tab.title.clone(), None, nx, ny, nw, nh);
                        nb.tabs = vec![tab];
                        self.cfg.boxes.push(nb);
                        self.save_with_display_snapshot();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::SeparateAllTabs { box_id } => {
                if let Some(pos) = self.cfg.boxes.iter().position(|b| b.id == box_id) {
                    if self.cfg.boxes[pos].tabs.len() > 1 {
                        let rest: Vec<_> = self.cfg.boxes[pos].tabs.drain(1..).collect();
                        self.cfg.boxes[pos].active_tab = 0;
                        let (bx, by, bw, bh) = (
                            self.cfg.boxes[pos].x,
                            self.cfg.boxes[pos].y,
                            self.cfg.boxes[pos].width,
                            self.cfg.boxes[pos].height,
                        );
                        for (i, tab) in rest.into_iter().enumerate() {
                            let nid = self.cfg.alloc_box_id();
                            let offset = (i as i32 + 1) * 32;
                            let (cx, cy, cw, ch) =
                                clamp_box_to_work_area(bx + offset, by + offset, bw, bh);
                            let mut nb = DeskBox::new_organizer(
                                nid,
                                tab.title.clone(),
                                None,
                                cx,
                                cy,
                                cw,
                                ch,
                            );
                            nb.tabs = vec![tab];
                            self.cfg.boxes.push(nb);
                        }
                        self.save_with_display_snapshot();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::NavigateMapFolder {
                box_id,
                new_subpath,
            } => {
                let old_sub = self.current_map_subpath(&box_id);
                if old_sub != new_subpath {
                    let entry = self.map_nav_history.entry(box_id.clone()).or_default();
                    entry.0.push(old_sub);
                    entry.1.clear();
                }
                self.set_map_subpath_no_history(&box_id, new_subpath);
            }
            AppAction::DropFilesToBox { box_id, files } => {
                self.handle_drop_files(&box_id, &files);
            }
            AppAction::OpenItem {
                box_id,
                path,
                is_dir,
            } => {
                if is_dir && self.cfg.general.open_internal_folder_in_mapbox {
                    if let Some(ref bid) = box_id {
                        if let Some(b) = self.cfg.boxes.iter().find(|b| b.id == *bid) {
                            if let Some(tab) = b.active_tab_ref() {
                                if let BoxSource::MapFolder { root_path, .. } = &tab.source {
                                    let next_sub = if path == *root_path {
                                        None
                                    } else {
                                        path.strip_prefix(root_path).ok().map(|p| p.to_path_buf())
                                    };
                                    self.handle_action(AppAction::NavigateMapFolder {
                                        box_id: bid.clone(),
                                        new_subpath: next_sub,
                                    });
                                    return;
                                }
                            }
                        }
                    }
                }
                self.cfg.record_item_open(&path);
                let _ = self.cfg.save();
                open_item(self.hwnd, &path);
                unsafe {
                    let _ = SetTimer(self.hwnd, TIMER_ZORDER_SETTLE, 180, None);
                }
            }
            AppAction::ItemCommand { cmd, box_id, paths } => {
                self.handle_item_command(cmd, box_id, paths);
            }
            AppAction::MoveItemsToBox {
                item_names,
                target_box_id,
            } => {
                let paths: Vec<_> = item_names.into_iter().map(PathBuf::from).collect();
                self.handle_drop_files(&target_box_id, &paths);
            }
            AppAction::MoveItemsToDesktop { placements } => {
                let areas = crate::desktop::host::all_work_areas();
                let box_rects: Vec<crate::desktop::host::WorkArea> = self
                    .cfg
                    .boxes
                    .iter()
                    .map(|b| crate::desktop::host::WorkArea {
                        left: b.x,
                        top: b.y,
                        right: b.x + b.width,
                        bottom: b.y + crate::ui::box_window::effective_height(b, false),
                    })
                    .collect();
                let resolved = logical::resolve_desktop_drop_placements(
                    &placements,
                    &areas,
                    &box_rects,
                    &self.cached_loose_positions,
                    &self.cached_native_spec,
                );
                let paths = logical::desktop_drop_paths(
                    &placements, &resolved, self.cached_native_spec.auto_arrange,
                );
                let mut native = HashMap::new();
                for (path, position) in resolved {
                    let item = std::path::Path::new(&path);
                    if logical::is_desktop(&self.cabinet_layout, item) || path.starts_with("::{") {
                        native.insert(logical::key(item), position);
                        for source in
                            logical::expand_links(&self.cabinet_layout, std::slice::from_ref(&path))
                        {
                            self.cfg
                                .desktop_icon_positions
                                .insert(logical::key(std::path::Path::new(&source)), position);
                        }
                    }
                }
                if paths.is_empty() {
                    return;
                }
                let previous = std::mem::take(&mut self.cached_loose_positions);
                self.move_items_out_to_desktop(&paths);
                if !self.layer_ready && !native.is_empty() {
                    for (key, position) in previous {
                        if self.cfg.desktop_icon_positions.contains_key(&key) {
                            native.entry(key).or_insert(position);
                        }
                    }
                    let host = self.visibility.host;
                    std::thread::spawn(move || {
                        let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });
                        logical::position_native_icons(host, &native);
                    });
                }
            }
            AppAction::ClearDesktopPinnedWhitelist => {
                self.cfg.clear_desktop_pinned();
                let _ = self.cfg.save();
                if let Some(ref sw) = self.settings_win {
                    sw.refresh(&self.cfg, 1);
                }
            }
            AppAction::NewFolderInBox { box_id } => {
                if let Some(dir) = self.resolve_box_dir(&box_id) {
                    if let Ok(created) = create_new_folder(&dir) {
                        logical::assign(
                            &mut self.cfg,
                            &self.cabinet_layout,
                            &box_id,
                            &[created.to_string_lossy().into_owned()],
                        );
                        let _ = self.cfg.save();
                        self.reload_all_views_cached();
                    }
                }
            }
            AppAction::ToggleShowBoxes => {
                let (next_show, _) = compute_show_boxes_toggle(self.cfg.general.show_boxes);
                self.apply_show_boxes_state(next_show);
            }
            AppAction::ToggleNativeDesktopIcons => {
                let next_show = !self.cfg.general.show_boxes;
                self.apply_show_boxes_state(next_show);
            }
            AppAction::ToggleQuickBox => {
                if self.cfg.quick_box.enabled {
                    if let Some(ref qb) = self.quick_box {
                        qb.toggle();
                    }
                }
            }
            AppAction::HideQuickBox => {
                if let Some(ref qb) = self.quick_box {
                    qb.hide();
                }
            }
            AppAction::TogglePeekTopmost => {
                self.peek_topmost = !self.peek_topmost;
                for win in self.box_windows.values() {
                    win.set_peek_topmost(self.peek_topmost);
                }
            }
            AppAction::OpenSettings { tab } => {
                SettingsWindow::open_or_focus(
                    &mut self.settings_win,
                    &self.cfg,
                    tab,
                    self.dispatcher.clone(),
                );
            }
            AppAction::ApplyConfig(new_cfg) => {
                let boot_changed = self.cfg.general.auto_start != new_cfg.general.auto_start;
                let boxes_vis_changed = self.cfg.general.show_boxes != new_cfg.general.show_boxes;
                let rules_changed = self.cfg.categories != new_cfg.categories;
                let hotkeys_changed = self.cfg.quick_box.hotkey != new_cfg.quick_box.hotkey
                    || self.cfg.advanced.peek_hotkey != new_cfg.advanced.peek_hotkey
                    || self.cfg.advanced.organize_hotkey != new_cfg.advanced.organize_hotkey;
                self.cfg = *new_cfg;
                if hotkeys_changed {
                    self.hooks.reload_hotkeys(
                        &self.cfg.quick_box.hotkey,
                        &self.cfg.advanced.peek_hotkey,
                        &self.cfg.advanced.organize_hotkey,
                    );
                }
                if boxes_vis_changed {
                    let target_show = self.cfg.general.show_boxes;
                    self.apply_show_boxes_state(target_show);
                }
                if boot_changed {
                    let _ = set_auto_start(self.cfg.general.auto_start);
                }
                let _ = self.cfg.save();
                if rules_changed && self.cfg.general.show_boxes {
                    self.organize_desktop();
                } else if !boxes_vis_changed {
                    self.reload_all_views_cached();
                }
            }
            AppAction::BackupLayoutManual => {
                if let Ok(entry) = self.cfg.create_layout_backup(true) {
                    crate::log_info!("Manual layout backup created: {}", entry.id);
                    let _ = self.cfg.save();
                    if let Some(ref sw) = self.settings_win {
                        sw.refresh(&self.cfg, 4);
                    }
                }
            }
            AppAction::ApplyLayoutBackup(path) => {
                if self.cfg.apply_layout(&path).is_ok() {
                    self.finish_layout_restore();
                }
            }
            AppAction::DeleteLayoutBackup(path) => {
                if self.cfg.delete_layout(&path).is_ok() {
                    if let Some(ref sw) = self.settings_win {
                        sw.refresh(&self.cfg, 4);
                    }
                }
            }
            AppAction::ExportConfig => {
                if let Some(dest) = save_file_dialog(
                    self.hwnd,
                    "导出 RustCoodesk 配置",
                    "rust-coodesk-backup.rcbackup",
                    &[("桌面备份文件 (*.rcbackup)", "*.rcbackup")],
                ) {
                    let _ = self.cfg.export_to_file(&dest);
                }
            }
            AppAction::ImportConfig => {
                if let Some(src) = open_file_dialog(
                    self.hwnd,
                    "导入 RustCoodesk 配置",
                    &[("桌面备份文件 (*.rcbackup;*.json)", "*.rcbackup;*.json")],
                ) {
                    if self.cfg.import_from_file(&src).is_ok() {
                        self.cfg.general.hide_desktop_icons = false;
                        self.netscreen_hidden = false;
                        self.box_windows.clear();
                        self.sync_watchers();
                        self.reload_all_views_cached();
                        if let Some(ref sw) = self.settings_win {
                            sw.refresh(&self.cfg, 4);
                        }
                    }
                }
            }
            AppAction::ImportLegacyRules => {
                let imported = import_legacy_coodesker_rules();
                if !imported.is_empty() {
                    self.cfg.categories = imported;
                    let _ = self.cfg.save();
                    self.organize_desktop();
                    if let Some(ref sw) = self.settings_win {
                        sw.refresh(&self.cfg, 1);
                    }
                }
            }
            AppAction::RestoreLatestCoodeskerBackup => {
                let backups = crate::config::coodesker_import::discover_coodesker_backups();
                if let Some((title, path)) = backups.into_iter().next() {
                    let _ = self.cfg.create_layout_backup(true);
                    let legacy_rules = import_legacy_coodesker_rules();
                    if !legacy_rules.is_empty() {
                        self.cfg.categories = legacy_rules;
                    }
                    match self.cfg.apply_layout(&path) {
                        Ok(()) => {
                            crate::log_info!("Restored Coodesker backup: {title}");
                            self.finish_layout_restore();
                        }
                        Err(e) => {
                            crate::log_error!("Failed to restore Coodesker backup: {e}");
                        }
                    }
                } else {
                    self.handle_action(AppAction::ImportCoodeskerFile);
                }
            }
            AppAction::ImportCoodeskerFile => {
                if let Some(src) = open_file_dialog(
                    self.hwnd,
                    "选择 Coodesker 备份或缓存文件",
                    &[(
                        "Coodesker 布局文件 (*.backup;desk.cache;*.cache)",
                        "*.backup;*.cache",
                    )],
                ) {
                    let _ = self.cfg.create_layout_backup(true);
                    let legacy_rules = import_legacy_coodesker_rules();
                    if !legacy_rules.is_empty() {
                        self.cfg.categories = legacy_rules;
                    }
                    match self.cfg.apply_layout(&src) {
                        Ok(()) => {
                            crate::log_info!("Imported Coodesker file: {}", src.display());
                            self.finish_layout_restore();
                        }
                        Err(e) => {
                            crate::log_error!("Failed to import Coodesker file: {e}");
                        }
                    }
                }
            }
            AppAction::OpenLogFolder => {
                let dir = logging::log_dir();
                open_item(self.hwnd, &dir);
            }
            AppAction::ExitApp => {
                let _ = self.cfg.save();
                unsafe { PostQuitMessage(0) };
            }
        }
    }

    fn resolve_box_dir(&self, box_id: &str) -> Option<PathBuf> {
        let b = self.cfg.boxes.iter().find(|b| b.id == box_id)?;
        let tab = b.active_tab_ref()?;
        match &tab.source {
            BoxSource::MapFolder {
                root_path,
                current_subpath,
            } => Some(match current_subpath {
                Some(sub) => root_path.join(sub),
                None => root_path.clone(),
            }),
            _ => user_desktop_dir(),
        }
    }

    fn handle_drop_files(&mut self, box_id: &str, files: &[PathBuf]) {
        let Some(b) = self.cfg.boxes.iter().find(|b| b.id == box_id) else {
            return;
        };
        let Some(tab) = b.active_tab_ref() else {
            return;
        };
        match &tab.source {
            BoxSource::MapFolder {
                root_path,
                current_subpath,
            } => {
                let dest = match current_subpath {
                    Some(sub) => root_path.join(sub),
                    None => root_path.clone(),
                };
                use windows::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
                };
                let prompt = HSTRING::from(format!(
                    "将 {} 个项目实际移动到映射文件夹？原路径会改变。\n{}",
                    files.len(),
                    dest.display()
                ));
                if unsafe {
                    MessageBoxW(
                        self.hwnd,
                        &prompt,
                        w!("移动文件"),
                        MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                    )
                } == IDYES
                {
                    let _ = move_items_to_dir(files, &dest);
                    self.reload_all_views_cached();
                }
            }
            BoxSource::Organizer { .. } => {
                let names: Vec<_> = files
                    .iter()
                    .filter(|p| {
                        (p.is_absolute() && p.exists()) || p.to_string_lossy().starts_with("::{")
                    })
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                if logical::assign(&mut self.cfg, &self.cabinet_layout, box_id, &names) {
                    let _ = self.cfg.save();
                    self.sync_watchers();
                    self.reload_all_views_cached();
                }
            }
            BoxSource::Recent | BoxSource::TextBox { .. } => {}
        }
    }

    fn paste_files(&mut self,box_id:&str){
        use crate::desktop::clipboard::{self,FilePaste};
        let loose=logical::is_loose_layer(box_id);
        let source=self.cfg.boxes.iter().find(|b| b.id==box_id).and_then(|b|b.active_tab_ref()).map(|tab|&tab.source);
        let organizer=matches!(source,Some(BoxSource::Organizer{..}));
        if !loose && !organizer && !matches!(source,Some(BoxSource::MapFolder{..})){return;}
        let Some(dir)=(if loose {user_desktop_dir()}else{self.resolve_box_dir(box_id)}) else{return;};
        if !clipboard::available(){return;}
        let Ok(paste)=FilePaste::read(self.hwnd) else{
            self.tray.show_balloon_tip("粘贴失败","无法读取剪贴板，请重试。");
            return;
        };
        let mut done=Vec::new();
        for src in &paste.paths{
            let desktop_move=paste.cut && (organizer||loose) && logical::is_desktop(&self.cabinet_layout,src);
            let dest=if desktop_move && src.exists(){Some(src.clone())}else{clipboard::transfer(self.hwnd,src,&dir,paste.cut)};
            if let Some(dest)=dest{
                if paste.cut && &dest!=src {
                    self.remove_item_from_all_organizer_boxes(&src.to_string_lossy());
                    self.cfg.remove_desktop_pinned(&src.to_string_lossy());
                    self.cfg.desktop_icon_positions.remove(&logical::key(src));
                }
                done.push(dest.to_string_lossy().into_owned());
            }
        }
        if done.len()!=paste.paths.len(){
            self.tray.show_balloon_tip("部分项目未粘贴",&format!("已完成 {} / {} 项，请检查路径和权限。",done.len(),paste.paths.len()));
        }else if !done.is_empty(){paste.complete(self.hwnd);}
        if done.is_empty(){return;}
        if organizer {logical::assign(&mut self.cfg,&self.cabinet_layout,box_id,&done);}
        if loose {logical::ungroup_to_desktop(&mut self.cfg,&self.cabinet_layout,&done);}
        self.sync_watchers();
        let _=self.cfg.save();
        self.reload_all_views_cached();
    }

    fn handle_item_command(
        &mut self,
        cmd: ItemMenuCmd,
        box_id: Option<String>,
        paths: Vec<PathBuf>,
    ) {
        if cmd!=ItemMenuCmd::Paste && (paths.is_empty()
            || (paths.iter().any(|p| p.to_string_lossy().starts_with("::{"))
                && !matches!(
                    cmd,
                    ItemMenuCmd::Open
                        | ItemMenuCmd::CopyPath
                        | ItemMenuCmd::MoveOutToDesktop
                        | ItemMenuCmd::Properties
                )))
        {
            return;
        }
        match cmd {
            ItemMenuCmd::Paste=>{
                if let Some(id)=box_id{self.paste_files(&id);}
            }
            ItemMenuCmd::Copy|ItemMenuCmd::Cut=>{
                if let Err(error)=crate::desktop::clipboard::copy(self.hwnd,&paths,cmd==ItemMenuCmd::Cut){
                    self.tray.show_balloon_tip("剪贴板不可用",&error.to_string());
                }
            }
            ItemMenuCmd::Open => {
                for path in &paths {
                    self.cfg.record_item_open(path);
                    open_item(self.hwnd, path);
                }
                let _ = self.cfg.save();
            }
            ItemMenuCmd::OpenAsAdmin => {
                if let Some(path) = paths.first() {
                    open_item_as_admin(self.hwnd, path);
                }
            }
            ItemMenuCmd::OpenInExplorer => {
                if let Some(path) = paths.first() {
                    open_in_explorer(self.hwnd, path);
                }
            }
            ItemMenuCmd::MoveOutToDesktop => {
                let names: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                self.move_items_out_to_desktop(&names);
            }
            ItemMenuCmd::Properties => {
                if let Some(path) = paths.first() {
                    open_properties(self.hwnd, path);
                }
            }
            ItemMenuCmd::CopyPath => {
                let joined = paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                copy_text_to_clipboard(self.hwnd, &joined);
            }
            ItemMenuCmd::Rename => {
                let Some(path) = paths.first() else {
                    return;
                };
                let old_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                if let Some(new_name) = crate::ui::prompt::prompt_rename(self.hwnd,&old_name,path.is_dir())
                {
                    match rename_item(path, &new_name) {
                        Ok(new_path)=>{
                        if let Some(pos)=self.cfg.desktop_icon_positions.remove(&logical::key(path)){
                            self.cfg.desktop_icon_positions.insert(logical::key(&new_path),pos);
                        }
                        logical::rewrite(&mut self.cfg, |s| {
                            if s.eq_ignore_ascii_case(&path.to_string_lossy()) {
                                vec![new_path.to_string_lossy().into_owned()]
                            } else {
                                vec![s.into()]
                            }
                        });
                        let _ = self.cfg.save();
                        if self.cfg.organize.reorganize_on_rename {
                            self.organize_desktop();
                            return;
                        }
                        self.reload_all_views_cached();
                        }
                        Err(error)=>self.tray.show_balloon_tip("重命名失败",&error.to_string()),
                    }
                }
            }
            ItemMenuCmd::DeleteToRecycleBin => {
                use windows::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
                };
                let warning = HSTRING::from(format!(
                    "确实要删除 {} 个原始项目吗？如只需取消分组，请选择“移出盒子”。",
                    paths.len()
                ));
                if unsafe {
                    MessageBoxW(
                        self.hwnd,
                        &warning,
                        w!("删除原文件"),
                        MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
                    )
                } != IDYES
                {
                    return;
                }
                let mut deleted_any = false;
                for path in &paths {
                    if delete_to_recycle_bin(self.hwnd, path) {
                        deleted_any = true;
                        self.remove_item_from_all_organizer_boxes(&path.to_string_lossy());
                    }
                }
                if deleted_any {
                    let _ = self.cfg.save();
                    self.reload_all_views_cached();
                }
            }
        }
    }

    fn remove_item_from_all_organizer_boxes(&mut self, item_name: &str) {
        for b in &mut self.cfg.boxes {
            for tab in &mut b.tabs {
                if let BoxSource::Organizer { ref mut items, .. } = tab.source {
                    items.retain(|n| !n.eq_ignore_ascii_case(item_name));
                }
            }
        }
    }

    fn move_items_out_to_desktop(&mut self, item_names: &[String]) {
        if item_names.is_empty() {
            return;
        }
        logical::ungroup_to_desktop(&mut self.cfg, &self.cabinet_layout, item_names);
        self.sync_watchers();
        let _ = self.cfg.save();
        self.reload_all_views_cached();
    }

    fn organize_desktop(&mut self) {
        self.netscreen_hidden = false;
        self.cfg.general.show_boxes = true;
        let (desktop, _) = logical::scan(&self.cabinet_layout, &mut self.cfg);
        let assigned = logical::members(&self.cfg);
        let exe = std::env::current_exe().ok();
        // Map rule_tag -> (box_idx, tab_idx)
        let mut tag_targets: HashMap<String, (usize, usize)> = HashMap::new();
        for (bi, b) in self.cfg.boxes.iter().enumerate() {
            for (ti, tab) in b.tabs.iter().enumerate() {
                if let BoxSource::Organizer {
                    rule_tag: Some(ref tag),
                    ..
                } = tab.source
                {
                    tag_targets.entry(tag.clone()).or_insert((bi, ti));
                }
            }
        }

        for item in &desktop {
            let key = logical::key(&item.path);
            if assigned.contains(&key)
                || self.cfg.is_desktop_pinned(&key)
                || protects_launcher(&item.path, exe.as_deref())
            {
                continue;
            }
            if let Some(rule) = classify_item_with_options(
                item,
                &self.cfg.categories,
                self.cfg.organize.organize_hidden_files,
                self.cfg.organize.treat_folder_link_as_folder,
            ) {
                if let Some(&(bi, ti)) = tag_targets.get(&rule.tag) {
                    if let BoxSource::Organizer { items, .. } =
                        &mut self.cfg.boxes[bi].tabs[ti].source
                    {
                        items.push(item.path.to_string_lossy().into_owned());
                    }
                }
            }
        }
        let _ = self.cfg.save();
        self.reload_all_views_cached();
        self.sync_boxes_z_order();
    }

    fn reload_all_views(&mut self) {
        NATIVE_POLL_EPOCH.fetch_add(1, Ordering::AcqRel);
        let spec = logical::read_native_desktop_view_spec();
        self.reload_all_views_with_snapshot(spec, logical::virtual_items().ok());
    }

    fn reload_all_views_cached(&mut self) {
        self.reload_all_views_with_snapshot(
            self.cached_native_spec.clone(), self.cached_virtual_items.clone(),
        );
        if self.should_poll_native_spec && !self.layer_ready {
            spawn_native_view_poll(self.hwnd, None, self.visibility.host, true);
        }
    }

    fn reload_all_views_with_snapshot(
        &mut self,
        desktop_spec: logical::DesktopViewSpec,
        virtual_items: Option<Vec<DesktopItem>>,
    ) {
        NATIVE_POLL_EPOCH.fetch_add(1, Ordering::AcqRel);
        let (desktop, changed) = logical::scan(&self.cabinet_layout, &mut self.cfg);
        if changed {
            let _ = self.cfg.save();
        }
        self.desktop_items = desktop;
        let mut index: HashMap<_, _> = self
            .desktop_items
            .iter()
            .map(|it| (logical::key(&it.path), it.clone()))
            .collect();
        let assigned = logical::members(&self.cfg);
        let grouped = self
            .desktop_items
            .iter()
            .any(|it| assigned.contains(&logical::key(&it.path)))
            || assigned.iter().any(|s| s.starts_with("::{"));
        let mut boxes_snapshot = self.cfg.boxes.clone();
        let mut loose = Vec::new();
        let mut desktop_layers = HashMap::new();
        let mut all_loose_positions = HashMap::new();
        self.cached_virtual_items = virtual_items.clone();
        self.cached_native_spec = desktop_spec.clone();
        self.last_native_view_fp = Some(desktop_spec.fingerprint());
        self.layer_ready = false;
        self.should_poll_native_spec =
            grouped && self.cfg.general.show_boxes && self.visibility.initial;
        if self.should_poll_native_spec {
            if let Some(virtuals) = virtual_items {
                for item in virtuals {
                    let k = logical::key(&item.path);
                    if assigned.contains(&k) {
                        index.insert(k, item);
                    } else {
                        loose.push(item);
                    }
                }
                loose.extend(
                    self.desktop_items
                        .iter()
                        .filter(|it| !it.is_hidden && !assigned.contains(&logical::key(&it.path)))
                        .cloned(),
                );
                logical::merge_shortcuts(&mut loose, &self.cabinet_layout);
                sort_items_with_counts(&mut loose, crate::config::SortKind::Name, true, &self.cfg.open_counts);
                if let Some(layers) = logical::loose_layers(&self.cfg, loose, &desktop_spec) {
                    for layer in layers {
                        for (path, rel) in &layer.positions {
                            all_loose_positions.insert(
                                logical::key(path),
                                [layer.window.x + rel[0], layer.window.y + rel[1]],
                            );
                        }
                        desktop_layers.insert(layer.window.id.clone(), (layer.items, layer.positions));
                        boxes_snapshot.push(layer.window);
                    }
                    self.layer_ready = true;
                }
            }
        }
        self.cached_loose_positions = all_loose_positions;
        // Remove windows for deleted boxes
        let active_ids: HashSet<String> = boxes_snapshot.iter().map(|b| b.id.clone()).collect();
        self.box_windows.retain(|id, _| active_ids.contains(id));

        let all_box_rects: Vec<(String, String, RECT)> = self
            .cfg
            .boxes
            .iter()
            .map(|b| {
                (
                    b.id.clone(),
                    b.title().to_string(),
                    RECT {
                        left: b.x,
                        top: b.y,
                        right: b.x + b.width,
                        bottom: b.y + crate::ui::box_window::effective_height(b, false),
                    },
                )
            })
            .collect();

        let mut quick_items: Vec<DesktopItem> = self.desktop_items.clone();
        logical::merge_shortcuts(&mut quick_items, &self.cabinet_layout);
        let mut quick_icons: HashMap<PathBuf, Arc<IconBitmap>> = HashMap::new();

        for b in boxes_snapshot {
            let mut items = Vec::new();
            if let Some(tab) = b.active_tab_ref() {
                match &tab.source {
                    BoxSource::Organizer { items: names, .. } => {
                        items = logical::rows(names, &index, &self.cabinet_layout);
                    }
                    BoxSource::MapFolder {
                        root_path,
                        current_subpath,
                    } => {
                        let (dir, has_parent) = match current_subpath {
                            Some(sub) => (root_path.join(sub), true),
                            None => (root_path.clone(), false),
                        };
                        items = enumerate_folder_items(&dir, has_parent);
                        for it in &items {
                            if !it.is_virtual {
                                quick_items.push(it.clone());
                            }
                        }
                    }
                    BoxSource::Recent => {
                        let recent = enumerate_recent_items(40);
                        items = if recent.is_empty() {
                            self.desktop_items.clone()
                        } else {
                            recent
                        };
                    }
                    BoxSource::TextBox { .. } => {}
                }
            }

            let is_loose = logical::is_loose_layer(&b.id);
            let (items, desktop_positions) = if let Some(layer) = desktop_layers.remove(&b.id) {
                layer
            } else {
                sort_items_with_counts(&mut items, b.sort_kind, b.sort_asc, &self.cfg.open_counts);
                (items, HashMap::new())
            };

            let icon_px = if is_loose {
                desktop_spec.icon_px
            } else {
                match b.view_mode {
                    crate::config::ViewMode::Icon => b.icon_size.pixel_size(),
                    crate::config::ViewMode::List => 22,
                }
            };
            let mut icons = HashMap::new();
            for it in &items {
                if let Some(bmp) = self.icon_cache.get_or_load(&it.path, icon_px, it.is_dir) {
                    icons.insert(it.path.clone(), bmp);
                }
            }

            let others: Vec<(String, String, RECT)> = all_box_rects
                .iter()
                .filter(|(id, _, _)| *id != b.id)
                .cloned()
                .collect();

            if let Some(win) = self.box_windows.get(&b.id) {
                win.update_data(
                    b,
                    &self.cfg,
                    self.peek_topmost,
                    others,
                    (
                        items,
                        desktop_positions,
                        desktop_spec.clone(),
                        self.cached_loose_positions.clone(),
                    ),
                    icons,
                );
            } else if let Some(win) = BoxWindow::create(
                b.clone(),
                &self.cfg,
                self.peek_topmost,
                self.dispatcher.clone(),
            ) {
                win.update_data(
                    b.clone(),
                    &self.cfg,
                    self.peek_topmost,
                    others,
                    (
                        items,
                        desktop_positions,
                        desktop_spec.clone(),
                        self.cached_loose_positions.clone(),
                    ),
                    icons,
                );
                self.box_windows.insert(b.id, win);
            }
        }

        if let Some(ref qb) = self.quick_box {
            for it in &quick_items {
                if let Some(bmp) = self.icon_cache.get_or_load(&it.path, 36, it.is_dir) {
                    quick_icons.insert(it.path.clone(), bmp);
                }
            }
            qb.update_items(self.cfg.quick_box.clone(), quick_items, quick_icons);
        }
        self.layer_ready &= active_ids
            .iter()
            .all(|id| self.box_windows.get(id).is_some_and(BoxWindow::presented));
        if !self.layer_ready && grouped && self.cfg.general.show_boxes && self.visibility.initial {
            crate::log_warn!("Desktop layer unavailable. Keeping Explorer icons visible");
        }
        self.apply_hide_desktop_icons();
        self.icon_cache.retain_in_use();
        if self.netscreen_hidden {
            for win in self.box_windows.values() {
                win.set_visible(false);
            }
        }
    }

    fn sync_watchers(&mut self) {
        let mut dirs = Vec::new();
        if let Some(ud) = user_desktop_dir() {
            dirs.push(ud);
        }
        if let Some(pd) = public_desktop_dir() {
            dirs.push(pd);
        }
        for s in logical::members(&self.cfg) {
            if let Some(parent) = std::path::Path::new(&s).parent() {
                if parent.is_absolute()
                    && !dirs.iter().any(|d| logical::key(d) == logical::key(parent))
                {
                    dirs.push(parent.to_owned());
                }
            }
        }
        for b in &self.cfg.boxes {
            for t in &b.tabs {
                if let BoxSource::MapFolder { root_path, .. } = &t.source {
                    if !dirs.contains(root_path) {
                        dirs.push(root_path.clone());
                    }
                }
            }
        }
        self.watcher.set_directories(dirs);
    }

    fn on_double_click_desktop(&mut self, packed_xy: usize) {
        let x = (packed_xy & 0xFFFF) as i16 as i32;
        let y = ((packed_xy >> 16) & 0xFFFF) as i16 as i32;

        // Only treat visible own windows (boxes or QuickBox) as blocking rects so hidden boxes
        // in netscreen mode never create dead zones that block double-click wake-up.
        let mut inside_visible_box = false;
        let click_pt = POINT { x, y };
        for win in self.box_windows.values() {
            if win.hit_test_screen_point(click_pt) {
                inside_visible_box = true;
                break;
            }
        }
        if !inside_visible_box {
            if let Some(ref qb) = self.quick_box {
                if qb.is_visible() {
                    let mut rc = RECT::default();
                    if unsafe { GetWindowRect(qb.hwnd(), &mut rc).is_ok() }
                        && x >= rc.left
                        && x < rc.right
                        && y >= rc.top
                        && y < rc.bottom
                    {
                        inside_visible_box = true;
                    }
                }
            }
        }

        let hit = if !inside_visible_box && self.cfg.general.double_click_hide_icons {
            hit_test_desktop_point(POINT { x, y })
        } else {
            DesktopPointHit::NotDesktop
        };

        let decision = decide_desktop_double_click(
            self.cfg.general.double_click_hide_icons,
            inside_visible_box,
            hit,
            self.netscreen_hidden,
            self.cfg.general.show_boxes,
        );
        crate::log_info!(
            "Desktop double-click at ({x},{y}) inside_box={inside_visible_box} hit={hit:?} toggle={} netscreen={}",
            decision.should_toggle,
            decision.next_netscreen_hidden
        );
        if !decision.should_toggle {
            return;
        }

        // Restore whichever icon layer was active before the double click.
        self.peek_topmost = false;
        self.netscreen_hidden = decision.next_netscreen_hidden;
        if decision.next_netscreen_hidden {
            DESKTOP_MARQUEE_ACTIVE.store(false, Ordering::Release);
            self.desktop_marquee = None;
            for win in self.box_windows.values() {
                win.set_visible(false);
            }
            self.apply_hide_desktop_icons();
        } else {
            self.apply_hide_desktop_icons();
            if decision.show_boxes_windows {
                for win in self.box_windows.values() {
                    win.set_peek_topmost(false);
                    win.set_visible(true);
                }
                self.sync_boxes_z_order();
            }
        }
    }

    fn on_desktop_mouse(&mut self, kind: usize, packed_xy: isize) {
        let pt = POINT {
            x: (packed_xy & 0xFFFF) as i16 as i32,
            y: ((packed_xy >> 16) & 0xFFFF) as i16 as i32,
        };
        match kind {
            0 => {
                // Mouse down: clear previous marquee and start a new one only on blank desktop.
                DESKTOP_MARQUEE_ACTIVE.store(false, Ordering::Release);
                self.desktop_marquee = None;
                if !self.layer_ready || self.netscreen_hidden {
                    return;
                }
                let mut inside_visible_box = false;
                for win in self.box_windows.values() {
                    if win.hit_test_screen_point(pt) {
                        inside_visible_box = true;
                        break;
                    }
                }
                if !inside_visible_box {
                    if let Some(ref qb) = self.quick_box {
                        if qb.is_visible() {
                            let mut rc = RECT::default();
                            if unsafe { GetWindowRect(qb.hwnd(), &mut rc).is_ok() }
                                && pt.x >= rc.left
                                && pt.x < rc.right
                                && pt.y >= rc.top
                                && pt.y < rc.bottom
                            {
                                inside_visible_box = true;
                            }
                        }
                    }
                }
                if inside_visible_box {
                    return;
                }
                if hit_test_desktop_point(pt) != DesktopPointHit::DesktopBlank {
                    return;
                }
                let (ctrl, shift) = unsafe {
                    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
                    (
                        ((GetAsyncKeyState(0x11) as u16) & 0x8000) != 0,
                        ((GetAsyncKeyState(0x10) as u16) & 0x8000) != 0,
                    )
                };
                if !ctrl && !shift {
                    for (id, win) in &self.box_windows {
                        if logical::is_loose_layer(id) {
                            win.clear_selection();
                        }
                    }
                }
                let mut base_selected = HashMap::new();
                for (id, win) in &self.box_windows {
                    if logical::is_loose_layer(id) {
                        base_selected.insert(id.clone(), win.selected_paths_snapshot());
                    }
                }
                if base_selected.is_empty() {
                    return;
                }
                self.desktop_marquee = Some(DesktopMarquee {
                    start: pt,
                    cur: pt,
                    ctrl,
                    shift,
                    moved: false,
                    last_render_ms: 0,
                    base_selected,
                    overlay: None,
                });
                DESKTOP_MARQUEE_ACTIVE.store(true, Ordering::Release);
            }
            1 => {
                let Some(ref mut mq) = self.desktop_marquee else {
                    DESKTOP_MARQUEE_ACTIVE.store(false, Ordering::Release);
                    return;
                };
                mq.cur = pt;
                if !mq.moved
                    && ((pt.x - mq.start.x).abs() > 4 || (pt.y - mq.start.y).abs() > 4)
                {
                    mq.moved = true;
                }
                if !mq.moved {
                    return;
                }
                let now_ms =
                    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
                if now_ms.saturating_sub(mq.last_render_ms) < 10 {
                    return;
                }
                mq.last_render_ms = now_ms;
                let sel_rc = RECT {
                    left: mq.start.x.min(mq.cur.x),
                    top: mq.start.y.min(mq.cur.y),
                    right: mq.start.x.max(mq.cur.x),
                    bottom: mq.start.y.max(mq.cur.y),
                };
                if mq.overlay.is_none() {
                    mq.overlay = MarqueeOverlayWindow::new();
                }
                if let Some(ref mut ov) = mq.overlay {
                    ov.update_rect(sel_rc);
                }
                let empty = HashSet::new();
                for (id, win) in &self.box_windows {
                    if logical::is_loose_layer(id) {
                        let base = mq.base_selected.get(id).unwrap_or(&empty);
                        let _ = win.apply_screen_marquee(sel_rc, mq.ctrl, mq.shift, base);
                    }
                }
            }
            _ => {
                DESKTOP_MARQUEE_ACTIVE.store(false, Ordering::Release);
                if let Some(mq) = self.desktop_marquee.take() {
                    if mq.moved {
                        let sel_rc = RECT {
                            left: mq.start.x.min(mq.cur.x),
                            top: mq.start.y.min(mq.cur.y),
                            right: mq.start.x.max(mq.cur.x),
                            bottom: mq.start.y.max(mq.cur.y),
                        };
                        let empty = HashSet::new();
                        let mut first_selected_id: Option<String> = None;
                        for (id, win) in &self.box_windows {
                            if logical::is_loose_layer(id) {
                                let base = mq.base_selected.get(id).unwrap_or(&empty);
                                let count =
                                    win.apply_screen_marquee(sel_rc, mq.ctrl, mq.shift, base);
                                if count > 0 && first_selected_id.is_none() {
                                    first_selected_id = Some(id.clone());
                                }
                            }
                        }
                        if let Some(id) = first_selected_id {
                            if let Some(win) = self.box_windows.get(&id) {
                                win.focus_for_keyboard();
                            }
                        }
                    }
                }
            }
        }
    }

    fn on_display_change(&mut self) {
        if !self.cfg.advanced.handle_display_change {
            return;
        }
        let env = current_display_environment();
        if self.cfg.sync_display_profile(&env) {
            let _ = self.cfg.save();
            self.reload_all_views_cached();
        }
    }

    fn current_map_subpath(&self, box_id: &str) -> Option<PathBuf> {
        self.cfg
            .boxes
            .iter()
            .find(|b| b.id == box_id)
            .and_then(|b| b.active_tab_ref())
            .and_then(|t| match &t.source {
                BoxSource::MapFolder {
                    current_subpath, ..
                } => current_subpath.clone(),
                _ => None,
            })
    }

    fn set_map_subpath_no_history(&mut self, box_id: &str, new_subpath: Option<PathBuf>) {
        if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
            if let Some(tab) = b.active_tab_mut() {
                if let BoxSource::MapFolder {
                    ref mut current_subpath,
                    ..
                } = tab.source
                {
                    *current_subpath = new_subpath;
                    let _ = self.cfg.save();
                }
            }
        }
        self.reload_all_views_cached();
    }

    fn check_text_reminders(&mut self) {
        let now = chrono::Local::now().naive_local();
        let mut fired: Vec<String> = Vec::new();
        let mut changed = false;

        for b in &mut self.cfg.boxes {
            for tab in &mut b.tabs {
                if let BoxSource::TextBox { ref mut items } = tab.source {
                    for note in items.iter_mut() {
                        let Some(ref rem_str) = note.remind_at else {
                            continue;
                        };
                        let Ok(due) =
                            chrono::NaiveDateTime::parse_from_str(rem_str, "%Y-%m-%d %H:%M")
                        else {
                            continue;
                        };
                        if now >= due {
                            fired.push(note.text.clone());
                            changed = true;
                            note.remind_at =
                                next_reminder(due, now, note.repeat, &mut note.monthly_day)
                                    .map(|next| next.format("%Y-%m-%d %H:%M").to_string());
                        }
                    }
                }
            }
        }

        if changed {
            let _ = self.cfg.save();
            for text in fired {
                self.tray.show_balloon_tip("您的事项到时间啦！", &text);
            }
            self.reload_all_views_cached();
        }
    }
}

// Fire overdue reminders once, then advance directly to the next future occurrence.
fn next_reminder(
    due: chrono::NaiveDateTime,
    now: chrono::NaiveDateTime,
    repeat: TextRepeat,
    monthly_day: &mut Option<u32>,
) -> Option<chrono::NaiveDateTime> {
    use chrono::{Datelike, Days, Months};
    match repeat {
        TextRepeat::Once => None,
        TextRepeat::Daily | TextRepeat::Weekly => {
            let step = if repeat == TextRepeat::Daily { 1 } else { 7 };
            let days = (now - due).num_days();
            due.checked_add_days(Days::new(((days / step + 1) * step) as u64))
        }
        TextRepeat::Monthly => {
            let day = *monthly_day.get_or_insert(due.day());
            let in_month = |first: chrono::NaiveDate| {
                let last = first.checked_add_months(Months::new(1))?.pred_opt()?;
                Some(
                    first
                        .with_day(day.clamp(1, last.day()))?
                        .and_time(due.time()),
                )
            };
            let first = now.date().with_day(1)?;
            let candidate = in_month(first)?;
            if candidate > now {
                Some(candidate)
            } else {
                in_month(first.checked_add_months(Months::new(1))?)
            }
        }
    }
}

fn parse_reminder_input(raw: &str) -> Option<(String, TextRepeat)> {
    let mut repeat = TextRepeat::Once;
    let mut time_part = raw.trim();
    if let Some((left, right)) = raw.rsplit_once('/') {
        time_part = left.trim();
        let r = right.trim();
        if r.contains("每天") || r.eq_ignore_ascii_case("daily") {
            repeat = TextRepeat::Daily;
        } else if r.contains("每周") || r.eq_ignore_ascii_case("weekly") {
            repeat = TextRepeat::Weekly;
        } else if r.contains("每月") || r.eq_ignore_ascii_case("monthly") {
            repeat = TextRepeat::Monthly;
        }
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(time_part, "%Y-%m-%d %H:%M") {
        return Some((dt.format("%Y-%m-%d %H:%M").to_string(), repeat));
    }
    if let Ok(t) = chrono::NaiveTime::parse_from_str(time_part, "%H:%M") {
        let today = chrono::Local::now().date_naive();
        let mut dt = today.and_time(t);
        if dt <= chrono::Local::now().naive_local() {
            dt += chrono::Duration::days(1);
        }
        return Some((dt.format("%Y-%m-%d %H:%M").to_string(), repeat));
    }
    None
}

fn spawn_native_view_poll(
    hwnd: HWND,
    prev_fp: Option<(i32, i32, i32, bool, bool, u64)>,
    host: usize,
    force_retry: bool,
) {
    if host == 0 {
        return;
    }
    let started = std::time::Instant::now();
    {
        let Ok(mut active) = NATIVE_POLL_IN_FLIGHT.lock() else { return };
        if let Some((previous_host, since)) = *active {
            if previous_host == host && since.elapsed() < std::time::Duration::from_secs(10) {
                return;
            }
            NATIVE_POLL_EPOCH.fetch_add(1, Ordering::AcqRel);
        }
        *active = Some((host, started));
    }
    let epoch = NATIVE_POLL_EPOCH.load(Ordering::Acquire);
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });
        let spec = logical::read_native_desktop_view_spec();
        if (force_retry || prev_fp != Some(spec.fingerprint()))
            && NATIVE_POLL_EPOCH.load(Ordering::Acquire) == epoch
        {
            let virtual_items = logical::virtual_items().ok();
            if NATIVE_POLL_EPOCH.load(Ordering::Acquire) == epoch {
                if let Ok(mut guard) = PENDING_NATIVE_SPEC.lock() {
                    if NATIVE_POLL_EPOCH.load(Ordering::Acquire) == epoch {
                        *guard = Some(NativeDesktopSnapshot {
                            spec,
                            virtual_items,
                            host,
                            epoch,
                        });
                    }
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_APP_NATIVE_SPEC,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        if let Ok(mut active) = NATIVE_POLL_IN_FLIGHT.lock() {
            if *active == Some((host, started)) {
                *active = None;
            }
        }
    });
}

fn copy_text_to_clipboard(hwnd: HWND, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(hwnd).is_ok() {
            let _ = EmptyClipboard();
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), ptr.cast(), bytes);
                    let _ = GlobalUnlock(hmem);
                    let _ = SetClipboardData(
                        CF_UNICODETEXT_VAL,
                        windows::Win32::Foundation::HANDLE(hmem.0),
                    );
                }
            }
            let _ = CloseClipboard();
        }
    }
}

fn register_controller_class() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(controller_wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("RustCoodeskControllerWnd"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
}

fn create_controller_window() -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        CreateWindowExW(
            Default::default(),
            w!("RustCoodeskControllerWnd"),
            w!("RustCoodeskController"),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    }
}

unsafe extern "system" fn win_event_fg_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if !matches!(
        event,
        EVENT_SYSTEM_FOREGROUND
            | EVENT_SYSTEM_SWITCHEND
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MINIMIZEEND
            | EVENT_SYSTEM_DESKTOPSWITCH
    ) {
        return;
    }
    let ctrl = CONTROLLER_HWND.load(Ordering::Relaxed);
    if ctrl != 0
        && PENDING_ZORDER_SYNC
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        let ok = unsafe {
            PostMessageW(
                HWND(ctrl as *mut _),
                WM_APP_FOREGROUND_CHANGED,
                WPARAM(0),
                LPARAM(0),
            )
            .is_ok()
        };
        if !ok {
            PENDING_ZORDER_SYNC.store(false, Ordering::Release);
        }
    }
}

unsafe extern "system" fn controller_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut AppRuntime
    };

    if !ptr.is_null() {
        let app = unsafe { &mut *ptr };
        match msg {
            WM_APP_ACTION => {
                app.drain_actions();
                return LRESULT(0);
            }
            WM_APP_FS_CHANGED => {
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_DEBOUNCE_FS, 280, None);
                }
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_DEBOUNCE_FS => {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_DEBOUNCE_FS);
                }
                if app.cfg.organize.realtime_arrange && app.cfg.general.show_boxes {
                    app.organize_desktop();
                } else {
                    app.reload_all_views_cached();
                }
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_RETRY_HIDE_ICONS => {
                app.hide_retry_count = app.hide_retry_count.saturating_add(1);
                app.apply_hide_desktop_icons();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_ZORDER_SETTLE => {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_ZORDER_SETTLE);
                }
                app.sync_boxes_z_order();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_WATCHDOG_ZORDER => {
                let host = crate::desktop::host::find_desktop_handles(false)
                    .list_view
                    .0 as usize;
                if host != 0 && host != app.visibility.host {
                    NATIVE_POLL_EPOCH.fetch_add(1, Ordering::AcqRel);
                    app.visibility.host = host;
                    app.cached_virtual_items = None;
                    app.last_native_view_fp = None;
                    spawn_native_view_poll(hwnd, None, host, true);
                } else {
                    if app.layer_ready || app.netscreen_hidden {
                        app.apply_hide_desktop_icons();
                    }
                    if app.should_poll_native_spec && !app.netscreen_hidden {
                        app.native_poll_ticks = app.native_poll_ticks.wrapping_add(1);
                        if app.native_poll_ticks.is_multiple_of(3) {
                            let prev_fp = app.last_native_view_fp;
                            let force_retry = !app.layer_ready;
                            spawn_native_view_poll(hwnd, prev_fp, app.visibility.host, force_retry);
                        }
                    }
                }
                if !app.display_change_pending && app.cfg.advanced.handle_display_change {
                    let env = current_display_environment();
                    if !app.cfg.active_display_profile.is_empty()
                        && env.profile_key != app.cfg.active_display_profile
                    {
                        app.on_display_change();
                    }
                }
                app.sync_boxes_z_order();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_DISPLAY_CHANGE => {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_DISPLAY_CHANGE);
                }
                app.display_change_pending = false;
                app.on_display_change();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_REMINDER_CHECK => {
                app.check_text_reminders();
                return LRESULT(0);
            }
            WM_APP_NATIVE_SPEC => {
                let snap_opt = PENDING_NATIVE_SPEC.lock().ok().and_then(|mut g| g.take());
                if let Some(snap) = snap_opt {
                    if snap.epoch == NATIVE_POLL_EPOCH.load(Ordering::Acquire)
                        && snap.host != 0
                        && snap.host == app.visibility.host
                        && snap.host == crate::desktop::host::find_desktop_handles(false).list_view.0 as usize
                        && (!app.layer_ready
                            || app.last_native_view_fp != Some(snap.spec.fingerprint()))
                    {
                        app.reload_all_views_with_snapshot(snap.spec, snap.virtual_items);
                    }
                }
                return LRESULT(0);
            }
            WM_APP_DOUBLE_ALT => {
                if app.cfg.quick_box.enabled && app.cfg.quick_box.double_alt_toggle {
                    app.handle_action(AppAction::ToggleQuickBox);
                }
                return LRESULT(0);
            }
            WM_APP_DOUBLE_CLICK_DESKTOP => {
                app.on_double_click_desktop(wparam.0);
                return LRESULT(0);
            }
            WM_APP_DESKTOP_MOUSE => {
                app.on_desktop_mouse(wparam.0, lparam.0);
                return LRESULT(0);
            }
            WM_APP_FOREGROUND_CHANGED => {
                PENDING_ZORDER_SYNC.store(false, Ordering::Release);
                app.sync_boxes_z_order();
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_ZORDER_SETTLE, 140, None);
                }
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                app.display_change_pending = true;
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_DISPLAY_CHANGE, 320, None);
                }
                return LRESULT(0);
            }
            WM_HOTKEY => {
                match wparam.0 as i32 {
                    HOTKEY_ID_QUICK => app.handle_action(AppAction::ToggleQuickBox),
                    HOTKEY_ID_PEEK => app.handle_action(AppAction::TogglePeekTopmost),
                    HOTKEY_ID_ORGANIZE => app.handle_action(AppAction::OrganizeDesktop),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_APP_TRAY => {
                let mouse_msg = (lparam.0 & 0xFFFF) as u32;
                if mouse_msg == WM_RBUTTONUP {
                    let qb_vis = app
                        .quick_box
                        .as_ref()
                        .map(|q| q.is_visible())
                        .unwrap_or(false);
                    app.tray.show_menu(
                        app.cfg.general.show_boxes,
                        app.peek_topmost,
                        qb_vis,
                        app.cfg.advanced.show_text_box_entry,
                        &app.dispatcher,
                    );
                } else if mouse_msg == WM_LBUTTONUP {
                    app.handle_action(AppAction::TogglePeekTopmost);
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                app.handle_action(AppAction::ExitApp);
                return LRESULT(0);
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
    }

    let _ = (ScreenToClient::<HWND>, HSTRING::new, SW_HIDE, SW_SHOW);
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoubleClickToggleState {
    pub show_boxes: bool,
    pub hide_desktop_icons: bool,
    pub restore_native_icons_on_unhide: bool,
    pub native_icons_visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopDoubleClickDecision {
    pub should_toggle: bool,
    pub next_netscreen_hidden: bool,
    pub show_boxes_windows: bool,
    pub show_native_desktop_icons: bool,
}

/// Evaluates how a desktop double-click should behave across states:
/// - double-clicking a desktop icon, a visible box, or another application never toggles netscreen;
/// - double-clicking blank desktop space toggles netscreen while respecting `show_boxes_cfg`.
pub fn decide_desktop_double_click(
    enabled: bool,
    inside_visible_box: bool,
    hit: DesktopPointHit,
    netscreen_hidden: bool,
    show_boxes_cfg: bool,
) -> DesktopDoubleClickDecision {
    if !enabled || inside_visible_box || hit != DesktopPointHit::DesktopBlank {
        return DesktopDoubleClickDecision {
            should_toggle: false,
            next_netscreen_hidden: netscreen_hidden,
            show_boxes_windows: show_boxes_cfg && !netscreen_hidden,
            show_native_desktop_icons: !netscreen_hidden,
        };
    }

    let next_hidden = !netscreen_hidden;
    DesktopDoubleClickDecision {
        should_toggle: true,
        next_netscreen_hidden: next_hidden,
        show_boxes_windows: !next_hidden && show_boxes_cfg,
        show_native_desktop_icons: !next_hidden,
    }
}

/// Computes box visibility toggle state under per-icon cabinet separation:
/// native desktop remains visible (`hide_desktop_icons == false`) so unboxed items stay on desktop.
pub fn compute_show_boxes_toggle(current_show_boxes: bool) -> (bool, bool) {
    let next_show = !current_show_boxes;
    (next_show, false)
}

pub fn compute_double_click_toggle(
    show_boxes: bool,
    hide_desktop_icons: bool,
    restore_native_icons_on_unhide: bool,
) -> DoubleClickToggleState {
    if show_boxes {
        DoubleClickToggleState {
            show_boxes: false,
            hide_desktop_icons,
            restore_native_icons_on_unhide: !hide_desktop_icons,
            native_icons_visible: false,
        }
    } else {
        DoubleClickToggleState {
            show_boxes: true,
            hide_desktop_icons,
            restore_native_icons_on_unhide: false,
            native_icons_visible: restore_native_icons_on_unhide || !hide_desktop_icons,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_toggle_keeps_native_icons_hidden_when_reopening_boxes() {
        // Default Coodesker mode: boxes visible, native desktop icons hidden
        let first = compute_double_click_toggle(true, true, false);
        assert!(!first.show_boxes);
        assert!(first.hide_desktop_icons);
        assert!(!first.restore_native_icons_on_unhide);
        assert!(!first.native_icons_visible);

        // Second double-click reopens boxes ONLY; native desktop icons remain hidden
        let second = compute_double_click_toggle(
            first.show_boxes,
            first.hide_desktop_icons,
            first.restore_native_icons_on_unhide,
        );
        assert!(second.show_boxes);
        assert!(second.hide_desktop_icons);
        assert!(!second.restore_native_icons_on_unhide);
        assert!(!second.native_icons_visible);
    }

    #[test]
    fn double_click_toggle_restores_native_icons_only_if_previously_shown() {
        // User explicitly kept native icons visible (`hide_desktop_icons == false`)
        let first = compute_double_click_toggle(true, false, false);
        assert!(!first.show_boxes);
        assert!(!first.hide_desktop_icons);
        assert!(first.restore_native_icons_on_unhide);
        assert!(!first.native_icons_visible);

        let second = compute_double_click_toggle(
            first.show_boxes,
            first.hide_desktop_icons,
            first.restore_native_icons_on_unhide,
        );
        assert!(second.show_boxes);
        assert!(!second.hide_desktop_icons);
        assert!(!second.restore_native_icons_on_unhide);
        assert!(second.native_icons_visible);
    }

    #[test]
    fn show_boxes_toggle_keeps_native_desktop_visible_for_unboxed_items() {
        // Under per-icon cabinet separation, toggling boxes never hides the native SysListView32.
        assert_eq!(compute_show_boxes_toggle(true), (false, false));
        assert_eq!(compute_show_boxes_toggle(false), (true, false));
    }

    #[test]
    fn pinned_whitelist_survives_roundtrip_and_clears_cleanly() {
        let mut cfg = AppConfig::default();
        cfg.add_desktop_pinned("C.png");
        cfg.add_desktop_pinned("c.png");
        assert_eq!(cfg.desktop_pinned_items.len(), 1);
        assert!(cfg.is_desktop_pinned("C.PNG"));

        cfg.remove_desktop_pinned("c.png");
        assert!(!cfg.is_desktop_pinned("C.png"));

        cfg.add_desktop_pinned("StayA.txt");
        cfg.add_desktop_pinned("StayB.lnk");
        cfg.clear_desktop_pinned();
        assert!(cfg.desktop_pinned_items.is_empty());
    }

    #[test]
    fn desktop_double_click_respects_all_states() {
        // 1. Double-click on a desktop icon opens the app without hiding icons/boxes
        let on_icon =
            decide_desktop_double_click(true, false, DesktopPointHit::DesktopIcon, false, true);
        assert!(!on_icon.should_toggle);
        assert!(!on_icon.next_netscreen_hidden);
        assert!(on_icon.show_boxes_windows);
        assert!(on_icon.show_native_desktop_icons);

        // 2. Double-click inside a visible organizer box (collapse/open item) never toggles netscreen
        let in_box =
            decide_desktop_double_click(true, true, DesktopPointHit::DesktopBlank, false, true);
        assert!(!in_box.should_toggle);
        assert!(in_box.show_boxes_windows);

        // 3. Double-click in another application / File Explorer never triggers netscreen
        let other_app =
            decide_desktop_double_click(true, false, DesktopPointHit::NotDesktop, false, true);
        assert!(!other_app.should_toggle);
        assert!(other_app.show_boxes_windows);

        // 4. Normal visible state + double-click on blank desktop -> enters netscreen (hides boxes & C)
        let hide =
            decide_desktop_double_click(true, false, DesktopPointHit::DesktopBlank, false, true);
        assert!(hide.should_toggle);
        assert!(hide.next_netscreen_hidden);
        assert!(!hide.show_boxes_windows);
        assert!(!hide.show_native_desktop_icons);

        // 5. Netscreen active + double-click anywhere on blank desktop (even over hidden box rect) -> restores boxes & C
        let wake =
            decide_desktop_double_click(true, false, DesktopPointHit::DesktopBlank, true, true);
        assert!(wake.should_toggle);
        assert!(!wake.next_netscreen_hidden);
        assert!(wake.show_boxes_windows);
        assert!(wake.show_native_desktop_icons);

        // 6. Boxes turned off by user (show_boxes_cfg = false): toggles only native icons without popping boxes back
        let hide_native_only =
            decide_desktop_double_click(true, false, DesktopPointHit::DesktopBlank, false, false);
        assert!(hide_native_only.should_toggle);
        assert!(hide_native_only.next_netscreen_hidden);
        assert!(!hide_native_only.show_boxes_windows);
        assert!(!hide_native_only.show_native_desktop_icons);

        let show_native_only =
            decide_desktop_double_click(true, false, DesktopPointHit::DesktopBlank, true, false);
        assert!(show_native_only.should_toggle);
        assert!(!show_native_only.next_netscreen_hidden);
        assert!(!show_native_only.show_boxes_windows);
        assert!(show_native_only.show_native_desktop_icons);

        // 7. Feature disabled in settings -> double-click on blank desktop never toggles
        let disabled =
            decide_desktop_double_click(false, false, DesktopPointHit::DesktopBlank, false, true);
        assert!(!disabled.should_toggle);
    }

    #[test]
    fn monthly_reminders_preserve_day_across_short_months_and_restart() {
        let dt = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        let mut note: TextNoteItem =
            serde_json::from_str(r#"{"id":"1","text":"test","repeat":"Monthly"}"#).unwrap();
        let jan = dt("2028-01-31 08:20");
        let feb = next_reminder(jan, jan, note.repeat, &mut note.monthly_day).unwrap();
        assert_eq!(feb, dt("2028-02-29 08:20"));
        let mut saved: TextNoteItem =
            serde_json::from_str(&serde_json::to_string(&note).unwrap()).unwrap();
        assert_eq!(
            next_reminder(feb, feb, saved.repeat, &mut saved.monthly_day),
            Some(dt("2028-03-31 08:20"))
        );
        assert_eq!(
            next_reminder(
                feb,
                dt("2029-02-01 00:00"),
                saved.repeat,
                &mut saved.monthly_day
            ),
            Some(dt("2029-02-28 08:20"))
        );
    }

    #[test]
    fn missed_reminders_skip_past_occurrences() {
        let dt = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        let due = dt("2026-12-01 09:00");
        let now = dt("2027-01-05 09:00");
        assert_eq!(next_reminder(due, now, TextRepeat::Once, &mut None), None);
        assert_eq!(
            next_reminder(due, now, TextRepeat::Daily, &mut None),
            Some(dt("2027-01-06 09:00"))
        );
        assert_eq!(
            next_reminder(due, now, TextRepeat::Weekly, &mut None),
            Some(dt("2027-01-12 09:00"))
        );
        assert_eq!(
            next_reminder(due, now, TextRepeat::Monthly, &mut None),
            Some(dt("2027-02-01 09:00"))
        );
    }

    #[test]
    fn reminder_input_parser_handles_datetime_and_repeat() {
        assert_eq!(
            parse_reminder_input("2026-12-13 18:30 /每天"),
            Some(("2026-12-13 18:30".to_string(), TextRepeat::Daily))
        );
        assert_eq!(
            parse_reminder_input("2026-12-20 09:15 /每周"),
            Some(("2026-12-20 09:15".to_string(), TextRepeat::Weekly))
        );
        assert_eq!(
            parse_reminder_input("2026-12-25 10:00"),
            Some(("2026-12-25 10:00".to_string(), TextRepeat::Once))
        );
        assert_eq!(parse_reminder_input("invalid"), None);
    }
}
