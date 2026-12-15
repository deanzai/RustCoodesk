use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::desktop::shell::{public_desktop_dir, user_desktop_dir};
use crate::logging;

/// Where a stowed cabinet item originated from so it can always be restored cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CabinetScope {
    User,
    Public,
}

/// Desktop roots and the legacy storage directories used only during migration.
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
    let layout = CabinetLayout::live();
    let desktop = layout.public_desktop.ok_or("公共桌面不可用")?;
    let mut moved = 0;
    for pair in &manifest.moves {
        if pair.src.parent() != Some(&layout.cabinet_public) || pair.dst.parent() != Some(&desktop)
        {
            return Err("仅允许将旧版公共收纳项归还到公共桌面".into());
        }
        // A competing file creation must never be overwritten by the helper.
        if unsafe {
            windows::Win32::Storage::FileSystem::MoveFileW(
                &HSTRING::from(pair.src.as_os_str()),
                &HSTRING::from(pair.dst.as_os_str()),
            )
        }
        .is_ok()
        {
            moved += 1;
        }
    }
    Ok(moved)
}

/// Launches a one-shot UAC-elevated helper instance of the current executable to perform protected moves.
pub(crate) fn run_elevated_move_batch(owner_hwnd: HWND, pairs: &[MovePair]) -> bool {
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

// Keep the portable launcher and its containing folder usable after organization.
pub(crate) fn protects_launcher(src: &Path, exe: Option<&Path>) -> bool {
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
