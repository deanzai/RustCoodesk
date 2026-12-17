pub mod blowfish_tables;
pub mod coodesker_import;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Local;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::desktop::host::{scale_rect_in_work_area, DisplayEnvironment, WorkArea};
use crate::logging;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Layout not found: {0}")]
    LayoutNotFound(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    #[default]
    ZhCn,
    EnUs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BoxPosition {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SortKind {
    #[default]
    Name,
    Size,
    ItemType,
    ModifiedTime,
    OpenCount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TextRepeat {
    #[default]
    Once,
    Daily,
    Weekly,
    Monthly,
}

impl TextRepeat {
    pub fn label(self) -> &'static str {
        match self {
            TextRepeat::Once => "单次",
            TextRepeat::Daily => "每天",
            TextRepeat::Weekly => "每周",
            TextRepeat::Monthly => "每月",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextNoteItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub strikethrough: bool,
    #[serde(default)]
    pub remind_at: Option<String>,
    #[serde(default)]
    pub repeat: TextRepeat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_day: Option<u32>,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    Icon,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum IconSize {
    Large,
    #[default]
    Medium,
    Small,
    Pixels(u16),
}

impl IconSize {
    pub fn from_pixels(px: i32) -> Self {
        match px {
            64 => Self::Large,
            48 => Self::Medium,
            32 => Self::Small,
            _ => Self::Pixels(px.clamp(16, 256) as u16),
        }
    }

    pub fn pixel_size(self) -> i32 {
        match self {
            IconSize::Large => 64,
            IconSize::Medium => 48,
            IconSize::Small => 32,
            IconSize::Pixels(px) => i32::from(px).clamp(16, 256),
        }
    }

    pub fn cell_size(self) -> (i32, i32) {
        let px = self.pixel_size();
        ((px + 32).max(64), px + 48)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryRule {
    pub id: u32,
    pub title: String,
    pub keywords: String,
    pub exts: String,
    pub tag: String,
    pub enabled: bool,
}

impl CategoryRule {
    pub fn defaults() -> Vec<Self> {
        vec![
            Self {
                id: 1001,
                title: "快捷方式".to_string(),
                keywords: "*".to_string(),
                exts: ".lnk;.url".to_string(),
                tag: "__catg_shortcut_".to_string(),
                enabled: true,
            },
            Self {
                id: 1002,
                title: "目录".to_string(),
                keywords: "*".to_string(),
                exts: "\\".to_string(),
                tag: "__catg_directory_".to_string(),
                enabled: true,
            },
            Self {
                id: 1003,
                title: "文档".to_string(),
                keywords: "*".to_string(),
                exts: ".doc;.docx;.pdf;.xps;.htm;.html;.mht;.mhtml;.txt;.rtf;.xls;.xlsx;.xml;.xlsm;.xlam;.csv;.ppt;.pptx;.pptm;.md".to_string(),
                tag: "__catg_document_".to_string(),
                enabled: true,
            },
            Self {
                id: 1005,
                title: "图片".to_string(),
                keywords: "*".to_string(),
                exts: ".bmp;.jpg;.jpeg;.png;.gif;.tif;.tiff;.psd;.ai;.img;.ico;.cur;.webp;.svg".to_string(),
                tag: "__catg_pic_".to_string(),
                enabled: true,
            },
            Self {
                id: 1004,
                title: "压缩".to_string(),
                keywords: "*".to_string(),
                exts: ".7z;.bz2;.bzip2;.gz;.gzip;.lzh;.lzma;.lzma86;.r00;.rar;.tar;.taz;.tbz;.tbz2;.txz;.xar;.xz;.z;.z01;.zip;.zipx".to_string(),
                tag: "__catg_zip_".to_string(),
                enabled: true,
            },
            Self {
                id: 1006,
                title: "其它".to_string(),
                keywords: "*".to_string(),
                exts: "*".to_string(),
                tag: "__catg_other_".to_string(),
                enabled: true,
            },
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoxTheme {
    /// Background color RGB (0xRRGGBB)
    pub box_color: u32,
    /// Background opacity 0..=100
    pub box_alpha: u8,
    /// Title bar opacity 0..=100
    pub title_alpha: u8,
    /// Become opaque on hover
    pub hover_full_visible: bool,
    pub show_border: bool,
    pub round_corner: bool,
    pub show_caption: bool,
    pub title_pos: BoxPosition,
    pub tab_pos: BoxPosition,
    pub title_font_name: String,
    pub title_font_size: u16,
    pub title_font_color: u32,
    pub title_font_shadow: bool,
    pub tab_font_name: String,
    pub tab_font_size: u16,
    pub tab_font_color: u32,
    pub tab_font_shadow: bool,
    pub icon_font_name: String,
    pub icon_font_size: u16,
    pub icon_font_color: u32,
    pub icon_font_shadow: bool,
    pub show_lnk_arrow: bool,
    pub only_icon: bool,
    pub bk_image: String,
    #[serde(default = "default_corner_radius")]
    pub corner_radius: i32,
    #[serde(default = "default_icon_spacing")]
    pub icon_spacing_x: i32,
    #[serde(default = "default_icon_spacing")]
    pub icon_spacing_y: i32,
    #[serde(default)]
    pub selection_light_theme: bool,
    #[serde(default = "default_true_flag")]
    pub show_folder_icon: bool,
    #[serde(default = "default_true_flag")]
    pub title_aligned_with_label: bool,
}

fn default_corner_radius() -> i32 {
    10
}

fn default_icon_spacing() -> i32 {
    6
}

impl Default for BoxTheme {
    fn default() -> Self {
        Self {
            box_color: 0x000000,
            box_alpha: 26,
            title_alpha: 46,
            hover_full_visible: false,
            show_border: true,
            round_corner: true,
            show_caption: true,
            title_pos: BoxPosition::Top,
            tab_pos: BoxPosition::Top,
            title_font_name: "Microsoft YaHei UI".to_string(),
            title_font_size: 14,
            title_font_color: 0xFFFFFF,
            title_font_shadow: true,
            tab_font_name: "Microsoft YaHei UI".to_string(),
            tab_font_size: 13,
            tab_font_color: 0xE6ECF5,
            tab_font_shadow: true,
            icon_font_name: "Microsoft YaHei UI".to_string(),
            icon_font_size: 13,
            icon_font_color: 0xFFFFFF,
            icon_font_shadow: true,
            show_lnk_arrow: true,
            only_icon: false,
            bk_image: String::new(),
            corner_radius: 10,
            icon_spacing_x: 6,
            icon_spacing_y: 6,
            selection_light_theme: false,
            show_folder_icon: true,
            title_aligned_with_label: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoxSource {
    /// Virtual organizer box holding desktop items matched by category or manual drag
    Organizer {
        rule_tag: Option<String>,
        /// Explicit file names (relative to Desktop) pinned/assigned to this box
        items: Vec<String>,
    },
    /// Mirrors a real filesystem folder (MapBox)
    MapFolder {
        root_path: PathBuf,
        current_subpath: Option<PathBuf>,
    },
    /// Recently modified items across desktop or Windows Recent
    Recent,
    /// Text/Todo note box with strikethrough and reminders (Coodesker 2.2.x)
    TextBox {
        #[serde(default)]
        items: Vec<TextNoteItem>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxTab {
    pub id: String,
    pub title: String,
    pub source: BoxSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeskBox {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub collapsed: bool,
    pub pinned_expanded: bool,
    pub locked: bool,
    pub view_mode: ViewMode,
    pub icon_size: IconSize,
    pub sort_kind: SortKind,
    pub sort_asc: bool,
    pub group_by_time: bool,
    pub active_tab: usize,
    pub tabs: Vec<BoxTab>,
    pub theme_override: Option<BoxTheme>,
}

impl DeskBox {
    pub fn title(&self) -> &str {
        self.tabs
            .get(self.active_tab)
            .or_else(|| self.tabs.first())
            .map(|t| t.title.as_str())
            .unwrap_or("新盒子")
    }

    pub fn active_tab_ref(&self) -> Option<&BoxTab> {
        self.tabs.get(self.active_tab).or_else(|| self.tabs.first())
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut BoxTab> {
        let idx = if self.active_tab < self.tabs.len() {
            self.active_tab
        } else {
            0
        };
        self.tabs.get_mut(idx)
    }

    pub fn new_organizer(
        id: impl Into<String>,
        title: impl Into<String>,
        rule_tag: Option<String>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Self {
        let id = id.into();
        let title = title.into();
        Self {
            id: id.clone(),
            x,
            y,
            width,
            height,
            collapsed: false,
            pinned_expanded: false,
            locked: false,
            view_mode: ViewMode::Icon,
            icon_size: IconSize::Medium,
            sort_kind: SortKind::Name,
            sort_asc: true,
            group_by_time: false,
            active_tab: 0,
            tabs: vec![BoxTab {
                id: format!("{id}-tab0"),
                title,
                source: BoxSource::Organizer {
                    rule_tag,
                    items: Vec::new(),
                },
            }],
            theme_override: None,
        }
    }

    pub fn new_map_folder(
        id: impl Into<String>,
        title: impl Into<String>,
        root_path: PathBuf,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Self {
        let id = id.into();
        let title = title.into();
        Self {
            id: id.clone(),
            x,
            y,
            width,
            height,
            collapsed: false,
            pinned_expanded: false,
            locked: false,
            view_mode: ViewMode::Icon,
            icon_size: IconSize::Medium,
            sort_kind: SortKind::Name,
            sort_asc: true,
            group_by_time: false,
            active_tab: 0,
            tabs: vec![BoxTab {
                id: format!("{id}-tab0"),
                title,
                source: BoxSource::MapFolder {
                    root_path,
                    current_subpath: None,
                },
            }],
            theme_override: None,
        }
    }

    pub fn new_recent(id: impl Into<String>, x: i32, y: i32, width: i32, height: i32) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            x,
            y,
            width,
            height,
            collapsed: false,
            pinned_expanded: false,
            locked: false,
            view_mode: ViewMode::List,
            icon_size: IconSize::Small,
            sort_kind: SortKind::ModifiedTime,
            sort_asc: false,
            group_by_time: true,
            active_tab: 0,
            tabs: vec![BoxTab {
                id: format!("{id}-tab0"),
                title: "最近文件".to_string(),
                source: BoxSource::Recent,
            }],
            theme_override: None,
        }
    }

    pub fn new_text_box(
        id: impl Into<String>,
        title: impl Into<String>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Self {
        let id = id.into();
        let title = title.into();
        Self {
            id: id.clone(),
            x,
            y,
            width,
            height,
            collapsed: false,
            pinned_expanded: false,
            locked: false,
            view_mode: ViewMode::List,
            icon_size: IconSize::Medium,
            sort_kind: SortKind::Name,
            sort_asc: true,
            group_by_time: false,
            active_tab: 0,
            tabs: vec![BoxTab {
                id: format!("{id}-tab0"),
                title,
                source: BoxSource::TextBox { items: Vec::new() },
            }],
            theme_override: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneralConfig {
    pub language: Language,
    pub auto_start: bool,
    pub auto_expand_on_hover: bool,
    pub auto_switch_tab_on_hover: bool,
    pub open_internal_folder_in_mapbox: bool,
    pub double_click_hide_icons: bool,
    pub hide_desktop_icons: bool,
    pub show_boxes: bool,
    #[serde(default)]
    pub force_show_desktop_icons_on_startup: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            language: Language::ZhCn,
            auto_start: false,
            auto_expand_on_hover: false,
            auto_switch_tab_on_hover: false,
            open_internal_folder_in_mapbox: true,
            double_click_hide_icons: true,
            hide_desktop_icons: false,
            show_boxes: true,
            force_show_desktop_icons_on_startup: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrganizeConfig {
    pub rearrange_after_organize: bool,
    pub organize_hidden_files: bool,
    pub reorganize_on_rename: bool,
    pub auto_arrange_on_startup: bool,
    pub realtime_arrange: bool,
    pub arrange_map_boxes: bool,
    #[serde(default)]
    pub treat_folder_link_as_folder: bool,
}

impl Default for OrganizeConfig {
    fn default() -> Self {
        Self {
            rearrange_after_organize: true,
            organize_hidden_files: false,
            reorganize_on_rename: false,
            auto_arrange_on_startup: true,
            realtime_arrange: false,
            arrange_map_boxes: false,
            treat_folder_link_as_folder: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickBoxConfig {
    pub enabled: bool,
    pub double_alt_toggle: bool,
    pub hotkey: String,
    pub topmost: bool,
    pub auto_hide_at_edge: bool,
    pub auto_hide_on_focus_loss: bool,
    pub auto_switch_tab_on_hover: bool,
    pub open_internal_folder: bool,
    pub blur: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for QuickBoxConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            double_alt_toggle: true,
            hotkey: "Alt+Space".to_string(),
            topmost: true,
            auto_hide_at_edge: false,
            auto_hide_on_focus_loss: true,
            auto_switch_tab_on_hover: false,
            open_internal_folder: true,
            blur: true,
            x: 320,
            y: 120,
            width: 680,
            height: 440,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvancedConfig {
    #[serde(default = "default_true_flag")]
    pub hardware_acceleration: bool,
    pub peek_hotkey: String,
    pub organize_hotkey: String,
    pub box_blur: bool,
    pub blur_degree: u8,
    pub box_animation: bool,
    pub handle_display_change: bool,
    pub use_native_menu: bool,
    #[serde(default = "default_true_flag")]
    pub offline_activated: bool,
    #[serde(default = "default_true_flag")]
    pub show_text_box_entry: bool,
}

fn default_true_flag() -> bool {
    true
}

impl Default for AdvancedConfig {
    fn default() -> Self {
        Self {
            hardware_acceleration: true,
            peek_hotkey: "Alt+D".to_string(),
            organize_hotkey: "Ctrl+Alt+O".to_string(),
            box_blur: false,
            blur_degree: 30,
            box_animation: true,
            handle_display_change: true,
            use_native_menu: false,
            offline_activated: true,
            show_text_box_entry: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutBackupConfig {
    pub backup_dir: PathBuf,
    pub daily_auto_backup: bool,
    pub auto_load_on_corruption: bool,
    pub last_auto_backup_date: String,
    #[serde(default = "default_backup_keep_days")]
    pub backup_keep_days: u32,
}

fn default_backup_keep_days() -> u32 {
    7
}

impl Default for LayoutBackupConfig {
    fn default() -> Self {
        Self {
            backup_dir: logging::app_data_dir().join("layouts"),
            daily_auto_backup: true,
            auto_load_on_corruption: true,
            last_auto_backup_date: String::new(),
            backup_keep_days: 7,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutEntry {
    pub id: String,
    pub title: String,
    pub manual: bool,
    pub created_at: String,
    pub file_path: PathBuf,
    #[serde(default)]
    pub is_coodesker: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxRectSnapshot {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayLayoutProfile {
    pub work_left: i32,
    pub work_top: i32,
    pub work_width: i32,
    pub work_height: i32,
    #[serde(default = "default_dpi_96")]
    pub dpi: u32,
    #[serde(default)]
    pub boxes: Vec<BoxRectSnapshot>,
}

fn default_dpi_96() -> u32 {
    96
}

impl DisplayLayoutProfile {
    fn work_area(&self) -> WorkArea {
        WorkArea {
            left: self.work_left,
            top: self.work_top,
            right: self.work_left + self.work_width.max(180),
            bottom: self.work_top + self.work_height.max(120),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    pub version: u32,
    pub general: GeneralConfig,
    pub organize: OrganizeConfig,
    pub theme: BoxTheme,
    pub quick_box: QuickBoxConfig,
    pub advanced: AdvancedConfig,
    pub layout: LayoutBackupConfig,
    pub categories: Vec<CategoryRule>,
    pub boxes: Vec<DeskBox>,
    pub next_box_seq: u32,
    #[serde(default)]
    pub active_display_profile: String,
    #[serde(default)]
    pub display_layouts: HashMap<String, DisplayLayoutProfile>,
    /// Desktop paths explicitly excluded from automatic grouping.
    #[serde(default)]
    pub desktop_pinned_items: Vec<String>,
    /// Desktop file identities indexed by original path, for rename detection.
    #[serde(default)]
    pub desktop_file_ids: HashMap<String, String>,
    /// Screen coordinates of manually placed desktop icons.
    #[serde(default)]
    pub desktop_icon_positions: HashMap<String, [i32; 2]>,
    /// File open counts keyed by lowercased file name or path (for SortKind::OpenCount).
    #[serde(default)]
    pub open_counts: HashMap<String, u32>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let categories = CategoryRule::defaults();
        Self {
            version: 6,
            general: GeneralConfig::default(),
            organize: OrganizeConfig::default(),
            theme: BoxTheme::default(),
            quick_box: QuickBoxConfig::default(),
            advanced: AdvancedConfig::default(),
            layout: LayoutBackupConfig::default(),
            categories,
            boxes: Vec::new(),
            next_box_seq: 1,
            active_display_profile: String::new(),
            display_layouts: HashMap::new(),
            desktop_pinned_items: Vec::new(),
            desktop_file_ids: HashMap::new(),
            desktop_icon_positions: HashMap::new(),
            open_counts: HashMap::new(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        logging::app_data_dir().join("config.json")
    }

    pub fn load_or_default() -> Self {
        Self::load_from_path(&Self::config_path())
    }

    pub fn load_from_path(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<AppConfig>(&raw) {
                Ok(mut cfg) => {
                    if cfg.categories.is_empty() {
                        cfg.categories = CategoryRule::defaults();
                    }
                    if cfg.version < 2 {
                        if cfg.theme.box_color == 0x1E222A && cfg.theme.box_alpha == 72 {
                            cfg.theme.box_color = 0x000000;
                            cfg.theme.box_alpha = 26;
                            cfg.theme.title_alpha = 46;
                        }
                        cfg.version = 2;
                    }
                    if cfg.version < 3 {
                        cfg.general.hide_desktop_icons = true;
                        cfg.version = 3;
                    }
                    if cfg.version < 4 {
                        // Recover from earlier double-click bug that flipped hide_desktop_icons to false
                        cfg.general.show_boxes = true;
                        cfg.version = 4;
                    }
                    if cfg.version < 5 {
                        // Per-icon cabinet separation replaces whole-desktop SysListView32 hiding
                        cfg.general.hide_desktop_icons = false;
                        cfg.version = 5;
                    }
                    cfg
                }
                Err(e) => {
                    crate::log_warn!("Config JSON parse failed ({e}), checking layout backups");
                    let fallback = AppConfig::default();
                    if let Ok(backups) = fallback.list_layouts() {
                        if let Some(latest) = backups.first() {
                            if let Ok(b_raw) = fs::read_to_string(&latest.file_path) {
                                if let Ok(restored) = serde_json::from_str::<AppConfig>(&b_raw) {
                                    crate::log_info!("Restored config from backup {}", latest.id);
                                    return restored;
                                }
                            }
                        }
                    }
                    fallback
                }
            },
            Err(_) => {
                let mut cfg = Self::default();
                cfg.seed_default_boxes(1920, 1080);
                cfg
            }
        }
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        self.save_to_path(&Self::config_path())
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Creates sensible default category boxes laid out cleanly on the primary monitor.
    pub fn seed_default_boxes(&mut self, screen_w: i32, screen_h: i32) {
        if !self.boxes.is_empty() {
            return;
        }
        let margin = 24;
        let gap = 16;
        let box_w = ((screen_w - margin * 2 - gap * 2) / 3).clamp(260, 380);
        let box_h = ((screen_h - 100 - margin * 2 - gap) / 2).clamp(220, 320);

        let enabled_cats: Vec<CategoryRule> = self
            .categories
            .iter()
            .filter(|c| c.enabled)
            .cloned()
            .collect();
        for (idx, cat) in enabled_cats.into_iter().take(6).enumerate() {
            let col = (idx % 3) as i32;
            let row = (idx / 3) as i32;
            let x = margin + col * (box_w + gap);
            let y = margin + row * (box_h + gap);
            let id = self.alloc_box_id();
            self.boxes.push(DeskBox::new_organizer(
                id,
                cat.title,
                Some(cat.tag),
                x,
                y,
                box_w,
                box_h,
            ));
        }
    }

    pub fn alloc_box_id(&mut self) -> String {
        let id = format!("box-{}", self.next_box_seq);
        self.next_box_seq += 1;
        id
    }

    pub fn create_layout_backup(&mut self, manual: bool) -> Result<LayoutEntry, ConfigError> {
        fs::create_dir_all(&self.layout.backup_dir)?;
        let now = Local::now();
        let id = now.format("%Y%m%d%H%M%S").to_string();
        let prefix = if manual { "manual" } else { "auto" };
        let file_path = self
            .layout
            .backup_dir
            .join(format!("{prefix}-{id}.rcbackup"));
        self.save_to_path(&file_path)?;

        if !manual {
            self.layout.last_auto_backup_date = now.format("%Y-%m-%d").to_string();
            let keep = self.layout.backup_keep_days.clamp(1, 365) as usize;
            self.prune_auto_backups(keep)?;
        }

        Ok(LayoutEntry {
            id: id.clone(),
            title: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            manual,
            created_at: now.to_rfc3339(),
            file_path,
            is_coodesker: false,
        })
    }

    pub fn maybe_daily_auto_backup(&mut self) {
        if !self.layout.daily_auto_backup {
            return;
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        if self.layout.last_auto_backup_date != today {
            if let Err(e) = self.create_layout_backup(false) {
                crate::log_warn!("Daily auto backup failed: {e}");
            }
        }
    }

    pub fn list_layouts(&self) -> Result<Vec<LayoutEntry>, ConfigError> {
        let mut entries = Vec::new();
        if self.layout.backup_dir.exists() {
            for entry in fs::read_dir(&self.layout.backup_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("rcbackup") {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let (manual, id) = if let Some(rest) = stem.strip_prefix("manual-") {
                    (true, rest.to_string())
                } else if let Some(rest) = stem.strip_prefix("auto-") {
                    (false, rest.to_string())
                } else {
                    (true, stem.to_string())
                };
                entries.push(LayoutEntry {
                    id: id.clone(),
                    title: id,
                    manual,
                    created_at: String::new(),
                    file_path: path,
                    is_coodesker: false,
                });
            }
            entries.sort_by(|a, b| b.id.cmp(&a.id));
        }

        // Also include discovered Coodesker native backups and desk.cache
        for (title, path) in coodesker_import::discover_coodesker_backups() {
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("coodesker")
                .to_string();
            entries.push(LayoutEntry {
                id,
                title,
                manual: true,
                created_at: String::new(),
                file_path: path,
                is_coodesker: true,
            });
        }
        Ok(entries)
    }

    pub fn apply_layout(&mut self, file_path: &Path) -> Result<(), ConfigError> {
        if !file_path.exists() {
            return Err(ConfigError::LayoutNotFound(file_path.display().to_string()));
        }
        let ext = file_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if ext == "backup" || ext == "cache" {
            coodesker_import::import_coodesker_backup_file(file_path, self).map_err(|msg| {
                ConfigError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
            })?;
            self.active_display_profile.clear();
            self.display_layouts.clear();
            self.save()?;
            return Ok(());
        }

        let raw = fs::read_to_string(file_path)?;
        if let Ok(restored) = serde_json::from_str::<AppConfig>(&raw) {
            self.boxes = restored.boxes;
            self.categories = restored.categories;
            self.theme = restored.theme;
            self.next_box_seq = self.next_box_seq.max(restored.next_box_seq);
            self.active_display_profile = restored.active_display_profile;
            self.display_layouts = restored.display_layouts;
            self.save()?;
            return Ok(());
        }

        coodesker_import::import_coodesker_backup_file(file_path, self).map_err(|msg| {
            ConfigError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
        })?;
        self.active_display_profile.clear();
        self.display_layouts.clear();
        self.save()?;
        Ok(())
    }

    /// Saves the current box geometries under `env.profile_key` so subsequent remote/multi-DPI
    /// sessions cannot overwrite this monitor's hand-tuned layout.
    pub fn record_display_snapshot(&mut self, env: &DisplayEnvironment) {
        let snaps = self
            .boxes
            .iter()
            .map(|b| BoxRectSnapshot {
                id: b.id.clone(),
                x: b.x,
                y: b.y,
                width: b.width,
                height: b.height,
                collapsed: b.collapsed,
            })
            .collect();
        self.active_display_profile = env.profile_key.clone();
        self.display_layouts.insert(
            env.profile_key.clone(),
            DisplayLayoutProfile {
                work_left: env.primary_work.left,
                work_top: env.primary_work.top,
                work_width: env.primary_work.width(),
                work_height: env.primary_work.height(),
                dpi: env.dpi,
                boxes: snaps,
            },
        );
    }

    /// Clears stale per-monitor caches (used after importing/restoring a fresh layout)
    /// and binds the imported layout as authoritative for `env`.
    pub fn reset_display_layouts(&mut self, env: &DisplayEnvironment) {
        self.display_layouts.clear();
        self.record_display_snapshot(env);
    }

    /// Switches to `env`'s stored layout when the monitor resolution or DPI changes (e.g. RDP from
    /// a 15.6" laptop and returning to a 2K host monitor). Preserves existing profile snapshots intact
    /// and returns `true` if `self.boxes` or `active_display_profile` changed.
    pub fn sync_display_profile(&mut self, env: &DisplayEnvironment) -> bool {
        if self.active_display_profile.is_empty() {
            self.record_display_snapshot(env);
            return true;
        }
        if self.active_display_profile == env.profile_key {
            if !self.display_layouts.contains_key(&env.profile_key) {
                self.record_display_snapshot(env);
                return true;
            }
            return false;
        }

        // Preserve an initial snapshot of the outgoing profile if none existed yet,
        // without overwriting an already-saved authoritative layout.
        let src_wa = if let Some(prev) = self.display_layouts.get(&self.active_display_profile) {
            prev.work_area()
        } else {
            let max_r = self
                .boxes
                .iter()
                .map(|b| b.x + b.width)
                .max()
                .unwrap_or(1920)
                .max(800);
            let max_b = self
                .boxes
                .iter()
                .map(|b| b.y + b.height)
                .max()
                .unwrap_or(1080)
                .max(600);
            let inferred_wa = WorkArea {
                left: 0,
                top: 0,
                right: max_r,
                bottom: max_b,
            };
            let prev_key = self.active_display_profile.clone();
            let prev_snaps = self
                .boxes
                .iter()
                .map(|b| BoxRectSnapshot {
                    id: b.id.clone(),
                    x: b.x,
                    y: b.y,
                    width: b.width,
                    height: b.height,
                    collapsed: b.collapsed,
                })
                .collect();
            self.display_layouts.insert(
                prev_key,
                DisplayLayoutProfile {
                    work_left: inferred_wa.left,
                    work_top: inferred_wa.top,
                    work_width: inferred_wa.width(),
                    work_height: inferred_wa.height(),
                    dpi: env.dpi,
                    boxes: prev_snaps,
                },
            );
            inferred_wa
        };

        let dst_wa = env.primary_work;
        if let Some(target_profile) = self.display_layouts.get(&env.profile_key).cloned() {
            let by_id: HashMap<&str, &BoxRectSnapshot> = target_profile
                .boxes
                .iter()
                .map(|s| (s.id.as_str(), s))
                .collect();
            for b in &mut self.boxes {
                if let Some(snap) = by_id.get(b.id.as_str()) {
                    b.x = snap.x;
                    b.y = snap.y;
                    b.width = snap.width;
                    b.height = snap.height;
                    b.collapsed = snap.collapsed;
                } else {
                    let (nx, ny, nw, nh) =
                        scale_rect_in_work_area(b.x, b.y, b.width, b.height, src_wa, dst_wa);
                    b.x = nx;
                    b.y = ny;
                    b.width = nw;
                    b.height = nh;
                }
            }
        } else {
            for b in &mut self.boxes {
                let (nx, ny, nw, nh) =
                    scale_rect_in_work_area(b.x, b.y, b.width, b.height, src_wa, dst_wa);
                b.x = nx;
                b.y = ny;
                b.width = nw;
                b.height = nh;
            }
        }

        self.record_display_snapshot(env);
        true
    }

    pub fn delete_layout(&self, file_path: &Path) -> Result<(), ConfigError> {
        if file_path.exists() {
            fs::remove_file(file_path)?;
        }
        Ok(())
    }

    fn prune_auto_backups(&self, keep_max: usize) -> Result<(), ConfigError> {
        let mut autos: Vec<LayoutEntry> = self
            .list_layouts()?
            .into_iter()
            .filter(|e| !e.manual)
            .collect();
        if autos.len() > keep_max {
            for old in autos.drain(keep_max..) {
                let _ = fs::remove_file(old.file_path);
            }
        }
        Ok(())
    }

    pub fn export_to_file(&self, dest: &Path) -> Result<(), ConfigError> {
        let ext = dest
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if ext == "backup" || ext == "cache" {
            let use_backup_key = ext == "backup";
            coodesker_import::export_coodesker_backup_file(self, dest, use_backup_key, 1920, 1080)
                .map_err(|msg| {
                    ConfigError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
                })?;
            return Ok(());
        }
        self.save_to_path(dest)
    }

    pub fn import_from_file(&mut self, src: &Path) -> Result<(), ConfigError> {
        let raw = fs::read_to_string(src)?;
        let imported: AppConfig = serde_json::from_str(&raw)?;
        *self = imported;
        self.save()?;
        Ok(())
    }

    pub fn is_desktop_pinned(&self, name: &str) -> bool {
        self.desktop_pinned_items
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn add_desktop_pinned(&mut self, name: &str) {
        let trimmed = name.trim();
        if !trimmed.is_empty() && !self.is_desktop_pinned(trimmed) {
            self.desktop_pinned_items.push(trimmed.to_string());
        }
    }

    pub fn remove_desktop_pinned(&mut self, name: &str) {
        self.desktop_pinned_items
            .retain(|n| !n.eq_ignore_ascii_case(name));
    }

    pub fn clear_desktop_pinned(&mut self) {
        self.desktop_pinned_items.clear();
    }

    pub fn record_item_open(&mut self, path: &Path) {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let key = name.to_ascii_lowercase();
            let entry = self.open_counts.entry(key).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    pub fn item_open_count(&self, name: &str) -> u32 {
        self.open_counts
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
    }

    pub fn export_rules_to_file(&self, dest: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.categories)?;
        fs::write(dest, json)?;
        Ok(())
    }

    pub fn import_rules_from_file(&mut self, src: &Path) -> Result<usize, ConfigError> {
        self.import_rules_to_config(src, &Self::config_path())
    }

    fn import_rules_to_config(&mut self, src: &Path, config: &Path) -> Result<usize, ConfigError> {
        let raw = fs::read_to_string(src)?;
        let imported: Vec<CategoryRule> = serde_json::from_str(&raw)?;
        if imported.is_empty() {
            return Err(ConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "规则文件为空",
            )));
        }
        let count = imported.len();
        self.categories = imported;
        self.save_to_path(config)?;
        Ok(count)
    }
}

/// Parses a human-readable Windows hotkey specification such as `"Alt+D"`,
/// `"Ctrl+Alt+O"`, `"Alt+Space"`, or `"Ctrl+Shift+F5"` into `(modifiers, vk)`.
pub fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_WIN: u32 = 0x0008;

    let mut mods = 0u32;
    let mut vk: Option<u32> = None;

    for raw_part in spec.split('+') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        match part.to_ascii_uppercase().as_str() {
            "ALT" => mods |= MOD_ALT,
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" => mods |= MOD_WIN,
            "SPACE" => vk = Some(0x20),
            "TAB" => vk = Some(0x09),
            "ENTER" | "RETURN" => vk = Some(0x0D),
            "ESC" | "ESCAPE" => vk = Some(0x1B),
            "HOME" => vk = Some(0x24),
            "END" => vk = Some(0x23),
            "INSERT" | "INS" => vk = Some(0x2D),
            "DELETE" | "DEL" => vk = Some(0x2E),
            "BACKSPACE" | "BS" => vk = Some(0x08),
            "UP" => vk = Some(0x26),
            "DOWN" => vk = Some(0x28),
            "LEFT" => vk = Some(0x25),
            "RIGHT" => vk = Some(0x27),
            other => {
                if let Some(rest) = other.strip_prefix('F') {
                    if let Ok(n) = rest.parse::<u32>() {
                        if (1..=12).contains(&n) {
                            vk = Some(0x70 + (n - 1));
                            continue;
                        }
                    }
                }
                if other.len() == 1 {
                    let b = other.as_bytes()[0];
                    if b.is_ascii_alphanumeric() {
                        vk = Some(b as u32);
                    }
                }
            }
        }
    }

    let key = vk?;
    if mods == 0 {
        return None;
    }
    Some((mods, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_categories_cover_six_coodesker_groups() {
        let cats = CategoryRule::defaults();
        assert_eq!(cats.len(), 6);
        assert_eq!(cats[0].exts, ".lnk;.url");
        assert_eq!(cats[1].exts, "\\");
        assert_eq!(cats[5].exts, "*");
    }

    #[test]
    fn config_roundtrip_and_backup_pruning() {
        let temp = std::env::temp_dir().join(format!("rc_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        let cfg_path = temp.join("config.json");
        let mut cfg = AppConfig::default();
        cfg.layout.backup_dir = temp.join("layouts");
        cfg.seed_default_boxes(1920, 1080);
        assert_eq!(cfg.boxes.len(), 6);
        cfg.save_to_path(&cfg_path).unwrap();

        let loaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(loaded.boxes.len(), 6);
        assert_eq!(loaded.categories.len(), 6);

        let entry = cfg.create_layout_backup(true).unwrap();
        assert!(entry.file_path.exists());
        let list = cfg.list_layouts().unwrap();
        assert_eq!(list.iter().filter(|e| !e.is_coodesker).count(), 1);

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn remote_laptop_switch_and_return_restores_exact_2k_layout() {
        let env_2k = DisplayEnvironment {
            profile_key: "0,0,2560,1440@96".to_string(),
            primary_work: WorkArea {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1400,
            },
            dpi: 96,
        };
        let env_laptop_rdp = DisplayEnvironment {
            profile_key: "0,0,1920,1080@144".to_string(),
            primary_work: WorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            },
            dpi: 144,
        };

        let mut cfg = AppConfig::default();
        cfg.boxes.push(DeskBox::new_organizer(
            "box-1", "工作", None, 1566, 24, 960, 1320,
        ));
        cfg.record_display_snapshot(&env_2k);

        // Connect via 15.6" laptop RDP: layout scales cleanly inside 1920x1032 without overwriting 2K
        assert!(cfg.sync_display_profile(&env_laptop_rdp));
        assert_eq!(cfg.active_display_profile, env_laptop_rdp.profile_key);
        assert!(cfg.boxes[0].x + cfg.boxes[0].width <= 1920);
        assert!(cfg.boxes[0].y + cfg.boxes[0].height <= 1032);

        // Simulate adding a file while on remote session
        if let BoxSource::Organizer { ref mut items, .. } = cfg.boxes[0].tabs[0].source {
            items.push("RemoteNote.txt".to_string());
        }

        // Disconnect RDP and reopen on 2K local monitor -> exact 1-pixel restore + keep new file!
        assert!(cfg.sync_display_profile(&env_2k));
        assert_eq!(cfg.active_display_profile, env_2k.profile_key);
        assert_eq!(cfg.boxes[0].x, 1566);
        assert_eq!(cfg.boxes[0].y, 24);
        assert_eq!(cfg.boxes[0].width, 960);
        assert_eq!(cfg.boxes[0].height, 1320);
        if let BoxSource::Organizer { ref items, .. } = cfg.boxes[0].tabs[0].source {
            assert_eq!(items, &vec!["RemoteNote.txt".to_string()]);
        } else {
            panic!("expected organizer source");
        }
    }

    #[test]
    fn hotkey_parser_handles_standard_and_invalid_specs() {
        assert_eq!(parse_hotkey("Alt+D"), Some((0x0001, b'D' as u32)));
        assert_eq!(
            parse_hotkey("Ctrl+Alt+O"),
            Some((0x0002 | 0x0001, b'O' as u32))
        );
        assert_eq!(parse_hotkey("Alt+Space"), Some((0x0001, 0x20)));
        assert_eq!(parse_hotkey("Ctrl+Shift+F5"), Some((0x0002 | 0x0004, 0x74)));
        assert_eq!(parse_hotkey("D"), None); // requires at least one modifier
        assert_eq!(parse_hotkey(""), None);
    }

    #[test]
    fn text_box_and_rules_export_import_roundtrip() {
        let temp = std::env::temp_dir().join(format!("rc_test_2226_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        let mut cfg = AppConfig::default();
        let mut tb = DeskBox::new_text_box("box-t1", "今日待办", 100, 100, 320, 280);
        if let BoxSource::TextBox { ref mut items } = tb.tabs[0].source {
            items.push(TextNoteItem {
                id: "n1".to_string(),
                text: "提交发版包".to_string(),
                strikethrough: true,
                remind_at: Some("2026-12-13 18:00".to_string()),
                repeat: TextRepeat::Daily,
                monthly_day: None,
                created_at: 1,
            });
        }
        cfg.boxes.push(tb);
        cfg.record_item_open(Path::new("C:\\Desktop\\Report.pdf"));
        cfg.record_item_open(Path::new("C:\\Desktop\\Report.pdf"));
        assert_eq!(cfg.item_open_count("report.pdf"), 2);

        let cfg_path = temp.join("cfg.json");
        cfg.save_to_path(&cfg_path).unwrap();
        let loaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(loaded.item_open_count("Report.pdf"), 2);
        assert!(matches!(
            loaded.boxes[0].tabs[0].source,
            BoxSource::TextBox { .. }
        ));

        let rules_path = temp.join("rules.json");
        cfg.export_rules_to_file(&rules_path).unwrap();
        let mut cfg2 = AppConfig::default();
        cfg2.categories.clear();
        let imported_path = temp.join("imported.json");
        let count = cfg2
            .import_rules_to_config(&rules_path, &imported_path)
            .unwrap();
        assert_eq!(count, 6);
        assert_eq!(
            fs::read_to_string(&imported_path).unwrap(),
            serde_json::to_string_pretty(&cfg2).unwrap()
        );

        let _ = fs::remove_dir_all(&temp);
    }
}
