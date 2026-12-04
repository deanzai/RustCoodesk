use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Local};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, MAX_PATH, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{
    BHID_ThumbnailHandler, FOLDERID_Desktop, FOLDERID_PublicDesktop, IShellItemImageFactory,
    SHBrowseForFolderW, SHCreateItemFromParsingName, SHFileOperationW, SHGetFileInfoW,
    SHGetKnownFolderPath, SHGetPathFromIDListW, ShellExecuteExW, ShellExecuteW, BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS, BROWSEINFOW, FOF_ALLOWUNDO, FO_DELETE, KNOWN_FOLDER_FLAG,
    SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, SHFILEINFOW, SHFILEOPSTRUCTW, SHGFI_DISPLAYNAME,
    SHGFI_ICON, SHGFI_LARGEICON, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL,
};

use crate::rules::DesktopItem;

/// RAII wrapper for `CoTaskMemFree` pointers returned by Windows Shell APIs.
struct CoTaskMemStr(PWSTR);

impl Drop for CoTaskMemStr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Allocated by Windows Shell via CoTaskMemAlloc.
            unsafe { CoTaskMemFree(Some(self.0 .0.cast())) };
        }
    }
}

/// Pure in-memory premultiplied BGRA icon image (no GDI/USER handle leaks).
#[derive(Debug, Clone)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra_premul: Vec<u8>,
}

pub struct IconCache {
    cache: HashMap<(PathBuf, i32), Arc<IconBitmap>>,
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new()
    }
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.cache.clear();
    }

    pub fn get_or_load(&mut self, path: &Path, size: i32, is_dir: bool) -> Option<Arc<IconBitmap>> {
        let key = (path.to_path_buf(), size);
        if let Some(existing) = self.cache.get(&key) {
            return Some(Arc::clone(existing));
        }
        let loaded = extract_icon_bitmap(path, size, is_dir).map(Arc::new);
        if let Some(ref bmp) = loaded {
            self.cache.insert(key, Arc::clone(bmp));
        }
        loaded
    }
}

pub fn user_desktop_dir() -> Option<PathBuf> {
    known_folder_path(&FOLDERID_Desktop)
}

pub fn public_desktop_dir() -> Option<PathBuf> {
    known_folder_path(&FOLDERID_PublicDesktop)
}

fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: Standard SHGetKnownFolderPath call freed via CoTaskMemStr RAII guard.
    unsafe {
        let raw = SHGetKnownFolderPath(folder_id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let guard = CoTaskMemStr(raw);
        let s = guard.0.to_string().ok()?;
        Some(PathBuf::from(s))
    }
}

pub fn enumerate_desktop_items(include_public: bool) -> Vec<DesktopItem> {
    let mut items = Vec::new();
    let mut seen_names = std::collections::HashSet::new();

    if let Some(user_dir) = user_desktop_dir() {
        for it in read_dir_items(&user_dir, false) {
            seen_names.insert(it.name.to_lowercase());
            items.push(it);
        }
    }
    if include_public {
        if let Some(pub_dir) = public_desktop_dir() {
            for it in read_dir_items(&pub_dir, false) {
                if seen_names.insert(it.name.to_lowercase()) {
                    items.push(it);
                }
            }
        }
    }
    items
}

pub fn enumerate_folder_items(dir: &Path, include_parent_entry: bool) -> Vec<DesktopItem> {
    read_dir_items(dir, include_parent_entry)
}

pub(crate) fn read_dir_items(dir: &Path, include_parent_entry: bool) -> Vec<DesktopItem> {
    let mut items = Vec::new();
    if include_parent_entry {
        items.push(DesktopItem {
            name: "..".to_string(),
            display_name: ".. (返回上级)".to_string(),
            path: dir.parent().unwrap_or(dir).to_path_buf(),
            is_dir: true,
            is_hidden: false,
            is_shortcut: false,
            is_virtual: true,
            size: 0,
            modified: None,
            item_type: "上级目录".to_string(),
        });
    }

    let Ok(rd) = fs::read_dir(dir) else {
        return items;
    };

    for entry in rd.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().to_string();
        if file_name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        let is_hidden = is_path_hidden(&meta);
        let lower = file_name.to_ascii_lowercase();
        let is_shortcut = !is_dir && (lower.ends_with(".lnk") || lower.ends_with(".url"));
        let modified = meta.modified().ok().map(DateTime::<Local>::from);

        let display_name = if is_shortcut {
            Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&file_name)
                .to_string()
        } else {
            file_name.clone()
        };

        let item_type = query_shell_type_name(&path, is_dir);

        items.push(DesktopItem {
            name: file_name,
            display_name,
            path,
            is_dir,
            is_hidden,
            is_shortcut,
            is_virtual: false,
            size: if is_dir { 0 } else { meta.len() },
            modified,
            item_type,
        });
    }
    items
}

