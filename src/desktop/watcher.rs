use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION_ADDED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::config::CategoryRule;

pub const WM_APP_FS_CHANGED: u32 = WM_APP + 101;
pub const WM_APP_DOUBLE_CLICK_DESKTOP: u32 = WM_APP + 102;
pub const WM_APP_DOUBLE_ALT: u32 = WM_APP + 103;
pub const WM_APP_FOREGROUND_CHANGED: u32 = WM_APP + 104;
pub const WM_APP_REBUILD_BOXES: u32 = WM_APP + 105;
pub const WM_APP_DESKTOP_MOUSE: u32 = WM_APP + 106;

struct SendHandle(usize);

impl SendHandle {
    fn as_handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }
}

struct DirWatchWorker {
    stop_flag: Arc<AtomicBool>,
    stop_event: SendHandle,
    join: Option<JoinHandle<()>>,
}

impl Drop for DirWatchWorker {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        // SAFETY: Signaling event and joining worker thread cleanly.
        unsafe {
            let _ = SetEvent(self.stop_event.as_handle());
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        // SAFETY: Event handle owned by `DirWatchWorker`.
        unsafe {
            let _ = CloseHandle(self.stop_event.as_handle());
        }
    }
}

pub struct FolderWatcherPool {
    notify_hwnd_raw: usize,
    workers: Vec<DirWatchWorker>,
}

impl FolderWatcherPool {
    pub fn new(notify_hwnd: HWND) -> Self {
        Self {
            notify_hwnd_raw: notify_hwnd.0 as usize,
            workers: Vec::new(),
        }
    }

    pub fn set_directories(&mut self, dirs: Vec<PathBuf>) {
        self.workers.clear();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            if let Some(w) = spawn_dir_worker(dir, self.notify_hwnd_raw) {
                self.workers.push(w);
            }
        }
    }
}

fn spawn_dir_worker(dir: PathBuf, hwnd_raw: usize) -> Option<DirWatchWorker> {
    // SAFETY: Creates an auto/manual-reset stop event handle owned by `DirWatchWorker`.
    let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok()? };
    let stop_raw = stop_event.0 as usize;
    let stop_flag = Arc::new(AtomicBool::new(false));
    let flag_clone = Arc::clone(&stop_flag);

    let join = thread::Builder::new()
        .name(format!("watch-{}", dir.display()))
        .spawn(move || {
            run_watch_loop(&dir, hwnd_raw, stop_raw, &flag_clone);
        })
        .ok()?;

    Some(DirWatchWorker {
        stop_flag,
        stop_event: SendHandle(stop_raw),
        join: Some(join),
    })
}

fn run_watch_loop(dir: &Path, hwnd_raw: usize, stop_raw: usize, stop_flag: &AtomicBool) {
    let wdir = HSTRING::from(dir.as_os_str());
    // SAFETY: Opens directory handle with overlapped I/O for `ReadDirectoryChangesW`.
    let dir_handle = unsafe {
        CreateFileW(
            PCWSTR(wdir.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        )
    };
    let Ok(dir_handle) = dir_handle else {
        return;
    };

    // SAFETY: Creates overlapped I/O event handle.
    let Ok(io_event) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        unsafe {
            let _ = CloseHandle(dir_handle);
        }
        return;
    };

    let mut buffer = vec![0u8; 16 * 1024];
    let stop_handle = HANDLE(stop_raw as *mut _);

    while !stop_flag.load(Ordering::SeqCst) {
        let mut overlapped = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };
        let mut bytes_returned = 0u32;

        // SAFETY: `buffer` and `overlapped` live until WaitForMultipleObjects completes or CancelIoEx returns.
        let ok = unsafe {
            ReadDirectoryChangesW(
                dir_handle,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                Some(&mut bytes_returned),
                Some(&mut overlapped),
                None,
            )
        };
        if ok.is_err() {
            break;
        }

        let handles = [stop_handle, io_event];
        // SAFETY: Both event handles are valid for the duration of the wait.
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait.0 == 0 || stop_flag.load(Ordering::SeqCst) {
            unsafe {
                let _ = CancelIoEx(dir_handle, Some(&overlapped));
            }
            break;
        }
        if wait.0 == 1 {
            let mut transferred = 0u32;
            // SAFETY: Retrieving result of completed overlapped operation.
            let got =
                unsafe { GetOverlappedResult(dir_handle, &overlapped, &mut transferred, false) };
            if got.is_ok() && transferred > 0 {
                let has_rename_or_add = inspect_notify_actions(&buffer[..transferred as usize]);
                let flag = if has_rename_or_add { 1 } else { 0 };
                let target_hwnd = HWND(hwnd_raw as *mut _);
                // SAFETY: `PostMessageW` is thread-safe across Win32 threads.
                unsafe {
                    let _ = PostMessageW(target_hwnd, WM_APP_FS_CHANGED, WPARAM(flag), LPARAM(0));
                }
            }
            // Small debounce sleep before re-arming
            thread::sleep(Duration::from_millis(120));
        }
    }

    // SAFETY: Close owned handles.
    unsafe {
        let _ = CloseHandle(io_event);
        let _ = CloseHandle(dir_handle);
    }
}

