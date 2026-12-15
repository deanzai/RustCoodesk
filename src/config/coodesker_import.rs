use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::blowfish_tables::{BLOWFISH_P_INIT, BLOWFISH_S_INIT};
use super::{AppConfig, BoxSource, BoxTab, BoxTheme, DeskBox, IconSize, SortKind, ViewMode};

pub const COODESKER_CACHE_KEY: &[u8] = b"FindWindow";
pub const COODESKER_BACKUP_KEY: &[u8] = b"ShellExecute";

/// Exact parity with `FUN_140104380` (`GetOutputLength`): aligns positive byte counts up to an 8-byte boundary.
#[inline]
pub const fn blowfish_get_output_length(input_len: usize) -> usize {
    if input_len == 0 {
        return 0;
    }
    let rem = input_len & 7;
    if rem == 0 {
        input_len
    } else {
        (input_len - rem) + 8
    }
}

pub struct Blowfish {
    p: [u32; 18],
    s: [u32; 1024],
}

impl Blowfish {
    /// Initializes Blowfish S/P boxes matching `FUN_140104390` (`Blowfish_InitKey`).
    /// Returns an error instead of panicking if `key` is empty.
    pub fn try_new(key: &[u8]) -> Result<Self, String> {
        if key.is_empty() {
            return Err("Blowfish 密钥不能为空".to_string());
        }
        let mut bf = Self {
            p: BLOWFISH_P_INIT,
            s: BLOWFISH_S_INIT,
        };
        let mut j = 0usize;
        for p_item in &mut bf.p {
            let mut data = 0u32;
            for _ in 0..4 {
                data = (data << 8) | (key[j] as u32);
                j += 1;
                if j == key.len() {
                    j = 0;
                }
            }
            *p_item ^= data;
        }

        let (mut xl, mut xr) = (0u32, 0u32);
        for i in (0..18).step_by(2) {
            (xl, xr) = bf.encrypt_block(xl, xr);
            bf.p[i] = xl;
            bf.p[i + 1] = xr;
        }
        for i in (0..1024).step_by(2) {
            (xl, xr) = bf.encrypt_block(xl, xr);
            bf.s[i] = xl;
            bf.s[i + 1] = xr;
        }
        Ok(bf)
    }

    pub fn new(key: &[u8]) -> Self {
        Self::try_new(key).expect("Blowfish key must not be empty")
    }

    #[inline(always)]
    fn f(&self, x: u32) -> u32 {
        let a = ((x >> 24) & 0xFF) as usize;
        let b = ((x >> 16) & 0xFF) as usize;
        let c = ((x >> 8) & 0xFF) as usize;
        let d = (x & 0xFF) as usize;
        let y = self.s[a].wrapping_add(self.s[256 + b]);
        (y ^ self.s[512 + c]).wrapping_add(self.s[768 + d])
    }

    #[inline(always)]
    pub fn encrypt_block(&self, mut xl: u32, mut xr: u32) -> (u32, u32) {
        for i in 0..16 {
            xl ^= self.p[i];
            xr ^= self.f(xl);
            std::mem::swap(&mut xl, &mut xr);
        }
        std::mem::swap(&mut xl, &mut xr);
        xr ^= self.p[16];
        xl ^= self.p[17];
        (xl, xr)
    }

    #[inline(always)]
    pub fn decrypt_block(&self, mut xl: u32, mut xr: u32) -> (u32, u32) {
        for i in (2..=17).rev() {
            xl ^= self.p[i];
            xr ^= self.f(xl);
            std::mem::swap(&mut xl, &mut xr);
        }
        std::mem::swap(&mut xl, &mut xr);
        xr ^= self.p[1];
        xl ^= self.p[0];
        (xl, xr)
    }

