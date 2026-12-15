use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::desktop::shell::{public_desktop_dir, read_dir_items, user_desktop_dir};
use crate::logging;
use crate::rules::DesktopItem;

/// Where a stowed cabinet item originated from so it can always be restored cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CabinetScope {
    User,
    Public,
}

/// Physical directories participating in per-icon cabinet separation.
#[derive(Debug, Clone)]
pub struct CabinetLayout {
    pub user_desktop: Option<PathBuf>,
    pub public_desktop: Option<PathBuf>,
    pub cabinet_user: PathBuf,
    pub cabinet_public: PathBuf,
}

impl CabinetLayout {
    /// Resolves the live Windows user/public desktop and `%LOCALAPPDATA%\RustCoodesk\Cabinet` paths.
    pub fn live() -> Self {
        let root = cabinet_root_dir();
        Self {
            user_desktop: user_desktop_dir(),
            public_desktop: public_desktop_dir(),
            cabinet_user: root.join("User"),
            cabinet_public: root.join("Public"),
        }
    }

    pub fn ensure_cabinet_dirs(&self) {
        let _ = fs::create_dir_all(&self.cabinet_user);
        let _ = fs::create_dir_all(&self.cabinet_public);
    }

    pub fn cabinet_dir_for(&self, scope: CabinetScope) -> &Path {
        match scope {
            CabinetScope::User => &self.cabinet_user,
            CabinetScope::Public => &self.cabinet_public,
        }
    }

    pub fn desktop_dir_for(&self, scope: CabinetScope) -> Option<&PathBuf> {
        match scope {
            CabinetScope::User => self.user_desktop.as_ref(),
            CabinetScope::Public => self.public_desktop.as_ref(),
        }
    }
}

/// Root directory for hidden stowed items (`%LOCALAPPDATA%\RustCoodesk\Cabinet`).
pub fn cabinet_root_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("RustCoodesk").join("Cabinet")
    } else {
        logging::app_data_dir().join("Cabinet")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MovePair {
    pub src: PathBuf,
    pub dst: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ElevatedMoveManifest {
    pub moves: Vec<MovePair>,
}

/// Executes a serialized batch of file/folder moves (invoked inside an elevated child process).
pub fn execute_move_manifest_file(manifest_path: &Path) -> Result<usize, String> {
    let raw = fs::read_to_string(manifest_path).map_err(|e| format!("读取迁移清单失败: {e}"))?;
    let manifest: ElevatedMoveManifest =
        serde_json::from_str(&raw).map_err(|e| format!("解析迁移清单失败: {e}"))?;
    let mut moved = 0usize;
    for pair in &manifest.moves {
        if !pair.src.exists() {
            continue;
        }
        let target = if pair.dst.exists() {
            let parent = pair.dst.parent().unwrap_or_else(|| Path::new("."));
            let name = pair
                .dst
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("item");
            unique_dest_path(parent, name)
        } else {
            pair.dst.clone()
        };
        if let Err(e) = move_entry_safe(&pair.src, &target) {
            crate::log_warn!(
                "Elevated move failed {} -> {}: {e}",
                pair.src.display(),
                target.display()
            );
        } else {
            moved += 1;
        }
    }
    Ok(moved)
}

/// Generates a non-colliding destination path inside `dir` (e.g., `foo (2).txt`) to avoid silent overwrites.
pub fn unique_dest_path(dir: &Path, file_name: &str) -> PathBuf {
    let direct = dir.join(file_name);
    if !direct.exists() {
        return direct;
    }
    let p = Path::new(file_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(file_name);
    let ext = p.extension().and_then(|s| s.to_str());
    for idx in 2..10_000 {
        let candidate_name = match ext {
            Some(e) if !file_name.starts_with('.') => format!("{stem} ({idx}).{e}"),
            _ => format!("{file_name} ({idx})"),
        };
        let cand = dir.join(candidate_name);
        if !cand.exists() {
            return cand;
        }
    }
    direct
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let child_src = entry.path();
        let child_dst = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_recursive(&child_src, &child_dst)?;
        } else {
            fs::copy(&child_src, &child_dst)?;
        }
    }
    Ok(())
}

/// Moves a file or directory across directories (atomic `rename` when possible; cross-volume fallback
/// copies then deletes `src`, rolling back `dst` if deleting `src` fails so duplicates never remain).
pub fn move_entry_safe(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src == dst {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) => {
            // Only fall back to copy+delete on cross-device errors (ERROR_NOT_SAME_DEVICE = 17).
            let is_cross_device =
                err.kind() == std::io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(17);
            if !is_cross_device {
                return Err(err);
            }
            if src.is_dir() {
                if let Err(e) = copy_dir_recursive(src, dst) {
                    let _ = fs::remove_dir_all(dst);
                    return Err(e);
                }
                if let Err(e) = fs::remove_dir_all(src) {
                    let _ = fs::remove_dir_all(dst);
                    return Err(e);
                }
            } else {
                fs::copy(src, dst)?;
                if let Err(e) = fs::remove_file(src) {
                    let _ = fs::remove_file(dst);
                    return Err(e);
                }
            }
            Ok(())
        }
    }
}

