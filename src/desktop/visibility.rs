use super::host::{
    find_desktop_handles, is_native_desktop_icons_visible, set_native_desktop_icons_visible,
};
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command};
use windows::core::HSTRING;
use windows::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::*,
};

fn hidden_marker_path() -> PathBuf {
    crate::logging::app_data_dir().join(".icons_hidden_by_app")
}

fn mark_hidden_by_app(hidden: bool) {
    let p = hidden_marker_path();
    if hidden {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&p, b"1");
    } else {
        let _ = fs::remove_file(&p);
    }
}

fn event_name(pid: u32) -> HSTRING {
    HSTRING::from(format!("Local\\RustCoodesk.Visibility.{pid}"))
}

/// Runs in a separate process with no app state or file access.
pub fn watch(pid: u32, visible: bool) {
    unsafe {
        let Ok(parent) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return;
        };
        let Ok(ready) = OpenEventW(EVENT_MODIFY_STATE, false, &event_name(pid)) else {
            let _ = CloseHandle(parent);
            return;
        };
        let _ = SetEvent(ready);
        let _ = CloseHandle(ready);
        if WaitForSingleObject(parent, INFINITE) == WAIT_OBJECT_0
            && visible
            && !is_native_desktop_icons_visible()
        {
            let _ = set_native_desktop_icons_visible(true);
            mark_hidden_by_app(false);
        }
        let _ = CloseHandle(parent);
    }
}

pub struct Visibility {
    pub initial: bool,
    child: Option<Child>,
    pub host: usize,
}
impl Default for Visibility {
    fn default() -> Self {
        Self::new()
    }
}
impl Visibility {
    pub fn new() -> Self {
        Self::new_with_force(false)
    }

    pub fn new_with_force(force_show: bool) -> Self {
        let mut initial = is_native_desktop_icons_visible();
        if !initial && (force_show || hidden_marker_path().exists()) {
            crate::log_info!(
                "Recovering native desktop icon visibility on startup (force_show={force_show})"
            );
            let _ = set_native_desktop_icons_visible(true);
            mark_hidden_by_app(false);
            initial = true;
        }
        let host = find_desktop_handles(false).list_view.0 as usize;
        Self {
            initial,
            child: None,
            host,
        }
    }
    fn armed(&mut self) -> bool {
        if self
            .child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
        {
            return true;
        }
        let pid = std::process::id();
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        unsafe {
            let Ok(event) = CreateEventW(None, true, false, &event_name(pid)) else {
                return false;
            };
            self.child = Command::new(exe)
                .arg("--watch-icons")
                .arg(pid.to_string())
                .arg(self.initial.to_string())
                .spawn()
                .ok();
            let ready = self.child.is_some() && WaitForSingleObject(event, 3000) == WAIT_OBJECT_0;
            let _ = CloseHandle(event);
            if !ready {
                if let Some(mut child) = self.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            ready
        }
    }
    pub fn apply(&mut self, hide: bool) -> bool {
        let hwnd = find_desktop_handles(false).list_view;
        if hwnd.0.is_null() {
            return false;
        }
        let visible = self.initial && !hide;
        if self.initial && hide && !self.armed() {
            return false;
        }
        if is_native_desktop_icons_visible() != visible {
            set_native_desktop_icons_visible(visible);
        }
        let ok = is_native_desktop_icons_visible() == visible;
        if ok {
            mark_hidden_by_app(self.initial && !visible);
        }
        ok
    }
}
impl Drop for Visibility {
    fn drop(&mut self) {
        if self.child.is_some() {
            let _ = set_native_desktop_icons_visible(self.initial);
            mark_hidden_by_app(false);
        }
    }
}
