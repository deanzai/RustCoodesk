use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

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
    IsWindowVisible, KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer,
    TranslateMessage, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_SWITCHEND, MSG, SW_HIDE,
    SW_SHOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
};

use crate::config::{AppConfig, BoxSource, DeskBox, TextNoteItem, TextRepeat};
use crate::desktop::cabinet::{
    ensure_items_in_cabinet, restore_cabinet_items_to_desktop, scan_desktop_and_cabinet,
    stow_dropped_path_to_cabinet, CabinetLayout, CabinetScope,
};
use crate::desktop::host::{
    clamp_box_to_work_area, current_display_environment, hit_test_desktop_point, primary_work_area,
    set_native_desktop_icons_visible, sync_desktop_boxes_z_order, DesktopPointHit,
};
use crate::desktop::shell::{
    browse_for_folder, create_new_folder, delete_to_recycle_bin, enumerate_folder_items,
    enumerate_recent_items, get_clipboard_text, move_items_to_dir, open_file_dialog,
    open_in_explorer, open_item, open_item_as_admin, open_properties, public_desktop_dir,
    rename_item, save_file_dialog, set_clipboard_text, user_desktop_dir, IconBitmap, IconCache,
};
use crate::desktop::watcher::{
    import_legacy_coodesker_rules, set_auto_start, FolderWatcherPool, WM_APP_DOUBLE_ALT,
    WM_APP_DOUBLE_CLICK_DESKTOP, WM_APP_FOREGROUND_CHANGED, WM_APP_FS_CHANGED,
};
use crate::logging;
use crate::rules::{classify_item_with_options, sort_items_with_counts, DesktopItem};
use crate::ui::actions::{ActionDispatcher, AppAction, ItemMenuCmd, WM_APP_ACTION};
use crate::ui::box_window::BoxWindow;
use crate::ui::gdi::GdiPlusGuard;
use crate::ui::prompt::prompt_text;
use crate::ui::quick_box::QuickBoxWindow;
use crate::ui::settings_window::SettingsWindow;
use crate::ui::tray::{
    GlobalShortcutsAndHooks, TrayIcon, HOTKEY_ID_ORGANIZE, HOTKEY_ID_PEEK, HOTKEY_ID_QUICK,
    WM_APP_TRAY,
};

const TIMER_DEBOUNCE_FS: usize = 1;
const TIMER_RETRY_HIDE_ICONS: usize = 2;
const TIMER_ZORDER_SETTLE: usize = 3;
const TIMER_WATCHDOG_ZORDER: usize = 4;
const TIMER_DISPLAY_CHANGE: usize = 5;
const TIMER_REMINDER_CHECK: usize = 6;
const CF_UNICODETEXT_VAL: u32 = 13;

static CONTROLLER_HWND: AtomicUsize = AtomicUsize::new(0);
static PENDING_ZORDER_SYNC: AtomicBool = AtomicBool::new(false);

struct NativeIconsRestoreGuard;
impl Drop for NativeIconsRestoreGuard {
    fn drop(&mut self) {
        let _ = set_native_desktop_icons_visible(true);
    }
}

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

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let _gdi = GdiPlusGuard::init();
    let _restore_icons = NativeIconsRestoreGuard;

    BoxWindow::register_class();
    QuickBoxWindow::register_class();
    SettingsWindow::register_class();
    register_controller_class();

    let controller_hwnd = create_controller_window();
    if controller_hwnd.0.is_null() {
        crate::log_error!("Failed to create controller window");
        unsafe { CoUninitialize() };
        return;
    }
    CONTROLLER_HWND.store(controller_hwnd.0 as usize, Ordering::SeqCst);

    let (tx, rx) = mpsc::channel::<AppAction>();
    let dispatcher = ActionDispatcher::new(tx, controller_hwnd);

    let disp_env = current_display_environment();
    let mut cfg = AppConfig::load_or_default();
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
        cabinet_layout: CabinetLayout::live(),
        uac_declined_names: HashSet::new(),
        map_nav_history: HashMap::new(),
        desktop_items: Vec::new(),
        peek_topmost: false,
        hide_retry_count: 0,
        netscreen_hidden: false,
        restore_native_icons_on_unhide: false,
        display_change_pending: false,
    };

    state.cfg.general.hide_desktop_icons = false;
    if state.cfg.general.force_show_desktop_icons_on_startup {
        crate::log_info!("Forcing native desktop icons visible on startup per user setting");
    }
    let _ = set_native_desktop_icons_visible(true);
    state.quick_box = QuickBoxWindow::create(state.cfg.quick_box.clone(), state.dispatcher.clone());
    if !state.cfg.general.show_boxes {
        let _ = restore_cabinet_items_to_desktop(state.hwnd, &state.cabinet_layout, None, true);
        state.reload_all_views();
    } else if state.cfg.organize.auto_arrange_on_startup && !skip_startup_organize {
        state.organize_desktop_inner(false);
    } else {
        state.sync_assigned_items_into_cabinet(false);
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
            let _ = boxed.cfg.save();
        }
        let _ = DestroyWindow(controller_hwnd);
        CoUninitialize();
    }
    crate::log_info!("RustCoodesk exited cleanly");
}