/// Launches a one-shot UAC-elevated helper instance of the current executable to perform protected moves.
fn run_elevated_move_batch(owner_hwnd: HWND, pairs: &[MovePair]) -> bool {
    if pairs.is_empty() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let tmp_dir = std::env::temp_dir();
    let manifest_path = tmp_dir.join(format!(
        "rust-coodesk-elevated-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    let manifest = ElevatedMoveManifest {
        moves: pairs
            .iter()
            .map(|p| MovePair {
                src: p.src.clone(),
                dst: p.dst.clone(),
            })
            .collect(),
    };
    let Ok(json) = serde_json::to_string(&manifest) else {
        return false;
    };
    if fs::write(&manifest_path, json).is_err() {
        return false;
    }

    let w_exe = HSTRING::from(exe.as_os_str());
    let w_args = HSTRING::from(format!("--elevated-move \"{}\"", manifest_path.display()));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: owner_hwnd,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(w_exe.as_ptr()),
        lpParameters: PCWSTR(w_args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    // SAFETY: `w_exe`, `w_args`, and `lpVerb` remain valid across synchronous launch & wait.
    let ok = unsafe {
        if ShellExecuteExW(&mut sei).is_ok() {
            if !sei.hProcess.is_invalid() && !sei.hProcess.0.is_null() {
                let _ = WaitForSingleObject(sei.hProcess, INFINITE);
                let _ = CloseHandle(sei.hProcess);
            }
            true
        } else {
            false
        }
    };
    let _ = fs::remove_file(&manifest_path);
    ok
}

/// Snapshot of items across native desktop directories and stowed cabinet directories.
pub struct DesktopAndCabinetSnapshot {
    /// Items currently sitting on the visible native desktop (candidates for organizer classification).
    pub on_desktop: Vec<(DesktopItem, CabinetScope)>,
    /// Items currently stored inside `%LOCALAPPDATA%\RustCoodesk\Cabinet`.
    pub in_cabinet: Vec<(DesktopItem, CabinetScope)>,
    /// Merged map (`lowercase name -> DesktopItem`) prioritizing items in cabinet when present.
    pub merged_by_name: HashMap<String, DesktopItem>,
}

/// Enumerates both the physical desktop and the cabinet directories.
pub fn scan_desktop_and_cabinet(layout: &CabinetLayout) -> DesktopAndCabinetSnapshot {
    let mut on_desktop = Vec::new();
    let mut seen_desktop = HashSet::new();
    if let Some(ref ud) = layout.user_desktop {
        for it in read_dir_items(ud, false) {
            seen_desktop.insert(it.name.to_ascii_lowercase());
            on_desktop.push((it, CabinetScope::User));
        }
    }
    if let Some(ref pd) = layout.public_desktop {
        for it in read_dir_items(pd, false) {
            if seen_desktop.insert(it.name.to_ascii_lowercase()) {
                on_desktop.push((it, CabinetScope::Public));
            }
        }
    }

    let mut in_cabinet = Vec::new();
    let mut seen_cabinet = HashSet::new();
    for (dir, scope) in [
        (&layout.cabinet_user, CabinetScope::User),
        (&layout.cabinet_public, CabinetScope::Public),
    ] {
        for it in read_dir_items(dir, false) {
            if seen_cabinet.insert(it.name.to_ascii_lowercase()) {
                in_cabinet.push((it, scope));
            }
        }
    }

    let mut merged_by_name: HashMap<String, DesktopItem> = HashMap::new();
    for (it, _) in &on_desktop {
        merged_by_name
            .entry(it.name.to_ascii_lowercase())
            .or_insert_with(|| it.clone());
    }
    for (it, _) in &in_cabinet {
        merged_by_name.insert(it.name.to_ascii_lowercase(), it.clone());
    }

    DesktopAndCabinetSnapshot {
        on_desktop,
        in_cabinet,
        merged_by_name,
    }
}

fn is_shortcut(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

const SCOPES: [CabinetScope; 2] = [CabinetScope::User, CabinetScope::Public];

// One shortcut in the box can represent two independent files on disk.
fn cabinet_matches<'a>(
    layout: &'a CabinetLayout,
    name: &'a str,
) -> impl Iterator<Item = (PathBuf, CabinetScope)> + 'a {
    SCOPES
        .into_iter()
        .filter_map(move |scope| {
            find_case_insensitive_child(layout.cabinet_dir_for(scope), name).map(|p| (p, scope))
        })
        .take(if is_shortcut(name) { 2 } else { 1 })
}

fn find_case_insensitive_child(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let direct = dir.join(target_name);
    if direct.exists() {
        return Some(direct);
    }
    let rd = fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().eq_ignore_ascii_case(target_name) {
            return Some(entry.path());
        }
    }
    None
}