fn is_path_hidden(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    let attrs = meta.file_attributes();
    (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0
}

fn query_shell_type_name(path: &Path, is_dir: bool) -> String {
    let wpath = HSTRING::from(path.as_os_str());
    let mut info = SHFILEINFOW::default();
    let attrs = if is_dir { 0x10 } else { 0x80 };
    // SAFETY: `SHFILEINFOW` is zero-initialized and sized properly.
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wpath.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        )
    };
    if res != 0 {
        let len = info
            .szTypeName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szTypeName.len());
        let s = String::from_utf16_lossy(&info.szTypeName[..len]);
        if !s.is_empty() {
            return s;
        }
    }
    if is_dir {
        "文件夹".to_string()
    } else {
        "文件".to_string()
    }
}

pub fn query_shell_display_name(path: &Path) -> Option<String> {
    let wpath = HSTRING::from(path.as_os_str());
    let mut info = SHFILEINFOW::default();
    // SAFETY: Valid SHGetFileInfoW query.
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wpath.as_ptr()),
            Default::default(),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        )
    };
    if res == 0 {
        return None;
    }
    let len = info
        .szDisplayName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDisplayName.len());
    Some(String::from_utf16_lossy(&info.szDisplayName[..len]))
}

/// Extracts an icon via `IShellItemImageFactory` (crisp high-DPI) and falls back to `SHGetFileInfoW`,
/// converting immediately to an owned in-memory premultiplied BGRA buffer.
pub fn extract_icon_bitmap(path: &Path, size: i32, is_dir: bool) -> Option<IconBitmap> {
    let size = size.clamp(16, 128);
    if let Some(bmp) = extract_via_image_factory(path, size) {
        return Some(bmp);
    }
    extract_via_shgetfileinfo(path, is_dir)
}

fn extract_via_image_factory(path: &Path, size: i32) -> Option<IconBitmap> {
    let wpath = HSTRING::from(path.as_os_str());
    // SAFETY: STA COM initialized on UI thread; HBITMAP is always destroyed before returning.
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wpath.as_ptr()), None).ok()?;
        let _ = BHID_ThumbnailHandler; // keep reference check unused
        let hbm = factory
            .GetImage(
                SIZE { cx: size, cy: size },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let res = hbitmap_to_bgra(hbm);
        let _ = DeleteObject(hbm);
        res
    }
}