type MapNavStacks = (Vec<Option<PathBuf>>, Vec<Option<PathBuf>>);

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
    uac_declined_names: HashSet<String>,
    map_nav_history: HashMap<String, MapNavStacks>,
    desktop_items: Vec<DesktopItem>,
    peek_topmost: bool,
    hide_retry_count: u8,
    netscreen_hidden: bool,
    restore_native_icons_on_unhide: bool,
    display_change_pending: bool,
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
        let want_visible = !self.cfg.general.hide_desktop_icons && !self.netscreen_hidden;
        let ok = set_native_desktop_icons_visible(want_visible);
        if !ok && !want_visible && self.hide_retry_count < 8 {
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

    /// Moves organizer items that are currently on desktop (and not pinned) into Cabinet,
    /// stripping items whose elevation/move was declined so desktop and box never duplicate.
    fn sync_assigned_items_into_cabinet(&mut self, interactive_uac: bool) {
        if !self.cfg.general.show_boxes {
            return;
        }
        if interactive_uac {
            self.uac_declined_names.clear();
        }
        let snap = scan_desktop_and_cabinet(&self.cabinet_layout);
        let public_names: HashSet<String> = snap
            .on_desktop
            .iter()
            .filter(|(_, scope)| *scope == CabinetScope::Public)
            .map(|(it, _)| it.name.to_ascii_lowercase())
            .collect();

        let mut candidates: Vec<String> = Vec::new();
        for b in &self.cfg.boxes {
            for tab in &b.tabs {
                if let BoxSource::Organizer { ref items, .. } = tab.source {
                    for name in items {
                        let key = name.to_ascii_lowercase();
                        if !self.cfg.is_desktop_pinned(name)
                            && (interactive_uac || !self.uac_declined_names.contains(&key))
                        {
                            candidates.push(name.clone());
                        }
                    }
                }
            }
        }

        let stowed = ensure_items_in_cabinet(self.hwnd, &self.cabinet_layout, &candidates, true);
        let pinned_set: HashSet<String> = self
            .cfg
            .desktop_pinned_items
            .iter()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        let mut changed = false;
        for b in &mut self.cfg.boxes {
            for tab in &mut b.tabs {
                if let BoxSource::Organizer { ref mut items, .. } = tab.source {
                    let before = items.len();
                    items.retain(|n| {
                        let key = n.to_ascii_lowercase();
                        let keep = stowed.contains(&key) && !pinned_set.contains(&key);
                        if !keep && public_names.contains(&key) {
                            self.uac_declined_names.insert(key);
                        }
                        keep
                    });
                    if items.len() != before {
                        changed = true;
                    }
                }
            }
        }
        if changed {
            let _ = self.cfg.save();
        }
    }

    fn apply_show_boxes_state(&mut self, next_show: bool) {
        self.cfg.general.show_boxes = next_show;
        self.cfg.general.hide_desktop_icons = false;
        self.netscreen_hidden = false;
        self.peek_topmost = false;
        self.restore_native_icons_on_unhide = false;

        if next_show {
            self.sync_assigned_items_into_cabinet(true);
            self.reload_all_views();
            for win in self.box_windows.values() {
                win.set_peek_topmost(false);
                win.set_visible(true);
            }
            self.sync_boxes_z_order();
        } else {
            for win in self.box_windows.values() {
                win.set_visible(false);
            }
            let _ = restore_cabinet_items_to_desktop(self.hwnd, &self.cabinet_layout, None, true);
            self.reload_all_views();
        }
        let _ = set_native_desktop_icons_visible(true);
        let _ = self.cfg.save();
    }

    fn finish_layout_restore(&mut self) {
        self.cfg.general.hide_desktop_icons = false;
        self.netscreen_hidden = false;
        let env = current_display_environment();
        self.cfg.reset_display_layouts(&env);
        let _ = set_native_desktop_icons_visible(true);
        if self.cfg.general.show_boxes {
            self.sync_assigned_items_into_cabinet(true);
        } else {
            let _ = restore_cabinet_items_to_desktop(self.hwnd, &self.cabinet_layout, None, true);
        }
        let _ = self.cfg.save();
        self.hide_retry_count = 0;
        self.box_windows.clear();
        self.sync_watchers();
        self.reload_all_views();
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
                        self.reload_all_views();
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
                    self.reload_all_views();
                }
            }
            AppAction::CreateRecentBox => {
                let wa = primary_work_area();
                let id = self.cfg.alloc_box_id();
                let b = DeskBox::new_recent(id, wa.right - 340, wa.top + 40, 310, 320);
                self.cfg.boxes.push(b);
                self.save_with_display_snapshot();
                self.reload_all_views();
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
                        self.reload_all_views();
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
                        self.reload_all_views();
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
                            self.reload_all_views();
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
                self.reload_all_views();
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
                self.reload_all_views();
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
                self.reload_all_views();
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
                        self.reload_all_views();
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
                self.reload_all_views();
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
                    self.reload_all_views();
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
                self.reload_all_views();
            }
            AppAction::ToggleCollapse { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.collapsed = !b.collapsed;
                    if b.collapsed {
                        b.pinned_expanded = false;
                    }
                    self.save_with_display_snapshot();
                }
                self.reload_all_views();
            }
            AppAction::SetBoxHoverExpand { box_id, expanded } => {
                let _ = (box_id, expanded);
                self.reload_all_views();
            }
            AppAction::TogglePinExpand { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.pinned_expanded = !b.pinned_expanded;
                    if b.pinned_expanded {
                        b.collapsed = false;
                    }
                    let _ = self.cfg.save();
                }
                self.reload_all_views();
            }
            AppAction::ToggleLock { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.locked = !b.locked;
                    let _ = self.cfg.save();
                }
                self.reload_all_views();
            }
            AppAction::SwitchTab { box_id, tab_idx } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if tab_idx < b.tabs.len() {
                        b.active_tab = tab_idx;
                        let _ = self.cfg.save();
                    }
                }
                self.reload_all_views();
            }
            AppAction::SetViewMode { box_id, mode } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.view_mode = mode;
                    let _ = self.cfg.save();
                }
                self.reload_all_views();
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
                self.reload_all_views();
            }
            AppAction::SetSort { box_id, kind, asc } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.sort_kind = kind;
                    b.sort_asc = asc;
                    let _ = self.cfg.save();
                }
                self.reload_all_views();
            }
            AppAction::ToggleGroupByTime { box_id } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    b.group_by_time = !b.group_by_time;
                    let _ = self.cfg.save();
                }
                self.reload_all_views();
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
                                self.organize_desktop_inner(false);
                                return;
                            }
                        }
                        self.reload_all_views();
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
                if !disbanded_names.is_empty() {
                    let restored = restore_cabinet_items_to_desktop(
                        self.hwnd,
                        &self.cabinet_layout,
                        Some(&disbanded_names),
                        true,
                    );
                    for name in disbanded_names {
                        if restored.contains(&name.to_ascii_lowercase()) {
                            self.cfg.add_desktop_pinned(&name);
                        }
                    }
                }
                self.cfg.boxes.retain(|b| b.id != box_id);
                self.box_windows.remove(&box_id);
                self.save_with_display_snapshot();
                self.sync_watchers();
                self.reload_all_views();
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
                        self.reload_all_views();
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
                        self.reload_all_views();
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
                        self.reload_all_views();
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
                let is_target_map = self
                    .cfg
                    .boxes
                    .iter()
                    .find(|b| b.id == target_box_id)
                    .and_then(|b| b.active_tab_ref())
                    .is_some_and(|t| matches!(t.source, BoxSource::MapFolder { .. }));

                if is_target_map {
                    if let Some(dest) = self.resolve_box_dir(&target_box_id) {
                        let snap = scan_desktop_and_cabinet(&self.cabinet_layout);
                        let src_paths: Vec<PathBuf> = item_names
                            .iter()
                            .filter_map(|n| {
                                snap.merged_by_name
                                    .get(&n.to_ascii_lowercase())
                                    .map(|it| it.path.clone())
                            })
                            .collect();
                        let _ = move_items_to_dir(&src_paths, &dest);
                        for n in &item_names {
                            self.remove_item_from_all_organizer_boxes(n);
                        }
                        let _ = self.cfg.save();
                        self.reload_all_views();
                    }
                } else {
                    for name in &item_names {
                        self.cfg.remove_desktop_pinned(name);
                    }
                    let stowed =
                        ensure_items_in_cabinet(self.hwnd, &self.cabinet_layout, &item_names, true);
                    let moved_names: Vec<String> = item_names
                        .into_iter()
                        .filter(|n| stowed.contains(&n.to_ascii_lowercase()))
                        .collect();
                    for name in &moved_names {
                        self.remove_item_from_all_organizer_boxes(name);
                    }
                    if let Some(dst) = self.cfg.boxes.iter_mut().find(|b| b.id == target_box_id) {
                        if let Some(tab) = dst.active_tab_mut() {
                            if let BoxSource::Organizer { ref mut items, .. } = tab.source {
                                for name in moved_names {
                                    if !items.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                                        items.push(name);
                                    }
                                }
                            }
                        }
                    }
                    let _ = self.cfg.save();
                    self.reload_all_views();
                }
            }
            AppAction::MoveItemsToDesktop {
                box_id: _,
                item_names,
            } => {
                self.move_items_out_to_desktop(&item_names);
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
                        if let Some(name) = created.file_name().and_then(|s| s.to_str()) {
                            let _ = name;
                        }
                        self.reload_all_views();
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
                    self.reload_all_views();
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
                        if self.cfg.general.show_boxes {
                            self.sync_assigned_items_into_cabinet(true);
                        } else {
                            let _ = restore_cabinet_items_to_desktop(
                                self.hwnd,
                                &self.cabinet_layout,
                                None,
                                true,
                            );
                        }
                        self.box_windows.clear();
                        self.sync_watchers();
                        self.reload_all_views();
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
                let _ =
                    restore_cabinet_items_to_desktop(self.hwnd, &self.cabinet_layout, None, true);
                let _ = set_native_desktop_icons_visible(true);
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
                let _ = move_items_to_dir(files, &dest);
                self.reload_all_views();
            }
            BoxSource::Organizer { .. } => {
                if !self.cfg.general.show_boxes {
                    return;
                }
                let mut added_names = Vec::new();
                for f in files {
                    if let Some(name) = f.file_name().and_then(|s| s.to_str()) {
                        self.cfg.remove_desktop_pinned(name);
                    }
                    if let Some(stowed_name) =
                        stow_dropped_path_to_cabinet(self.hwnd, &self.cabinet_layout, f, true)
                    {
                        added_names.push(stowed_name);
                    }
                }
                for name in &added_names {
                    self.remove_item_from_all_organizer_boxes(name);
                }
                if let Some(dst) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
                    if let Some(tab) = dst.active_tab_mut() {
                        if let BoxSource::Organizer { ref mut items, .. } = tab.source {
                            for name in added_names {
                                if !items.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                                    items.push(name);
                                }
                            }
                        }
                    }
                }
                let _ = self.cfg.save();
                self.reload_all_views();
            }
            BoxSource::Recent | BoxSource::TextBox { .. } => {}
        }
    }

    fn handle_item_command(
        &mut self,
        cmd: ItemMenuCmd,
        _box_id: Option<String>,
        paths: Vec<PathBuf>,
    ) {
        if paths.is_empty() {
            return;
        }
        match cmd {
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
                    .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(String::from))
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
                if let Some(new_name) = prompt_text(self.hwnd, "重命名", "请输入新名称:", &old_name)
                {
                    if let Ok(new_path) = rename_item(path, &new_name) {
                        if let Some(new_fn) = new_path.file_name().and_then(|s| s.to_str()) {
                            for b in &mut self.cfg.boxes {
                                for t in &mut b.tabs {
                                    if let BoxSource::Organizer { ref mut items, .. } = t.source {
                                        for it in items.iter_mut() {
                                            if it.eq_ignore_ascii_case(&old_name) {
                                                *it = new_fn.to_string();
                                            }
                                        }
                                    }
                                }
                            }
                            let _ = self.cfg.save();
                            if self.cfg.organize.reorganize_on_rename {
                                self.organize_desktop_inner(false);
                                return;
                            }
                        }
                        self.reload_all_views();
                    }
                }
            }
            ItemMenuCmd::DeleteToRecycleBin => {
                let mut deleted_any = false;
                for path in &paths {
                    if delete_to_recycle_bin(self.hwnd, path) {
                        deleted_any = true;
                        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                            self.remove_item_from_all_organizer_boxes(name);
                        }
                    }
                }
                if deleted_any {
                    let _ = self.cfg.save();
                    self.reload_all_views();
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
        let restored = restore_cabinet_items_to_desktop(
            self.hwnd,
            &self.cabinet_layout,
            Some(item_names),
            true,
        );
        let snap = scan_desktop_and_cabinet(&self.cabinet_layout);
        for name in item_names {
            let key = name.to_ascii_lowercase();
            let in_cabinet_still = snap
                .in_cabinet
                .iter()
                .any(|(it, _)| it.name.eq_ignore_ascii_case(name));
            if restored.contains(&key) || !in_cabinet_still {
                self.remove_item_from_all_organizer_boxes(name);
                self.cfg.add_desktop_pinned(name);
            }
        }
        let _ = self.cfg.save();
        self.reload_all_views();
    }

    /// Assigns desktop items to organizer boxes according to configured `CategoryRule`s,
    /// moving organized items into the hidden Cabinet so unboxed items remain on the native desktop.
    fn organize_desktop(&mut self) {
        self.organize_desktop_inner(true);
    }

    fn organize_desktop_inner(&mut self, interactive_uac: bool) {
        if self.netscreen_hidden {
            self.netscreen_hidden = false;
            let _ = set_native_desktop_icons_visible(true);
        }
        if !self.cfg.general.show_boxes {
            self.cfg.general.show_boxes = true;
            self.cfg.general.hide_desktop_icons = false;
            self.netscreen_hidden = false;
        }
        if interactive_uac {
            self.uac_declined_names.clear();
        }
        self.sync_assigned_items_into_cabinet(interactive_uac);

        let snap = scan_desktop_and_cabinet(&self.cabinet_layout);
        self.desktop_items = snap.merged_by_name.values().cloned().collect();

        // Track already-stowed items so we never double-assign
        let mut assigned: HashSet<String> = HashSet::new();
        for b in &self.cfg.boxes {
            for tab in &b.tabs {
                if let BoxSource::Organizer { ref items, .. } = tab.source {
                    for n in items {
                        assigned.insert(n.to_ascii_lowercase());
                    }
                }
            }
        }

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

        let mut planned: Vec<(usize, usize, String, CabinetScope)> = Vec::new();
        let mut to_stow: Vec<String> = Vec::new();
        for (item, scope) in &snap.on_desktop {
            let key = item.name.to_ascii_lowercase();
            if assigned.contains(&key) || self.cfg.is_desktop_pinned(&item.name) {
                continue;
            }
            if *scope == CabinetScope::Public
                && !interactive_uac
                && self.uac_declined_names.contains(&key)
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
                    to_stow.push(item.name.clone());
                    planned.push((bi, ti, item.name.clone(), *scope));
                    assigned.insert(key);
                }
            }
        }

        if !to_stow.is_empty() {
            let stowed = ensure_items_in_cabinet(self.hwnd, &self.cabinet_layout, &to_stow, true);
            for (bi, ti, name, scope) in planned {
                let key = name.to_ascii_lowercase();
                if stowed.contains(&key) {
                    if let BoxSource::Organizer { ref mut items, .. } =
                        self.cfg.boxes[bi].tabs[ti].source
                    {
                        if !items.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                            items.push(name);
                        }
                    }
                } else if scope == CabinetScope::Public {
                    self.uac_declined_names.insert(key);
                }
            }
        }

        let _ = self.cfg.save();
        self.reload_all_views();
        self.sync_boxes_z_order();
    }

    fn reload_all_views(&mut self) {
        let snap = scan_desktop_and_cabinet(&self.cabinet_layout);
        self.desktop_items = snap.merged_by_name.values().cloned().collect();

        // Remove windows for deleted boxes
        let active_ids: HashSet<String> = self.cfg.boxes.iter().map(|b| b.id.clone()).collect();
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
                        bottom: b.y + b.height,
                    },
                )
            })
            .collect();

        let cabinet_map: HashMap<String, DesktopItem> = snap
            .in_cabinet
            .iter()
            .map(|(it, _)| (it.name.to_ascii_lowercase(), it.clone()))
            .collect();

        let mut quick_items: Vec<DesktopItem> = self.desktop_items.clone();
        let mut quick_icons: HashMap<PathBuf, Arc<IconBitmap>> = HashMap::new();

        let boxes_snapshot = self.cfg.boxes.clone();
        for b in boxes_snapshot {
            let mut items = Vec::new();
            if let Some(tab) = b.active_tab_ref() {
                match &tab.source {
                    BoxSource::Organizer { items: names, .. } => {
                        for n in names {
                            if let Some(it) = cabinet_map.get(&n.to_ascii_lowercase()) {
                                items.push(it.clone());
                            }
                        }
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

            sort_items_with_counts(&mut items, b.sort_kind, b.sort_asc, &self.cfg.open_counts);

            let icon_px = match b.view_mode {
                crate::config::ViewMode::Icon => b.icon_size.pixel_size(),
                crate::config::ViewMode::List => 22,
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
                win.update_data(b, &self.cfg, self.peek_topmost, others, items, icons);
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
                    items,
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
        self.icon_cache.retain_in_use();
        if self.netscreen_hidden {
            for win in self.box_windows.values() {
                win.set_visible(false);
            }
        }
    }

    fn sync_watchers(&mut self) {
        self.cabinet_layout.ensure_cabinet_dirs();
        let mut dirs = Vec::new();
        if let Some(ud) = user_desktop_dir() {
            dirs.push(ud);
        }
        if let Some(pd) = public_desktop_dir() {
            dirs.push(pd);
        }
        dirs.push(self.cabinet_layout.cabinet_user.clone());
        dirs.push(self.cabinet_layout.cabinet_public.clone());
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
        for win in self.box_windows.values() {
            if unsafe { !IsWindowVisible(win.hwnd()).as_bool() } {
                continue;
            }
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(win.hwnd(), &mut rc).is_ok() }
                && x >= rc.left
                && x < rc.right
                && y >= rc.top
                && y < rc.bottom
            {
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

        // Netscreen toggle: hides boxes + native SysListView32 (C) without moving cabinet files;
        // second double-click restores both boxes (A/B) and native desktop (C).
        self.peek_topmost = false;
        self.netscreen_hidden = decision.next_netscreen_hidden;
        if decision.next_netscreen_hidden {
            for win in self.box_windows.values() {
                win.set_visible(false);
            }
            let _ = set_native_desktop_icons_visible(false);
        } else {
            let _ = set_native_desktop_icons_visible(true);
            if decision.show_boxes_windows {
                for win in self.box_windows.values() {
                    win.set_peek_topmost(false);
                    win.set_visible(true);
                }
                self.sync_boxes_z_order();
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
            self.reload_all_views();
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
        self.reload_all_views();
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
            self.reload_all_views();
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
                    app.organize_desktop_inner(false);
                } else {
                    app.reload_all_views();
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