// Keep the portable launcher and its containing folder usable after organization.
fn protects_launcher(src: &Path, exe: Option<&Path>) -> bool {
    if src
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("rust-coodesk.exe"))
    {
        return true;
    }
    let Some(exe) = exe else { return false };
    if exe.starts_with(src) {
        return true;
    }
    if !src.is_dir()
        && !src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    matches!((src.canonicalize(), exe.canonicalize()), (Ok(path), Ok(app)) if app.starts_with(&path))
}

/// Ensures every item in `names` is physically moved from desktop into the hidden cabinet directory.
/// Public desktop items needing elevation are batched into a single UAC prompt when `allow_uac` is true.
/// Returns the lowercase filenames that actually reside in the cabinet after the operation.
pub fn ensure_items_in_cabinet(
    owner_hwnd: HWND,
    layout: &CabinetLayout,
    names: &[String],
    allow_uac: bool,
) -> HashSet<String> {
    layout.ensure_cabinet_dirs();
    let mut ready: HashSet<String> = HashSet::new();
    let mut elevated_jobs: Vec<(String, MovePair)> = Vec::new();
    let mut seen_req: HashSet<String> = HashSet::new();
    let exe = std::env::current_exe().ok();

    for raw_name in names {
        let key = raw_name.to_ascii_lowercase();
        if !seen_req.insert(key.clone()) {
            continue;
        }
        let shortcut = is_shortcut(raw_name);
        if !shortcut && cabinet_matches(layout, raw_name).next().is_some() {
            ready.insert(key);
            continue;
        }
        for scope in SCOPES {
            let dst_dir = layout.cabinet_dir_for(scope);
            if shortcut && find_case_insensitive_child(dst_dir, raw_name).is_some() {
                ready.insert(key.clone());
                continue;
            }
            let Some(src) = layout
                .desktop_dir_for(scope)
                .and_then(|dir| find_case_insensitive_child(dir, raw_name))
            else {
                continue;
            };
            if protects_launcher(&src, exe.as_deref()) {
                continue;
            }
            let actual_name = src
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(raw_name.as_str())
                .to_string();
            let dst = unique_dest_path(dst_dir, &actual_name);

            match move_entry_safe(&src, &dst) {
                Ok(()) => {
                    ready.insert(key.clone());
                }
                Err(e) => {
                    if scope == CabinetScope::Public
                        && e.kind() == std::io::ErrorKind::PermissionDenied
                        && allow_uac
                    {
                        elevated_jobs.push((key.clone(), MovePair { src, dst }));
                    } else {
                        crate::log_warn!(
                            "Skip stowing '{}' ({:?}) into cabinet: {e}",
                            src.display(),
                            scope
                        );
                    }
                }
            }
            if !shortcut {
                break;
            }
        }
    }

    if !elevated_jobs.is_empty() && allow_uac {
        let pairs: Vec<MovePair> = elevated_jobs
            .iter()
            .map(|(_, p)| MovePair {
                src: p.src.clone(),
                dst: p.dst.clone(),
            })
            .collect();
        let _ = run_elevated_move_batch(owner_hwnd, &pairs);
        for (key, pair) in elevated_jobs {
            if pair.dst.exists() && !pair.src.exists() {
                ready.insert(key);
            }
        }
    }

    ready
}