fn extract_via_shgetfileinfo(path: &Path, is_dir: bool) -> Option<IconBitmap> {
    let wpath = HSTRING::from(path.as_os_str());
    let mut info = SHFILEINFOW::default();
    let attrs = if is_dir { 0x10 } else { 0x80 };
    // SAFETY: HICON returned by SHGetFileInfoW is destroyed immediately after conversion.
    unsafe {
        let res = SHGetFileInfoW(
            PCWSTR(wpath.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if res == 0 || info.hIcon.0.is_null() {
            return None;
        }
        let bmp = hicon_to_bgra(info.hIcon);
        let _ = DestroyIcon(info.hIcon);
        bmp
    }
}

unsafe fn hicon_to_bgra(hicon: HICON) -> Option<IconBitmap> {
    let mut icon_info = ICONINFO::default();
    // SAFETY: `GetIconInfo` populates valid bitmaps owned by caller; both are deleted before return.
    unsafe {
        if GetIconInfo(hicon, &mut icon_info).is_err() {
            return None;
        }
        let res = if !icon_info.hbmColor.0.is_null() {
            hbitmap_to_bgra(icon_info.hbmColor)
        } else {
            None
        };
        if !icon_info.hbmColor.0.is_null() {
            let _ = DeleteObject(icon_info.hbmColor);
        }
        if !icon_info.hbmMask.0.is_null() {
            let _ = DeleteObject(icon_info.hbmMask);
        }
        res
    }
}

unsafe fn hbitmap_to_bgra(hbm: HBITMAP) -> Option<IconBitmap> {
    if hbm.0.is_null() {
        return None;
    }
    // SAFETY: Standard GDI GetObjectW / GetDIBits sequence with guaranteed DC cleanup.
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(
            hbm,
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        ) == 0
        {
            return None;
        }
        let w = bm.bmWidth;
        let h = bm.bmHeight.abs();
        if w <= 0 || h <= 0 {
            return None;
        }

        let hdc = CreateCompatibleDC(None);
        if hdc.0.is_null() {
            return None;
        }

        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h; // top-down
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;

        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            hdc,
            hbm,
            0,
            h as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(hdc);
        if lines == 0 {
            return None;
        }

        // Ensure premultiplied alpha for AlphaBlend / GDI+ PixelFormat32bppPARGB
        let mut has_any_alpha = false;
        for px in pixels.as_chunks::<4>().0 {
            if px[3] != 0 {
                has_any_alpha = true;
                break;
            }
        }
        if !has_any_alpha {
            // Legacy non-alpha bitmap: mark non-black or all pixels opaque
            for px in pixels.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        } else {
            for px in pixels.as_chunks_mut::<4>().0 {
                let a = px[3] as u32;
                if a < 255 {
                    px[0] = ((px[0] as u32 * a) / 255) as u8;
                    px[1] = ((px[1] as u32 * a) / 255) as u8;
                    px[2] = ((px[2] as u32 * a) / 255) as u8;
                }
            }
        }

        Some(IconBitmap {
            width: w as u32,
            height: h as u32,
            bgra_premul: pixels,
        })
    }
}

pub fn open_item(hwnd: HWND, path: &Path) {
    let wpath = HSTRING::from(path.as_os_str());
    // SAFETY: Standard ShellExecuteW launch.
    unsafe {
        ShellExecuteW(
            hwnd,
            w!("open"),
            PCWSTR(wpath.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_item_as_admin(hwnd: HWND, path: &Path) {
    let wpath = HSTRING::from(path.as_os_str());
    // SAFETY: Standard ShellExecuteW runas verb.
    unsafe {
        ShellExecuteW(
            hwnd,
            w!("runas"),
            PCWSTR(wpath.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_properties(hwnd: HWND, path: &Path) {
    let wpath = HSTRING::from(path.as_os_str());
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd,
        lpVerb: w!("properties"),
        lpFile: PCWSTR(wpath.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: All pointers remain valid through the synchronous `ShellExecuteExW` call.
    unsafe {
        let _ = ShellExecuteExW(&mut sei);
    }
}

pub fn open_in_explorer(hwnd: HWND, path: &Path) {
    let args = HSTRING::from(format!("/select,\"{}\"", path.display()));
    // SAFETY: Launches explorer.exe with `/select`.
    unsafe {
        ShellExecuteW(
            hwnd,
            w!("open"),
            w!("explorer.exe"),
            PCWSTR(args.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn delete_to_recycle_bin(hwnd: HWND, path: &Path) -> bool {
    let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    wide.push(0);
    wide.push(0); // double null-terminated
    let mut op = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: FOF_ALLOWUNDO.0 as u16,
        ..Default::default()
    };
    // SAFETY: `wide` is double null-terminated and lives across `SHFileOperationW`.
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

pub fn rename_item(old_path: &Path, new_name: &str) -> std::io::Result<PathBuf> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() || trimmed.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "文件名包含非法字符",
        ));
    }
    let parent = old_path
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "无父目录"))?;
    let dest = parent.join(trimmed);
    fs::rename(old_path, &dest)?;
    Ok(dest)
}

pub fn create_new_folder(dir: &Path) -> std::io::Result<PathBuf> {
    let base = "新建文件夹";
    let mut candidate = dir.join(base);
    let mut idx = 2usize;
    while candidate.exists() {
        candidate = dir.join(format!("{base} ({idx})"));
        idx += 1;
    }
    fs::create_dir(&candidate)?;
    Ok(candidate)
}

pub fn move_items_to_dir(paths: &[PathBuf], dest_dir: &Path) -> std::io::Result<usize> {
    if !dest_dir.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "目标目录不存在",
        ));
    }
    let mut moved = 0usize;
    for src in paths {
        if let Some(name) = src.file_name() {
            let target = dest_dir.join(name);
            if src != &target && !target.exists() && fs::rename(src, &target).is_ok() {
                moved += 1;
            }
        }
    }
    Ok(moved)
}

pub fn browse_for_folder(hwnd: HWND, title: &str) -> Option<PathBuf> {
    let wtitle = HSTRING::from(title);
    let bi = BROWSEINFOW {
        hwndOwner: hwnd,
        lpszTitle: PCWSTR(wtitle.as_ptr()),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        ..Default::default()
    };
    // SAFETY: Standard Shell folder browser dialog; PIDL freed via CoTaskMemFree.
    unsafe {
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        CoTaskMemFree(Some(pidl.cast()));
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

pub fn open_file_dialog(hwnd: HWND, title: &str, filter_pairs: &[(&str, &str)]) -> Option<PathBuf> {
    let mut filter_w: Vec<u16> = Vec::new();
    for (desc, pat) in filter_pairs {
        filter_w.extend(desc.encode_utf16());
        filter_w.push(0);
        filter_w.extend(pat.encode_utf16());
        filter_w.push(0);
    }
    filter_w.push(0);

    let mut file_buf = vec![0u16; 1024];
    let wtitle = HSTRING::from(title);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter_w.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(wtitle.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    // SAFETY: `file_buf`, `filter_w`, and `wtitle` remain alive for `GetOpenFileNameW`.
    unsafe {
        if GetOpenFileNameW(&mut ofn).as_bool() {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
        } else {
            None
        }
    }
}

pub fn save_file_dialog(
    hwnd: HWND,
    title: &str,
    default_name: &str,
    filter_pairs: &[(&str, &str)],
) -> Option<PathBuf> {
    let mut filter_w: Vec<u16> = Vec::new();
    for (desc, pat) in filter_pairs {
        filter_w.extend(desc.encode_utf16());
        filter_w.push(0);
        filter_w.extend(pat.encode_utf16());
        filter_w.push(0);
    }
    filter_w.push(0);

    let mut file_buf = vec![0u16; 1024];
    for (i, ch) in default_name.encode_utf16().take(1020).enumerate() {
        file_buf[i] = ch;
    }
    let wtitle = HSTRING::from(title);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter_w.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(wtitle.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    // SAFETY: All buffers live through `GetSaveFileNameW`.
    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let len = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
        } else {
            None
        }
    }
}