fn inspect_notify_actions(buf: &[u8]) -> bool {
    let mut offset = 0usize;
    let mut has_struct_change = false;
    while offset + std::mem::size_of::<FILE_NOTIFY_INFORMATION>() <= buf.len() {
        // SAFETY: `offset` is bounded and aligned by `NextEntryOffset`.
        let info = unsafe { &*(buf.as_ptr().add(offset) as *const FILE_NOTIFY_INFORMATION) };
        if matches!(
            info.Action,
            FILE_ACTION_ADDED
                | FILE_ACTION_REMOVED
                | FILE_ACTION_RENAMED_OLD_NAME
                | FILE_ACTION_RENAMED_NEW_NAME
        ) {
            has_struct_change = true;
        }
        if info.NextEntryOffset == 0 {
            break;
        }
        offset += info.NextEntryOffset as usize;
    }
    has_struct_change
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "RustCoodesk";

pub fn set_auto_start(enabled: bool) -> bool {
    let subkey = HSTRING::from(RUN_KEY);
    let val_name = HSTRING::from(RUN_VALUE);
    // SAFETY: Standard HKCU registry write/delete for current user startup.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let wcmd: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wcmd.as_ptr().cast::<u8>(), wcmd.len() * 2);
                RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            true
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

/// Reads legacy Coodesker category rules from `HKCU\Software\Coodesker\setting\category` if present.
pub fn import_legacy_coodesker_rules() -> Vec<CategoryRule> {
    let mut rules = Vec::new();
    let base = w!(r"Software\Coodesker\setting\category");
    // SAFETY: Read-only HKCU registry enumeration.
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, base, 0, KEY_READ, &mut root).is_err() {
            return rules;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 128];
            let mut name_len = name_buf.len() as u32;
            if RegEnumKeyExW(
                root,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            idx += 1;
            let sub = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let full = HSTRING::from(format!(r"Software\Coodesker\setting\category\{sub}"));
            let mut sk = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(full.as_ptr()),
                0,
                KEY_READ,
                &mut sk,
            )
            .is_ok()
            {
                let id = reg_read_dword(sk, w!("id")).unwrap_or(1000 + idx);
                let title = reg_read_sz(sk, w!("title")).unwrap_or_else(|| sub.clone());
                let keywords = reg_read_sz(sk, w!("keywords")).unwrap_or_else(|| "*".to_string());
                let exts = reg_read_sz(sk, w!("exts")).unwrap_or_else(|| "*".to_string());
                let tag = reg_read_sz(sk, w!("tag")).unwrap_or_else(|| format!("__catg_{id}_"));
                let open = reg_read_dword(sk, w!("open")).unwrap_or(1) != 0;
                rules.push(CategoryRule {
                    id,
                    title,
                    keywords,
                    exts,
                    tag,
                    enabled: open,
                });
                let _ = RegCloseKey(sk);
            }
        }
        let _ = RegCloseKey(root);
    }
    rules
}

unsafe fn reg_read_dword(hkey: HKEY, name: PCWSTR) -> Option<u32> {
    let mut val = 0u32;
    let mut sz = std::mem::size_of::<u32>() as u32;
    let mut ty = 0u32;
    // SAFETY: Caller supplies open registry key and aligned output buffer.
    unsafe {
        if RegQueryValueExW(
            hkey,
            name,
            None,
            Some((&mut ty as *mut u32).cast()),
            Some((&mut val as *mut u32).cast()),
            Some(&mut sz),
        )
        .is_ok()
            && ty == REG_DWORD.0
        {
            Some(val)
        } else {
            None
        }
    }
}

unsafe fn reg_read_sz(hkey: HKEY, name: PCWSTR) -> Option<String> {
    let mut sz = 0u32;
    let mut ty = 0u32;
    // SAFETY: First query determines byte size; second fills allocated buffer.
    unsafe {
        if RegQueryValueExW(
            hkey,
            name,
            None,
            Some((&mut ty as *mut u32).cast()),
            None,
            Some(&mut sz),
        )
        .is_err()
            || ty != REG_SZ.0
            || sz == 0
        {
            return None;
        }
        let mut buf = vec![0u16; (sz as usize / 2) + 1];
        let mut actual = (buf.len() * 2) as u32;
        if RegQueryValueExW(
            hkey,
            name,
            None,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual),
        )
        .is_err()
        {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}
