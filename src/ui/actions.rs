use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::config::{AppConfig, IconSize, SortKind, TextRepeat, ViewMode};

pub const WM_APP_ACTION: u32 = WM_APP + 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemMenuCmd {
    Open,
    OpenAsAdmin,
    OpenInExplorer,
    MoveOutToDesktop,
    Rename,
    Copy,
    Cut,
    Paste,
    CopyPath,
    DeleteToRecycleBin,
    Properties,
}

#[derive(Debug, Clone)]
pub enum AppAction {
    RefreshAll,
    OrganizeDesktop,
    CreateOrganizerBox,
    CreateMapBox,
    CreateRecentBox,
    CreateTextBox,
    TextNoteAdd {
        box_id: String,
    },
    TextNoteEdit {
        box_id: String,
        note_id: String,
    },
    TextNoteToggleStrike {
        box_id: String,
        note_id: String,
    },
    TextNoteDelete {
        box_id: String,
        note_id: String,
    },
    TextNoteSetReminder {
        box_id: String,
        note_id: String,
        remind_at: Option<String>,
        repeat: TextRepeat,
    },
    TextNotePromptReminder {
        box_id: String,
        note_id: String,
    },
    TextNoteCopy {
        box_id: String,
        note_id: String,
    },
    TextNotePaste {
        box_id: String,
        merge_single: bool,
    },
    MapFolderBack {
        box_id: String,
    },
    MapFolderForward {
        box_id: String,
    },
    MapFolderReload {
        box_id: String,
    },
    MapFolderChangeDir {
        box_id: String,
    },
    OpenBoxThemeSettings {
        box_id: String,
    },
    ExportRules,
    ImportRules,
    UpdateBoxGeometry {
        box_id: String,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    ToggleCollapse {
        box_id: String,
    },
    SetBoxHoverExpand {
        box_id: String,
        expanded: bool,
    },
    TogglePinExpand {
        box_id: String,
    },
    ToggleLock {
        box_id: String,
    },
    SwitchTab {
        box_id: String,
        tab_idx: usize,
    },
    SetViewMode {
        box_id: String,
        mode: ViewMode,
    },
    PromptIconSize {
        box_id: String,
    },
    SetIconSize {
        box_id: String,
        size: IconSize,
    },
    SetSort {
        box_id: String,
        kind: SortKind,
        asc: bool,
    },
    ToggleGroupByTime {
        box_id: String,
    },
    RenameBox {
        box_id: String,
    },
    DisbandBox {
        box_id: String,
    },
    MergeBoxes {
        source_id: String,
        target_id: String,
    },
    DetachTab {
        box_id: String,
        tab_idx: usize,
    },
    SeparateAllTabs {
        box_id: String,
    },
    NavigateMapFolder {
        box_id: String,
        new_subpath: Option<PathBuf>,
    },
    DropFilesToBox {
        box_id: String,
        files: Vec<PathBuf>,
    },
    OpenItem {
        box_id: Option<String>,
        path: PathBuf,
        is_dir: bool,
    },
    ItemCommand {
        cmd: ItemMenuCmd,
        box_id: Option<String>,
        paths: Vec<PathBuf>,
    },
    MoveItemsToBox {
        item_names: Vec<String>,
        target_box_id: String,
    },
    MoveItemsToDesktop {
        placements: Vec<(String, [i32; 2])>,
    },
    ClearDesktopPinnedWhitelist,
    NewFolderInBox {
        box_id: String,
    },
    ToggleShowBoxes,
    ToggleNativeDesktopIcons,
    ToggleQuickBox,
    HideQuickBox,
    TogglePeekTopmost,
    OpenSettings {
        tab: usize,
    },
    ApplyConfig(Box<AppConfig>),
    BackupLayoutManual,
    ApplyLayoutBackup(PathBuf),
    DeleteLayoutBackup(PathBuf),
    ExportConfig,
    ImportConfig,
    ImportLegacyRules,
    RestoreLatestCoodeskerBackup,
    ImportCoodeskerFile,
    OpenLogFolder,
    ExitApp,
}

#[derive(Clone)]
pub struct ActionDispatcher {
    tx: std::sync::mpsc::Sender<AppAction>,
    app_hwnd_raw: usize,
}

impl ActionDispatcher {
    pub fn new(tx: std::sync::mpsc::Sender<AppAction>, app_hwnd: HWND) -> Self {
        Self {
            tx,
            app_hwnd_raw: app_hwnd.0 as usize,
        }
    }

    pub fn dispatch(&self, action: AppAction) {
        if self.tx.send(action).is_ok() && self.app_hwnd_raw != 0 {
            let hwnd = HWND(self.app_hwnd_raw as *mut _);
            // SAFETY: `PostMessageW` is safe across threads.
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_ACTION, WPARAM(0), LPARAM(0));
            }
        }
    }
}