    /// Zero-allocation in-buffer ECB encryption matching `FUN_140104230`.
    pub fn encrypt_le_ecb_into(&self, data: &[u8], out: &mut [u8]) -> Result<usize, String> {
        if data.is_empty() {
            return Ok(0);
        }
        let out_len = blowfish_get_output_length(data.len());
        if out.len() < out_len {
            return Err(format!("输出缓冲区不足: need={out_len}, cap={}", out.len()));
        }
        let full_blocks_bytes = data.len() & !7;
        for (src, dst) in data[..full_blocks_bytes]
            .as_chunks::<8>()
            .0
            .iter()
            .zip(out[..full_blocks_bytes].as_chunks_mut::<8>().0.iter_mut())
        {
            let xl = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
            let xr = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
            let (el, er) = self.encrypt_block(xl, xr);
            dst[..4].copy_from_slice(&el.to_le_bytes());
            dst[4..8].copy_from_slice(&er.to_le_bytes());
        }
        if full_blocks_bytes < data.len() {
            let mut blk = [0u8; 8];
            let rem = data.len() - full_blocks_bytes;
            blk[..rem].copy_from_slice(&data[full_blocks_bytes..]);
            let xl = u32::from_le_bytes([blk[0], blk[1], blk[2], blk[3]]);
            let xr = u32::from_le_bytes([blk[4], blk[5], blk[6], blk[7]]);
            let (el, er) = self.encrypt_block(xl, xr);
            out[full_blocks_bytes..full_blocks_bytes + 4].copy_from_slice(&el.to_le_bytes());
            out[full_blocks_bytes + 4..out_len].copy_from_slice(&er.to_le_bytes());
        }
        Ok(out_len)
    }

    /// Zero-allocation in-buffer ECB decryption matching `FUN_140104170`.
    pub fn decrypt_le_ecb_into(&self, data: &[u8], out: &mut [u8]) -> Result<usize, String> {
        let aligned_len = data.len() & !7;
        if aligned_len == 0 {
            return Ok(0);
        }
        if out.len() < aligned_len {
            return Err(format!(
                "输出缓冲区不足: need={aligned_len}, cap={}",
                out.len()
            ));
        }
        for (src, dst) in data[..aligned_len]
            .as_chunks::<8>()
            .0
            .iter()
            .zip(out[..aligned_len].as_chunks_mut::<8>().0.iter_mut())
        {
            let xl = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
            let xr = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
            let (dl, dr) = self.decrypt_block(xl, xr);
            dst[..4].copy_from_slice(&dl.to_le_bytes());
            dst[4..8].copy_from_slice(&dr.to_le_bytes());
        }
        Ok(aligned_len)
    }

    /// Encrypts using Coodesker's little-endian 8-byte ECB Blowfish with 0x00 tail padding (`FUN_140104230`).
    pub fn encrypt_le_ecb(&self, data: &[u8]) -> Vec<u8> {
        let out_len = blowfish_get_output_length(data.len());
        let mut out = vec![0u8; out_len];
        let _ = self.encrypt_le_ecb_into(data, &mut out);
        out
    }

    /// Decrypts Coodesker's little-endian 8-byte ECB Blowfish blocks (`FUN_140104170`).
    pub fn decrypt_le_ecb(&self, data: &[u8]) -> Vec<u8> {
        let aligned_len = data.len() & !7;
        let mut out = vec![0u8; aligned_len];
        let _ = self.decrypt_le_ecb_into(data, &mut out);
        out
    }
}

/// Encrypts raw bytes with an optional key (matching `FUN_140108790` `param_3 == NULL` plaintext fallback).
pub fn encrypt_coodesker_blob(plain: &[u8], key: Option<&[u8]>) -> Result<Vec<u8>, String> {
    if plain.is_empty() {
        return Err("待写入的 Coodesker 数据为空".to_string());
    }
    match key {
        None => Ok(plain.to_vec()),
        Some(k) => {
            let bf = Blowfish::try_new(k)?;
            let expected_len = blowfish_get_output_length(plain.len());
            let encoded = bf.encrypt_le_ecb(plain);
            if encoded.len() != expected_len {
                return Err(format!(
                    "加密输出长度异常: expected={expected_len}, actual={}",
                    encoded.len()
                ));
            }
            Ok(encoded)
        }
    }
}

/// Decrypts bytes using an explicit key (or plaintext UTF-8 when `key` is `None`, matching `FUN_140108330`).
pub fn decrypt_coodesker_blob_with_key(raw: &[u8], key: Option<&[u8]>) -> Result<String, String> {
    if raw.is_empty() {
        return Err("Coodesker 数据为空".to_string());
    }
    let mut plain = match key {
        None => raw.to_vec(),
        Some(k) => {
            if raw.len() < 8 || (raw.len() & 7) != 0 {
                return Err(format!(
                    "Coodesker 密文长度非法 (必须为 >=8 且 8 的倍数, 实际 {})",
                    raw.len()
                ));
            }
            let bf = Blowfish::try_new(k)?;
            bf.decrypt_le_ecb(raw)
        }
    };
    while plain.last() == Some(&0) {
        plain.pop();
    }
    String::from_utf8(plain).map_err(|e| format!("解码后不是有效 UTF-8 文本: {e}"))
}