/// Stows an arbitrary file path (from desktop or external folder drop) into `Cabinet\User` or `Cabinet\Public`.
/// Returns the stowed filename (`Some(name)`) on success, or `None` if move failed or UAC was declined.
pub fn stow_dropped_path_to_cabinet(
    owner_hwnd: HWND,
    layout: &CabinetLayout,
    src: &Path,
    allow_uac: bool,
) -> Option<String> {
    if !src.exists() || protects_launcher(src, std::env::current_exe().ok().as_deref()) {
        return None;
    }
    layout.ensure_cabinet_dirs();

    // If already inside cabinet, keep its filename without moving again
    if src.parent() == Some(layout.cabinet_user.as_path())
        || src.parent() == Some(layout.cabinet_public.as_path())
    {
        return src
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
    }

    let is_public = layout
        .public_desktop
        .as_ref()
        .is_some_and(|pd| src.parent() == Some(pd.as_path()));
    let scope = if is_public {
        CabinetScope::Public
    } else {
        CabinetScope::User
    };
    let name = src.file_name()?.to_str()?.to_string();
    if is_shortcut(&name)
        && src.parent() == layout.desktop_dir_for(scope).map(PathBuf::as_path)
        && find_case_insensitive_child(layout.cabinet_dir_for(scope), &name).is_none()
    {
        ensure_items_in_cabinet(owner_hwnd, layout, std::slice::from_ref(&name), allow_uac);
        return (!src.exists() && layout.cabinet_dir_for(scope).join(&name).exists())
            .then_some(name);
    }
    let dst = unique_dest_path(layout.cabinet_dir_for(scope), &name);

    match move_entry_safe(src, &dst) {
        Ok(()) => dst
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string()),
        Err(e)
            if scope == CabinetScope::Public
                && e.kind() == std::io::ErrorKind::PermissionDenied
                && allow_uac =>
        {
            let pair = MovePair {
                src: src.to_path_buf(),
                dst: dst.clone(),
            };
            let _ = run_elevated_move_batch(owner_hwnd, &[pair]);
            if dst.exists() && !src.exists() {
                dst.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
            } else {
                None
            }
        }
        Err(e) => {
            crate::log_warn!("Failed to stow dropped path {}: {e}", src.display());
            None
        }
    }
}

