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
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, TranslateMessage,
    WindowFromPoint, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_SWITCHEND, MSG, SW_HIDE, SW_SHOW,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
};

use crate::config::{AppConfig, BoxSource, DeskBox};
use crate::desktop::host::{
    apply_desktop_z_order, clamp_box_to_work_area, current_display_environment,
    is_desktop_surface_hwnd, primary_work_area, set_native_desktop_icons_visible,
    sync_desktop_boxes_z_order,
};
use crate::desktop::shell::{
    browse_for_folder, create_new_folder, delete_to_recycle_bin, enumerate_desktop_items,
    enumerate_folder_items, move_items_to_dir, open_file_dialog, open_in_explorer, open_item,
    open_item_as_admin, open_properties, public_desktop_dir, rename_item, save_file_dialog,
    user_desktop_dir, IconBitmap, IconCache,
};
use crate::desktop::watcher::{
    import_legacy_coodesker_rules, set_auto_start, FolderWatcherPool, WM_APP_DOUBLE_ALT,
    WM_APP_DOUBLE_CLICK_DESKTOP, WM_APP_FOREGROUND_CHANGED, WM_APP_FS_CHANGED,
};
use crate::logging;
use crate::rules::{classify_item, sort_items, DesktopItem};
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
        crate::log_info!("Another instance is already running, exiting.");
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
    let _hooks = GlobalShortcutsAndHooks::install(controller_hwnd);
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
        box_windows: HashMap::new(),
        quick_box: None,
        settings_win: None,
        icon_cache: IconCache::new(),
        watcher: FolderWatcherPool::new(controller_hwnd),
        desktop_items: Vec::new(),
        peek_topmost: false,
        hide_retry_count: 0,
        restore_native_icons_on_unhide: false,
        display_change_pending: false,
    };

    state.apply_hide_desktop_icons();
    state.quick_box = QuickBoxWindow::create(state.cfg.quick_box.clone(), state.dispatcher.clone());
    if state.cfg.organize.auto_arrange_on_startup && !skip_startup_organize {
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

struct AppRuntime {
    hwnd: HWND,
    cfg: AppConfig,
    dispatcher: ActionDispatcher,
    rx: Receiver<AppAction>,
    tray: TrayIcon,
    box_windows: HashMap<String, BoxWindow>,
    quick_box: Option<QuickBoxWindow>,
    settings_win: Option<SettingsWindow>,
    icon_cache: IconCache,
    watcher: FolderWatcherPool,
    desktop_items: Vec<DesktopItem>,
    peek_topmost: bool,
    hide_retry_count: u8,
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
        let hwnds: Vec<HWND> = self.box_windows.values().map(|w| w.hwnd()).collect();
        sync_desktop_boxes_z_order(&hwnds, self.cfg.general.show_boxes, self.peek_topmost);
    }

    fn apply_hide_desktop_icons(&mut self) {
        let want_visible = !self.cfg.general.hide_desktop_icons;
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

    fn finish_layout_restore(&mut self) {
        self.cfg.general.hide_desktop_icons = true;
        let env = current_display_environment();
        self.cfg.reset_display_layouts(&env);
        let _ = self.cfg.save();
        self.hide_retry_count = 0;
        self.apply_hide_desktop_icons();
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
            AppAction::SetIconSize { box_id, size } => {
                if let Some(b) = self.cfg.boxes.iter_mut().find(|b| b.id == box_id) {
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
                        }
                        self.reload_all_views();
                    }
                }
            }
            AppAction::DisbandBox { box_id } => {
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
                open_item(self.hwnd, &path);
            }
            AppAction::ItemCommand { cmd, box_id, paths } => {
                self.handle_item_command(cmd, box_id, paths);
            }
            AppAction::MoveItemsToBox {
                item_names,
                target_box_id,
            } => {
                for name in &item_names {
                    self.remove_item_from_all_organizer_boxes(name);
                }
                if let Some(dst) = self.cfg.boxes.iter_mut().find(|b| b.id == target_box_id) {
                    if let Some(tab) = dst.active_tab_mut() {
                        if let BoxSource::Organizer { ref mut items, .. } = tab.source {
                            for name in item_names {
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
                self.cfg.general.show_boxes = !self.cfg.general.show_boxes;
                let vis = self.cfg.general.show_boxes;
                for win in self.box_windows.values() {
                    win.set_visible(vis);
                    if vis {
                        apply_desktop_z_order(win.hwnd(), self.peek_topmost);
                    }
                }
                if vis {
                    if self.restore_native_icons_on_unhide {
                        self.restore_native_icons_on_unhide = false;
                        let _ = set_native_desktop_icons_visible(true);
                    } else {
                        self.apply_hide_desktop_icons();
                    }
                }
                let _ = self.cfg.save();
            }
            AppAction::ToggleNativeDesktopIcons => {
                self.cfg.general.hide_desktop_icons = !self.cfg.general.hide_desktop_icons;
                self.restore_native_icons_on_unhide = false;
                self.hide_retry_count = 0;
                self.apply_hide_desktop_icons();
                let _ = self.cfg.save();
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
                let hide_icons_changed =
                    self.cfg.general.hide_desktop_icons != new_cfg.general.hide_desktop_icons;
                let rules_changed = self.cfg.categories != new_cfg.categories;
                self.cfg = *new_cfg;
                if boot_changed {
                    let _ = set_auto_start(self.cfg.general.auto_start);
                }
                if boxes_vis_changed {
                    for win in self.box_windows.values() {
                        win.set_visible(self.cfg.general.show_boxes);
                    }
                }
                if hide_icons_changed {
                    self.hide_retry_count = 0;
                    self.apply_hide_desktop_icons();
                }
                let _ = self.cfg.save();
                if rules_changed {
                    self.organize_desktop();
                } else {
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
                let Some(desk_dir) = user_desktop_dir() else {
                    return;
                };
                let mut added_names = Vec::new();
                for f in files {
                    let is_already_on_desktop = f
                        .parent()
                        .map(|p| p == desk_dir || public_desktop_dir().as_deref() == Some(p))
                        .unwrap_or(false);
                    if is_already_on_desktop {
                        if let Some(name) = f.file_name().and_then(|s| s.to_str()) {
                            added_names.push(name.to_string());
                        }
                    } else if move_items_to_dir(std::slice::from_ref(f), &desk_dir).unwrap_or(0) > 0
                    {
                        if let Some(name) = f.file_name().and_then(|s| s.to_str()) {
                            added_names.push(name.to_string());
                        }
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
            BoxSource::Recent => {}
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
                    open_item(self.hwnd, path);
                }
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

    /// Assigns desktop items to organizer boxes according to configured `CategoryRule`s,
    /// preserving manual box placements where possible.
    fn organize_desktop(&mut self) {
        self.desktop_items = enumerate_desktop_items(true);
        let existing_names: HashSet<String> = self
            .desktop_items
            .iter()
            .map(|it| it.name.to_ascii_lowercase())
            .collect();

        // Remove stale entries and track already assigned items
        let mut assigned: HashSet<String> = HashSet::new();
        for b in &mut self.cfg.boxes {
            for tab in &mut b.tabs {
                if let BoxSource::Organizer { ref mut items, .. } = tab.source {
                    items.retain(|n| existing_names.contains(&n.to_ascii_lowercase()));
                    for n in items.iter() {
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

        for item in &self.desktop_items {
            let key = item.name.to_ascii_lowercase();
            if assigned.contains(&key) {
                continue;
            }
            if let Some(rule) = classify_item(
                item,
                &self.cfg.categories,
                self.cfg.organize.organize_hidden_files,
            ) {
                if let Some(&(bi, ti)) = tag_targets.get(&rule.tag) {
                    if let BoxSource::Organizer { ref mut items, .. } =
                        self.cfg.boxes[bi].tabs[ti].source
                    {
                        items.push(item.name.clone());
                        assigned.insert(key);
                    }
                }
            }
        }

        let _ = self.cfg.save();
        self.reload_all_views();
    }

    fn reload_all_views(&mut self) {
        self.desktop_items = enumerate_desktop_items(true);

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

        let desktop_map: HashMap<String, DesktopItem> = self
            .desktop_items
            .iter()
            .map(|it| (it.name.to_ascii_lowercase(), it.clone()))
            .collect();

        let mut quick_items: Vec<DesktopItem> = self.desktop_items.clone();
        let mut quick_icons: HashMap<PathBuf, Arc<IconBitmap>> = HashMap::new();
        for it in &quick_items {
            if let Some(bmp) = self.icon_cache.get_or_load(&it.path, 48, it.is_dir) {
                quick_icons.insert(it.path.clone(), bmp);
            }
        }

        let boxes_snapshot = self.cfg.boxes.clone();
        for b in boxes_snapshot {
            let mut items = Vec::new();
            if let Some(tab) = b.active_tab_ref() {
                match &tab.source {
                    BoxSource::Organizer { items: names, .. } => {
                        for n in names {
                            if let Some(it) = desktop_map.get(&n.to_ascii_lowercase()) {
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
                        items = self.desktop_items.clone();
                    }
                }
            }

            sort_items(&mut items, b.sort_kind, b.sort_asc);

            let icon_px = match b.view_mode {
                crate::config::ViewMode::Icon => b.icon_size.pixel_size(),
                crate::config::ViewMode::List => 24,
            };
            let mut icons = HashMap::new();
            for it in &items {
                if let Some(bmp) = self.icon_cache.get_or_load(&it.path, icon_px, it.is_dir) {
                    icons.insert(it.path.clone(), bmp.clone());
                    quick_icons.entry(it.path.clone()).or_insert(bmp);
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
            qb.update_items(self.cfg.quick_box.clone(), quick_items, quick_icons);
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
        if !self.cfg.general.double_click_hide_icons {
            return;
        }
        let x = (packed_xy & 0xFFFF) as i16 as i32;
        let y = ((packed_xy >> 16) & 0xFFFF) as i16 as i32;

        // Ignore double-clicks inside our own box windows
        for win in self.box_windows.values() {
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(win.hwnd(), &mut rc).is_ok() }
                && x >= rc.left
                && x < rc.right
                && y >= rc.top
                && y < rc.bottom
            {
                return;
            }
        }

        let target = unsafe { WindowFromPoint(POINT { x, y }) };
        if !is_desktop_surface_hwnd(target) {
            return;
        }

        let next = compute_double_click_toggle(
            self.cfg.general.show_boxes,
            self.cfg.general.hide_desktop_icons,
            self.restore_native_icons_on_unhide,
        );
        self.cfg.general.show_boxes = next.show_boxes;
        self.cfg.general.hide_desktop_icons = next.hide_desktop_icons;
        self.restore_native_icons_on_unhide = next.restore_native_icons_on_unhide;

        for win in self.box_windows.values() {
            win.set_visible(next.show_boxes);
            if next.show_boxes {
                apply_desktop_z_order(win.hwnd(), self.peek_topmost);
            }
        }
        if next.native_icons_visible {
            let _ = set_native_desktop_icons_visible(true);
        } else if self.cfg.general.hide_desktop_icons {
            self.hide_retry_count = 0;
            self.apply_hide_desktop_icons();
        } else {
            let _ = set_native_desktop_icons_visible(false);
        }
        let _ = self.cfg.save();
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
                if app.cfg.organize.realtime_arrange {
                    app.organize_desktop();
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
                        app.cfg.general.hide_desktop_icons,
                        qb_vis,
                        &app.dispatcher,
                    );
                } else if mouse_msg == WM_LBUTTONUP {
                    app.handle_action(AppAction::TogglePeekTopmost);
                }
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

/// Computes the state transition when the user double-clicks an empty area of the desktop.
/// Preserves `hide_desktop_icons` so reopening boxes never unexpectedly reveals native desktop icons.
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
}