/// Decrypts a Coodesker `.backup` or `.cache` byte blob into valid UTF-8 JSON text:
/// tries plaintext JSON (`param_3 == NULL`), then `b"FindWindow"`, then `b"ShellExecute"` (`desk.backup`).
pub fn decrypt_coodesker_blob(raw: &[u8]) -> Result<String, String> {
    if raw.is_empty() {
        return Err("Coodesker 备份文件为空，无法读取".to_string());
    }
    let trimmed = raw
        .iter()
        .position(|&b| !b.is_ascii_whitespace())
        .unwrap_or(0);
    if raw.get(trimmed) == Some(&b'{') {
        let s = decrypt_coodesker_blob_with_key(raw, None)?;
        if serde_json::from_str::<serde_json::Value>(&s).is_ok() {
            return Ok(s);
        }
    }
    if raw.len() < 8 {
        return Err("Coodesker 备份文件过小，无法解密".to_string());
    }

    for candidate_key in [COODESKER_CACHE_KEY, COODESKER_BACKUP_KEY] {
        if let Ok(s) = decrypt_coodesker_blob_with_key(raw, Some(candidate_key)) {
            if serde_json::from_str::<serde_json::Value>(&s).is_ok() {
                return Ok(s);
            }
        }
    }

    Err("无法使用 FindWindow 或 ShellExecute 密钥解密为有效 Coodesker JSON".to_string())
}

/// Reads and decrypts a Coodesker file matching `FUN_140108330` boundaries.
pub fn read_and_decrypt_coodesker_file(path: &Path, key: Option<&[u8]>) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("文件路径为空".to_string());
    }
    let raw = fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
    if raw.is_empty() {
        return Err("文件长度为 0".to_string());
    }
    let text = match key {
        Some(k) => decrypt_coodesker_blob_with_key(&raw, Some(k))?,
        None => decrypt_coodesker_blob(&raw)?,
    };
    let _: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Json 解析失败: {e}"))?;
    Ok(text)
}

/// Encrypts (optional key) and writes a Coodesker layout/cache file matching `FUN_140108790`
/// (validates non-empty path/JSON, creates parent directory, checks `Encode == GetOutputLength`).
pub fn encrypt_and_write_coodesker_file(
    path: &Path,
    json_text: &str,
    key: Option<&[u8]>,
) -> Result<usize, String> {
    if path.as_os_str().is_empty() {
        return Err("输出路径为空".to_string());
    }
    if json_text.is_empty() {
        return Err("输出 JSON 内容为空".to_string());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
    }
    let bytes = encrypt_coodesker_blob(json_text.as_bytes(), key)?;
    fs::write(path, &bytes).map_err(|e| format!("写入文件失败: {e}"))?;
    Ok(bytes.len())
}