/// Moves specific stowed items (or ALL cabinet items when `names` is `None`) back onto their original desktop.
/// Returns the lowercase filenames that were moved out of cabinet (or are no longer in cabinet).
pub fn restore_cabinet_items_to_desktop(
    owner_hwnd: HWND,
    layout: &CabinetLayout,
    names: Option<&[String]>,
    allow_uac: bool,
) -> HashSet<String> {
    let mut restored: HashSet<String> = HashSet::new();
    let mut candidates: Vec<(PathBuf, CabinetScope)> = Vec::new();

    match names {
        Some(target_names) => {
            let mut seen = HashSet::new();
            for name in target_names {
                if seen.insert(name.to_ascii_lowercase()) {
                    candidates.extend(cabinet_matches(layout, name));
                }
            }
        }
        None => {
            for (dir, scope) in [
                (&layout.cabinet_user, CabinetScope::User),
                (&layout.cabinet_public, CabinetScope::Public),
            ] {
                if let Ok(rd) = fs::read_dir(dir) {
                    for entry in rd.flatten() {
                        candidates.push((entry.path(), scope));
                    }
                }
            }
        }
    }

    let mut elevated_jobs: Vec<(String, MovePair)> = Vec::new();
    for (src, scope) in candidates {
        let Some(fname) = src.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let key = fname.to_ascii_lowercase();
        let target_dir = layout
            .desktop_dir_for(scope)
            .or(layout.user_desktop.as_ref())
            .cloned();
        let Some(desktop_dir) = target_dir else {
            continue;
        };
        let dst = unique_dest_path(&desktop_dir, fname);
        match move_entry_safe(&src, &dst) {
            Ok(()) => {
                restored.insert(key);
            }
            Err(e) => {
                if scope == CabinetScope::Public
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && allow_uac
                {
                    elevated_jobs.push((key, MovePair { src, dst }));
                } else {
                    crate::log_warn!(
                        "Failed restoring '{}' to desktop ({:?}): {e}",
                        src.display(),
                        scope
                    );
                }
            }
        }
    }

    if !elevated_jobs.is_empty() && allow_uac {
        let pairs: Vec<MovePair> = elevated_jobs
            .iter()
            .map(|(_, p)| MovePair {
                src: p.src.clone(),
                dst: p.dst.clone(),
            })
            .collect();
        let _ = run_elevated_move_batch(owner_hwnd, &pairs);
        for (key, pair) in elevated_jobs {
            if pair.dst.exists() && !pair.src.exists() {
                restored.insert(key);
            }
        }
    }

    // A declined public move must not remove the remaining shortcut from its box.
    restored.retain(|name| !is_shortcut(name) || cabinet_matches(layout, name).next().is_none());
    restored
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_layout(tag: &str) -> (PathBuf, CabinetLayout) {
        let base = std::env::temp_dir().join(format!("rc_cab_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ud = base.join("UserDesktop");
        let pd = base.join("PublicDesktop");
        let cu = base.join("Cabinet/User");
        let cp = base.join("Cabinet/Public");
        fs::create_dir_all(&ud).unwrap();
        fs::create_dir_all(&pd).unwrap();
        fs::create_dir_all(&cu).unwrap();
        fs::create_dir_all(&cp).unwrap();
        let layout = CabinetLayout {
            user_desktop: Some(ud),
            public_desktop: Some(pd),
            cabinet_user: cu,
            cabinet_public: cp,
        };
        (base, layout)
    }

    #[test]
    fn same_name_shortcuts_round_trip_both_origins_as_one_box_item() {
        let (base, layout) = temp_layout("shortcut_pair");
        let names = ["双份.LNK".to_owned(), "双份.lnk".to_owned()];
        let user = layout.user_desktop.as_ref().unwrap().join(&names[0]);
        let public = layout.public_desktop.as_ref().unwrap().join(&names[0]);
        fs::write(&user, "personal").unwrap();
        fs::write(&public, "shared").unwrap();
        for targeted in [false, true] {
            for _ in 0..2 {
                let ready = ensure_items_in_cabinet(HWND::default(), &layout, &names, false);
                assert_eq!(ready, HashSet::from([names[1].clone()]));
                assert!(!user.exists() && !public.exists());
                let snap = scan_desktop_and_cabinet(&layout);
                assert_eq!(snap.in_cabinet.len(), 1);
                assert_eq!(snap.in_cabinet[0].1, CabinetScope::User);
            }
            let result = restore_cabinet_items_to_desktop(
                HWND::default(),
                &layout,
                targeted.then_some(names.as_slice()),
                false,
            );
            assert_eq!(result, HashSet::from([names[1].clone()]));
            assert_eq!(fs::read(&user).unwrap(), b"personal");
            assert_eq!(fs::read(&public).unwrap(), b"shared");
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn public_shortcut_drop_pairs_only_shortcuts() {
        let (base, layout) = temp_layout("shortcut_drop");
        let user = layout.user_desktop.as_ref().unwrap();
        let public = layout.public_desktop.as_ref().unwrap();
        for dir in [user, public] {
            fs::write(dir.join("app.lnk"), "shared target").unwrap();
            fs::write(dir.join("note.txt"), "ordinary").unwrap();
        }
        let added =
            stow_dropped_path_to_cabinet(HWND::default(), &layout, &public.join("app.lnk"), false);
        assert_eq!(added.as_deref(), Some("app.lnk"));
        assert!(layout.cabinet_user.join("app.lnk").exists());
        assert!(layout.cabinet_public.join("app.lnk").exists());
        ensure_items_in_cabinet(HWND::default(), &layout, &["note.txt".into()], false);
        assert!(layout.cabinet_user.join("note.txt").exists());
        assert!(public.join("note.txt").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn stow_missing_shortcut_half_without_overwriting_existing_files() {
        let (base, layout) = temp_layout("shortcut_partial");
        let names = ["app.lnk".to_owned()];
        let stored = layout.cabinet_user.join(&names[0]);
        let user = layout.user_desktop.as_ref().unwrap().join(&names[0]);
        let public = layout.public_desktop.as_ref().unwrap().join(&names[0]);
        fs::write(&stored, "old").unwrap();
        fs::write(&user, "new").unwrap();
        fs::write(&public, "shared").unwrap();
        ensure_items_in_cabinet(HWND::default(), &layout, &names, false);
        assert!(!public.exists());
        assert_eq!(fs::read(&stored).unwrap(), b"old");
        assert_eq!(fs::read(&user).unwrap(), b"new");
        restore_cabinet_items_to_desktop(HWND::default(), &layout, Some(&names), false);
        assert_eq!(fs::read(&user).unwrap(), b"new");
        assert_eq!(
            fs::read(user.with_file_name("app (2).lnk")).unwrap(),
            b"old"
        );
        assert_eq!(fs::read(&public).unwrap(), b"shared");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn launcher_stays_on_desktop_during_organization_and_drop() {
        let (base, layout) = temp_layout("launcher");
        let desktop = layout.user_desktop.as_ref().unwrap();
        let name = "Rust-CooDesk.EXE";
        let file = desktop.join(name);
        fs::write(&file, "portable").unwrap();
        fs::write(desktop.join("other.exe"), "other").unwrap();
        let ready = ensure_items_in_cabinet(
            HWND::default(),
            &layout,
            &[name.into(), "other.exe".into()],
            false,
        );
        assert_eq!(ready, HashSet::from(["other.exe".to_owned()]));
        assert!(stow_dropped_path_to_cabinet(HWND::default(), &layout, &file, false).is_none());
        assert_eq!(fs::read_to_string(file).unwrap(), "portable");
        let renamed = desktop.join("portable/app.exe");
        assert!(protects_launcher(&renamed, Some(&renamed)));
        assert!(protects_launcher(&desktop.join("portable"), Some(&renamed)));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn stow_and_restore_preserves_unboxed_c_on_desktop() {
        let (base, layout) = temp_layout("sep");
        let ud = layout.user_desktop.as_ref().unwrap();
        let pd = layout.public_desktop.as_ref().unwrap();

        fs::write(ud.join("A.txt"), "alpha").unwrap();
        fs::write(pd.join("B.lnk"), "beta").unwrap();
        fs::write(ud.join("C.png"), "gamma").unwrap();

        // Only A and B are stowed into boxes; C stays on native desktop.
        let ready = ensure_items_in_cabinet(
            HWND::default(),
            &layout,
            &["A.txt".to_string(), "B.lnk".to_string()],
            false,
        );
        assert!(ready.contains("a.txt"));
        assert!(ready.contains("b.lnk"));
        assert!(!ud.join("A.txt").exists());
        assert!(!pd.join("B.lnk").exists());
        assert!(ud.join("C.png").exists());
        assert!(layout.cabinet_user.join("A.txt").exists());
        assert!(layout.cabinet_public.join("B.lnk").exists());

        let snap = scan_desktop_and_cabinet(&layout);
        assert_eq!(snap.on_desktop.len(), 1);
        assert_eq!(snap.on_desktop[0].0.name, "C.png");
        assert_eq!(snap.in_cabinet.len(), 2);

        // Restore only A back to desktop; B stays stowed in Public cabinet.
        let restored = restore_cabinet_items_to_desktop(
            HWND::default(),
            &layout,
            Some(&["A.txt".to_string()]),
            false,
        );
        assert!(restored.contains("a.txt"));
        assert!(ud.join("A.txt").exists());
        assert!(!layout.cabinet_user.join("A.txt").exists());
        assert!(layout.cabinet_public.join("B.lnk").exists());

        // Restore all remaining items back to their original desktops.
        let all_restored = restore_cabinet_items_to_desktop(HWND::default(), &layout, None, false);
        assert!(all_restored.contains("b.lnk"));
        assert!(pd.join("B.lnk").exists());
        assert!(!layout.cabinet_public.join("B.lnk").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_never_overwrites_newly_created_desktop_duplicate() {
        let (base, layout) = temp_layout("dup");
        let ud = layout.user_desktop.as_ref().unwrap();
        fs::write(ud.join("Note.txt"), "old-boxed").unwrap();

        let ready =
            ensure_items_in_cabinet(HWND::default(), &layout, &["Note.txt".to_string()], false);
        assert!(ready.contains("note.txt"));

        // User creates a brand-new Note.txt directly on desktop while old one is stowed.
        fs::write(ud.join("Note.txt"), "new-desktop").unwrap();

        let restored = restore_cabinet_items_to_desktop(
            HWND::default(),
            &layout,
            Some(&["Note.txt".to_string()]),
            false,
        );
        assert!(restored.contains("note.txt"));
        assert_eq!(
            fs::read_to_string(ud.join("Note.txt")).unwrap(),
            "new-desktop"
        );
        assert_eq!(
            fs::read_to_string(ud.join("Note (2).txt")).unwrap(),
            "old-boxed"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