#[derive(Debug, Serialize, Deserialize)]
struct LegacyFenceFile {
    #[serde(default)]
    fence: Vec<LegacyFenceNode>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LegacyFenceNode {
    category: LegacyCategory,
    #[serde(default)]
    folders: Vec<LegacyFenceNode>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LegacyCategory {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    category_type: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    category_tag: String,
    #[serde(default)]
    directory: String,
    #[serde(default)]
    pos_left: i32,
    #[serde(default)]
    pos_top: i32,
    #[serde(default)]
    pos_right: i32,
    #[serde(default)]
    pos_bottom: i32,
    #[serde(default = "default_true")]
    expand: bool,
    #[serde(default)]
    lock: bool,
    #[serde(default)]
    list_view: bool,
    #[serde(default)]
    sel_tab_id: u64,
    #[serde(default)]
    sort_type: u32,
    #[serde(default = "default_true")]
    sort_upper: bool,
    #[serde(default)]
    icon_size_cx: i32,
    #[serde(default)]
    icon_size_cy: i32,
    #[serde(default)]
    color: u32,
    #[serde(rename = "boxAlpha", default)]
    box_alpha: u32,
    #[serde(default)]
    corner: u32,
    #[serde(rename = "showCaption", default)]
    show_caption: u32,
    #[serde(rename = "onlyIcon", default)]
    only_icon: u32,
    #[serde(rename = "lnkArrow", default)]
    lnk_arrow: u32,
    #[serde(rename = "bkImage", default)]
    bk_image: String,
    #[serde(default)]
    apps: Vec<LegacyAppItem>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
struct LegacyAppItem {
    #[serde(default)]
    file_path: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    position: i32,
}

/// Imports boxes, tabs, positions, and item assignments from a Coodesker `.backup` or `desk.cache` file.
pub fn import_coodesker_backup_file(path: &Path, cfg: &mut AppConfig) -> Result<usize, String> {
    let raw = fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
    let json_text = decrypt_coodesker_blob(&raw)?;
    let parsed: LegacyFenceFile =
        serde_json::from_str(&json_text).map_err(|e| format!("解析 Coodesker JSON 失败: {e}"))?;

    let mut imported_boxes = Vec::new();
    for display_node in &parsed.fence {
        let disp_ox = if display_node.category.category_type == 3 {
            display_node.category.pos_left
        } else {
            0
        };
        let disp_oy = if display_node.category.category_type == 3 {
            display_node.category.pos_top
        } else {
            0
        };

        for child in &display_node.folders {
            if let Some(b) = convert_fence_node(child, disp_ox, disp_oy, cfg) {
                imported_boxes.push(b);
            }
        }
    }

    if imported_boxes.is_empty() {
        return Err("该备份文件中未包含任何桌面盒子".to_string());
    }
    let count = imported_boxes.len();
    cfg.boxes = imported_boxes;
    Ok(count)
}

fn convert_fence_node(
    node: &LegacyFenceNode,
    ox: i32,
    oy: i32,
    cfg: &mut AppConfig,
) -> Option<DeskBox> {
    let c = &node.category;
    let w = (c.pos_right - c.pos_left).max(200);
    let h = (c.pos_bottom - c.pos_top).max(120);
    let x = ox + c.pos_left;
    let y = oy + c.pos_top;

    let box_id = cfg.alloc_box_id();
    let mut tabs = Vec::new();
    let mut active_tab = 0usize;

    if c.category_type == 4 && !node.folders.is_empty() {
        // Multi-tab combined box
        for (idx, sub) in node.folders.iter().enumerate() {
            if sub.category.id == c.sel_tab_id {
                active_tab = idx;
            }
            tabs.push(convert_single_tab(&sub.category, &box_id, idx));
        }
    } else {
        tabs.push(convert_single_tab(c, &box_id, 0));
    }

    let primary_cat = if c.category_type == 4 {
        node.folders
            .get(active_tab)
            .map(|n| &n.category)
            .unwrap_or(c)
    } else {
        c
    };

    Some(DeskBox {
        id: box_id,
        x,
        y,
        width: w,
        height: h,
        collapsed: !c.expand,
        pinned_expanded: false,
        locked: c.lock,
        view_mode: if primary_cat.list_view || c.list_view {
            ViewMode::List
        } else {
            ViewMode::Icon
        },
        icon_size: map_icon_size(if primary_cat.icon_size_cx > 0 {
            primary_cat.icon_size_cx
        } else {
            primary_cat.icon_size_cy
        }),
        sort_kind: map_sort_kind(primary_cat.sort_type),
        sort_asc: primary_cat.sort_upper,
        group_by_time: false,
        active_tab: active_tab.min(tabs.len().saturating_sub(1)),
        tabs,
        theme_override: build_theme_override(c, &cfg.theme),
    })
}

fn convert_single_tab(c: &LegacyCategory, box_id: &str, tab_idx: usize) -> BoxTab {
    let title = if c.name.trim().is_empty() {
        "新盒子".to_string()
    } else {
        c.name.clone()
    };

    let is_desktop_dir =
        c.directory.trim().is_empty() || c.directory.to_ascii_lowercase().ends_with("\\desktop");

    let source = if !is_desktop_dir && Path::new(&c.directory).is_dir() {
        BoxSource::MapFolder {
            root_path: PathBuf::from(&c.directory),
            current_subpath: None,
        }
    } else {
        let mut sorted_apps: Vec<&LegacyAppItem> = c.apps.iter().collect();
        sorted_apps.sort_by_key(|a| a.position);
        let mut items = Vec::with_capacity(sorted_apps.len());
        for app in sorted_apps {
            let item_name = extract_item_name(app);
            if !item_name.is_empty()
                && !items
                    .iter()
                    .any(|x: &String| x.eq_ignore_ascii_case(&item_name))
            {
                items.push(item_name);
            }
        }
        let rule_tag = if c.category_tag.trim().is_empty() {
            None
        } else {
            Some(c.category_tag.clone())
        };
        BoxSource::Organizer { rule_tag, items }
    };

    BoxTab {
        id: format!("{box_id}-tab{tab_idx}"),
        title,
        source,
    }
}

fn extract_item_name(app: &LegacyAppItem) -> String {
    let fp = app.file_path.trim();
    if fp.starts_with("::{") || Path::new(fp).is_absolute() {
        return fp.to_owned();
    }
    if !fp.is_empty() {
        if let Some(fname) = Path::new(fp).file_name().and_then(|s| s.to_str()) {
            return fname.to_string();
        }
    }
    app.name.trim().to_string()
}

fn map_icon_size(cx: i32) -> IconSize {
    if cx > 0 {
        IconSize::from_pixels(cx)
    } else {
        IconSize::Medium
    }
}

fn map_sort_kind(sort_type: u32) -> SortKind {
    match sort_type {
        1 => SortKind::Size,
        2 => SortKind::ItemType,
        3 => SortKind::ModifiedTime,
        4 => SortKind::OpenCount,
        _ => SortKind::Name,
    }
}

fn build_theme_override(c: &LegacyCategory, global: &BoxTheme) -> Option<BoxTheme> {
    const UNSET: u32 = u32::MAX;
    let has_color = c.color != UNSET && c.color != 0;
    let has_alpha = c.box_alpha != UNSET;
    let has_corner = c.corner != UNSET;
    let has_caption = c.show_caption != UNSET;
    let has_only_icon = c.only_icon != UNSET;
    let has_lnk = c.lnk_arrow != UNSET;
    let has_bk = !c.bk_image.trim().is_empty();

    if !has_color
        && !has_alpha
        && !has_corner
        && !has_caption
        && !has_only_icon
        && !has_lnk
        && !has_bk
    {
        return None;
    }

    let mut ov = global.clone();
    if has_color {
        ov.box_color = c.color & 0x00FF_FFFF;
    }
    if has_alpha {
        // Coodesker stores 0..255; convert to 0..100 percentage
        ov.box_alpha = ((c.box_alpha.min(255) * 100) / 255).clamp(5, 100) as u8;
    }
    if has_corner {
        ov.round_corner = c.corner > 0;
    }
    if has_caption {
        ov.show_caption = c.show_caption != 0;
    }
    if has_only_icon {
        ov.only_icon = c.only_icon != 0;
    }
    if has_lnk {
        ov.show_lnk_arrow = c.lnk_arrow != 0;
    }
    if has_bk {
        ov.bk_image = c.bk_image.clone();
    }
    Some(ov)
}

/// Discovers Coodesker's local `.backup` layout files and `desk.cache` under `%APPDATA%\Coodesker\cache`.
pub fn discover_coodesker_backups() -> Vec<(String, PathBuf)> {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return Vec::new();
    };
    let cache_dir = PathBuf::from(appdata).join("Coodesker").join("cache");
    let mut results = Vec::new();

    let layout_dir = cache_dir.join("layout");
    if let Ok(rd) = fs::read_dir(&layout_dir) {
        let mut backups: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("backup") {
                    let stem = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("backup")
                        .to_string();
                    Some((stem, p))
                } else {
                    None
                }
            })
            .collect();
        backups.sort_by(|a, b| b.0.cmp(&a.0));
        for (stem, p) in backups {
            results.push((format!("Coodesker 备份 {stem}"), p));
        }
    }

    let desk_cache = cache_dir.join("desk.cache");
    if desk_cache.is_file() {
        results.push(("Coodesker 当前缓存 (desk.cache)".to_string(), desk_cache));
    }
    let desk_backup = cache_dir.join("desk.backup");
    if desk_backup.is_file() {
        results.push(("Coodesker 手动备份 (desk.backup)".to_string(), desk_backup));
    }
    results
}

/// Discovers Coodesker auxiliary cache files (`mirror.cache`, `quick.cache`) under `%APPDATA%\Coodesker\cache`.
pub fn discover_coodesker_auxiliary_caches() -> Vec<(String, PathBuf)> {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return Vec::new();
    };
    let cache_dir = PathBuf::from(appdata).join("Coodesker").join("cache");
    let mut results = Vec::new();
    for name in ["mirror.cache", "quick.cache"] {
        let p = cache_dir.join(name);
        if p.is_file() {
            results.push((name.to_string(), p));
        }
    }
    results
}

/// Exports `cfg.boxes` in native Coodesker encrypted format (`b"ShellExecute"` for `.backup`,
/// `b"FindWindow"` for `.cache`, matching `FUN_1401868e0` and `FUN_140185590`).
pub fn export_coodesker_backup_file(
    cfg: &AppConfig,
    path: &Path,
    use_backup_key: bool,
    screen_w: i32,
    screen_h: i32,
) -> Result<usize, String> {
    let mut box_nodes = Vec::with_capacity(cfg.boxes.len());
    for (idx, b) in cfg.boxes.iter().enumerate() {
        let base_id = 60_000_000u64 + (idx as u64) * 100;
        let is_multi = b.tabs.len() > 1;
        if is_multi {
            let mut sub_nodes = Vec::with_capacity(b.tabs.len());
            let mut sel_id = base_id;
            for (t_idx, tab) in b.tabs.iter().enumerate() {
                let tid = base_id + t_idx as u64 + 1;
                if t_idx == b.active_tab {
                    sel_id = tid;
                }
                sub_nodes.push(LegacyFenceNode {
                    category: build_legacy_category_from_tab(tid, b, tab),
                    folders: Vec::new(),
                });
            }
            let primary_tab = b.active_tab_ref().unwrap_or(&b.tabs[0]);
            let mut cat = build_legacy_category_from_tab(base_id, b, primary_tab);
            cat.category_type = 4;
            cat.sel_tab_id = sel_id;
            cat.apps.clear();
            box_nodes.push(LegacyFenceNode {
                category: cat,
                folders: sub_nodes,
            });
        } else if let Some(tab) = b.tabs.first() {
            let mut cat = build_legacy_category_from_tab(base_id, b, tab);
            cat.category_type = 1;
            box_nodes.push(LegacyFenceNode {
                category: cat,
                folders: Vec::new(),
            });
        }
    }

    let root = LegacyFenceFile {
        fence: vec![LegacyFenceNode {
            category: LegacyCategory {
                id: 1,
                category_type: 3,
                name: String::new(),
                category_tag: String::new(),
                directory: String::new(),
                pos_left: 0,
                pos_top: 0,
                pos_right: screen_w.max(800),
                pos_bottom: screen_h.max(600),
                expand: true,
                lock: false,
                list_view: false,
                sel_tab_id: 0,
                sort_type: 0,
                sort_upper: true,
                icon_size_cx: 48,
                icon_size_cy: 48,
                color: u32::MAX,
                box_alpha: u32::MAX,
                corner: u32::MAX,
                show_caption: u32::MAX,
                only_icon: u32::MAX,
                lnk_arrow: u32::MAX,
                bk_image: String::new(),
                apps: Vec::new(),
            },
            folders: box_nodes,
        }],
    };

    let json_text = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("序列化 Coodesker JSON 失败: {e}"))?;
    let key = if use_backup_key {
        COODESKER_BACKUP_KEY
    } else {
        COODESKER_CACHE_KEY
    };
    encrypt_and_write_coodesker_file(path, &json_text, Some(key))
}

fn build_legacy_category_from_tab(id: u64, b: &DeskBox, tab: &BoxTab) -> LegacyCategory {
    let (directory, category_tag, apps) = match &tab.source {
        BoxSource::MapFolder { root_path, .. } => (
            root_path.to_string_lossy().into_owned(),
            String::new(),
            Vec::new(),
        ),
        BoxSource::Organizer { rule_tag, items } => (
            String::new(),
            rule_tag.clone().unwrap_or_default(),
            items
                .iter()
                .enumerate()
                .map(|(pos, name)| LegacyAppItem {
                    file_path: if Path::new(name).is_absolute() || name.starts_with("::{") {
                        name.clone()
                    } else {
                        String::new()
                    },
                    name: Path::new(name)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    position: pos as i32,
                })
                .collect(),
        ),
        BoxSource::Recent => (String::new(), "__catg_recent_".to_string(), Vec::new()),
        BoxSource::TextBox { .. } => (String::new(), "__catg_textbox_".to_string(), Vec::new()),
    };

    let (color, box_alpha, corner, show_caption, only_icon, lnk_arrow, bk_image) =
        if let Some(ov) = &b.theme_override {
            (
                ov.box_color,
                ((ov.box_alpha as u32) * 255) / 100,
                u32::from(ov.round_corner),
                u32::from(ov.show_caption),
                u32::from(ov.only_icon),
                u32::from(ov.show_lnk_arrow),
                ov.bk_image.clone(),
            )
        } else {
            (
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                String::new(),
            )
        };

    LegacyCategory {
        id,
        category_type: 1,
        name: tab.title.clone(),
        category_tag,
        directory,
        pos_left: b.x,
        pos_top: b.y,
        pos_right: b.x + b.width,
        pos_bottom: b.y + b.height,
        expand: !b.collapsed,
        lock: b.locked,
        list_view: matches!(b.view_mode, ViewMode::List),
        sel_tab_id: 0,
        sort_type: match b.sort_kind {
            SortKind::Size => 1,
            SortKind::ItemType => 2,
            SortKind::ModifiedTime => 3,
            SortKind::OpenCount => 4,
            SortKind::Name => 0,
        },
        sort_upper: b.sort_asc,
        icon_size_cx: b.icon_size.pixel_size(),
        icon_size_cy: b.icon_size.pixel_size(),
        color,
        box_alpha,
        corner,
        show_caption,
        only_icon,
        lnk_arrow,
        bk_image,
        apps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_sizes_keep_pixel_dimensions_and_round_trip() {
        for px in [16, 24, 32, 36, 48, 64, 122, 256] {
            let size = map_icon_size(px);
            let json = serde_json::to_string(&size).unwrap();
            let decoded: IconSize = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded.pixel_size(), px);
            assert!(decoded.cell_size().0 > px);
        }
        assert_eq!(map_icon_size(0).pixel_size(), 48);
        assert_eq!(map_icon_size(i32::MAX).pixel_size(), 256);
    }

    #[test]
    fn blowfish_decrypt_and_parse_sample_coodesker_layout() {
        let bf = Blowfish::new(COODESKER_CACHE_KEY);
        let sample = br#"{"fence":[{"category":{"id":1,"category_type":3,"pos_left":0,"pos_top":0,"pos_right":2560,"pos_bottom":1440},"folders":[{"category":{"id":60000002,"category_type":1,"name":"\u5de5\u7a0b","pos_left":289,"pos_top":1126,"pos_right":1554,"pos_bottom":1353,"expand":true,"lock":true,"color":4294967295,"boxAlpha":4294967295,"corner":4294967295,"showCaption":4294967295,"onlyIcon":4294967295,"lnkArrow":4294967295,"apps":[{"file_path":"C:\\Users\\Administrator\\Desktop\\TGame.lnk","name":"TGame","position":0}]},"folders":[]},{"category":{"id":1000,"category_type":4,"name":"\u7ec4\u5408\u76d2\u5b50","pos_left":1566,"pos_top":10,"pos_right":2553,"pos_bottom":1353,"sel_tab_id":1006,"expand":true,"lock":false,"color":4294967295,"boxAlpha":4294967295,"corner":4294967295,"showCaption":4294967295,"onlyIcon":4294967295,"lnkArrow":4294967295},"folders":[{"category":{"id":1003,"category_type":1,"name":"\u6587\u6863","category_tag":"__catg_document_","apps":[]},"folders":[]},{"category":{"id":1006,"category_type":1,"name":"\u5176\u5b83","category_tag":"__catg_other_","apps":[]},"folders":[]}]}]}]}"#;

        // Pad with zeros to 8-byte boundary and encrypt using Blowfish LE ECB
        let mut padded = sample.to_vec();
        while !padded.len().is_multiple_of(8) {
            padded.push(0);
        }
        let mut encrypted = Vec::with_capacity(padded.len());
        for chunk in padded.as_chunks::<8>().0 {
            let xl = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let xr = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let (el, er) = bf.encrypt_block(xl, xr);
            encrypted.extend_from_slice(&el.to_le_bytes());
            encrypted.extend_from_slice(&er.to_le_bytes());
        }

        let temp = std::env::temp_dir().join(format!("rc_bf_test_{}.backup", std::process::id()));
        fs::write(&temp, &encrypted).unwrap();

        let mut cfg = AppConfig::default();
        let count = import_coodesker_backup_file(&temp, &mut cfg).unwrap();
        let _ = fs::remove_file(&temp);

        assert_eq!(count, 2);
        assert_eq!(cfg.boxes[0].title(), "工程");
        assert!(cfg.boxes[0].locked);
        assert_eq!(cfg.boxes[0].x, 289);
        assert_eq!(cfg.boxes[0].y, 1126);
        assert_eq!(cfg.boxes[0].width, 1554 - 289);
        assert_eq!(cfg.boxes[0].height, 1353 - 1126);

        assert_eq!(cfg.boxes[1].tabs.len(), 2);
        assert_eq!(cfg.boxes[1].active_tab, 1);
        assert_eq!(cfg.boxes[1].title(), "其它");
    }

    #[test]
    fn spec_test_vectors_tc01_through_tc04_and_backup_key_roundtrip() {
        let bf = Blowfish::try_new(COODESKER_CACHE_KEY).unwrap();

        // TC-01: exact 8-byte block, no padding
        let tc01 = bf.encrypt_le_ecb(br#"{"ok":1}"#);
        assert_eq!(tc01, [0x23, 0x84, 0x3f, 0xa2, 0x7f, 0x98, 0x24, 0x30]);
        assert_eq!(bf.decrypt_le_ecb(&tc01), br#"{"ok":1}"#);

        // TC-02: 7-byte block padded with 1 zero byte
        let tc02 = bf.encrypt_le_ecb(br#"{"a":1}"#);
        assert_eq!(tc02, [0x70, 0x7f, 0x0c, 0x2d, 0x6c, 0x8a, 0x10, 0x41]);
        assert_eq!(bf.decrypt_le_ecb(&tc02), b"{\"a\":1}\0");
        assert_eq!(decrypt_coodesker_blob(&tc02).unwrap(), r#"{"a":1}"#);

        // TC-03: 12-byte multi-block JSON padded to 16 bytes
        let tc03 = bf.encrypt_le_ecb(br#"{"fence":[]}"#);
        assert_eq!(
            tc03,
            [
                0x90, 0xeb, 0x36, 0x51, 0xbf, 0x30, 0xf7, 0x64, 0x97, 0xb2, 0x2f, 0x78, 0x31, 0x5f,
                0xbc, 0x4c
            ]
        );
        assert_eq!(decrypt_coodesker_blob(&tc03).unwrap(), r#"{"fence":[]}"#);

        // TC-04: GetOutputLength & empty/null key edge cases
        assert_eq!(blowfish_get_output_length(0), 0);
        assert_eq!(blowfish_get_output_length(1), 8);
        assert_eq!(blowfish_get_output_length(8), 8);
        assert_eq!(blowfish_get_output_length(9), 16);
        assert!(bf.encrypt_le_ecb(b"").is_empty());
        assert!(bf.decrypt_le_ecb(b"").is_empty());
        assert!(Blowfish::try_new(b"").is_err());
        assert!(decrypt_coodesker_blob(b"").is_err());
        assert!(read_and_decrypt_coodesker_file(Path::new(""), None).is_err());

        // Manual export backup key ("ShellExecute") & plaintext NULL-key fallback
        let mut cfg = AppConfig::default();
        cfg.seed_default_boxes(1920, 1080);
        let temp_dir =
            std::env::temp_dir().join(format!("rc_export_nested_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        let nested_file = temp_dir.join("sub").join("desk.backup");
        let written = export_coodesker_backup_file(&cfg, &nested_file, true, 1920, 1080).unwrap();
        assert_eq!(written % 8, 0);

        let mut restored = AppConfig::default();
        let count = import_coodesker_backup_file(&nested_file, &mut restored).unwrap();
        assert_eq!(count, cfg.boxes.len());

        let plain_file = temp_dir.join("plain.backup");
        encrypt_and_write_coodesker_file(&plain_file, r#"{"fence":[]}"#, None).unwrap();
        assert_eq!(
            read_and_decrypt_coodesker_file(&plain_file, None).unwrap(),
            r#"{"fence":[]}"#
        );
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
