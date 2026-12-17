//! Interchange ordinary files and folders with Explorer using CF_HDROP.
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::core::{Error, Result, PCWSTR};
use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::*,
        Memory::*,
        Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE},
    },
    UI::Shell::{
        DragQueryFileW, SHFileOperationW, CFSTR_PREFERREDDROPEFFECT, DROPFILES, FOF_ALLOWUNDO,
        FOF_MULTIDESTFILES, FOF_RENAMEONCOLLISION, FO_COPY, FO_MOVE, HDROP, SHFILEOPSTRUCTW,
    },
};

struct Clipboard;
impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        unsafe {
            OpenClipboard(owner)?;
        }
        Ok(Self)
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct Block(HGLOBAL);
impl Block {
    fn new(bytes: &[u8]) -> Result<Self> {
        unsafe {
            let block = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len())?);
            let ptr = GlobalLock(block.0);
            if ptr.is_null() {
                return Err(Error::from_win32());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            let _ = GlobalUnlock(block.0);
            Ok(block)
        }
    }
    fn publish(self, format: u32) -> Result<()> {
        unsafe {
            SetClipboardData(format, HANDLE(self.0 .0))?;
        }
        // Successful SetClipboardData transfers ownership to Windows.
        std::mem::forget(self);
        Ok(())
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalFree(self.0);
        }
    }
}

pub fn copy(owner: HWND, paths: &[PathBuf], cut: bool) -> Result<()> {
    let mut bytes = vec![0u8; std::mem::size_of::<DROPFILES>()];
    let header = DROPFILES {
        pFiles: bytes.len() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    unsafe {
        bytes
            .as_mut_ptr()
            .cast::<DROPFILES>()
            .write_unaligned(header);
    }
    for path in paths {
        for ch in path.as_os_str().encode_wide().chain([0]) {
            bytes.extend(ch.to_le_bytes());
        }
    }
    bytes.extend([0, 0]);
    let files = Block::new(&bytes)?;
    let effect = if cut {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let preference = Block::new(&effect.0.to_le_bytes())?;
    let format = unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) };
    if format == 0 {
        return Err(Error::from_win32());
    }
    let _clipboard = Clipboard::open(owner)?;
    unsafe {
        EmptyClipboard()?;
    }
    files.publish(CF_HDROP.0.into())?;
    preference.publish(format)
}

pub fn available() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0.into()).is_ok() }
}

pub struct FilePaste {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
    sequence: u32,
}
impl FilePaste {
    pub fn read(owner: HWND) -> Result<Self> {
        let _clipboard = Clipboard::open(owner)?;
        unsafe {
            let drop = HDROP(GetClipboardData(CF_HDROP.0.into())?.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(drop, i, None) as usize;
                if len == 0 || len > 32767 {
                    continue;
                }
                let mut path = vec![0u16; len + 1];
                if DragQueryFileW(drop, i, Some(&mut path)) as usize == len {
                    paths.push(PathBuf::from(OsString::from_wide(&path[..len])));
                }
            }
            let format = RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT);
            let cut = GetClipboardData(format).ok().is_some_and(|handle| {
                let block = HGLOBAL(handle.0);
                if GlobalSize(block) < 4 {
                    return false;
                }
                let data = GlobalLock(block);
                if data.is_null() {
                    return false;
                }
                let effect = data.cast::<u32>().read_unaligned();
                let _ = GlobalUnlock(block);
                effect == DROPEFFECT_MOVE.0
            });
            Ok(Self {
                paths,
                cut,
                sequence: GetClipboardSequenceNumber(),
            })
        }
    }
    pub fn complete(&self, owner: HWND) {
        if self.cut {
            if let Ok(_clipboard) = Clipboard::open(owner) {
                unsafe {
                    if GetClipboardSequenceNumber() == self.sequence {
                        let _ = EmptyClipboard();
                    }
                }
            }
        }
    }
}

fn destination(src: &Path, dir: &Path) -> Option<PathBuf> {
    let mut target = dir.join(src.file_name()?);
    if !target.try_exists().ok()? {
        return Some(target);
    }
    let is_file = src.is_file();
    for index in 1..=10000 {
        let mut name = if is_file {
            src.file_stem()?
        } else {
            src.file_name()?
        }
        .to_owned();
        name.push(" - 副本");
        if index > 1 {
            name.push(format!(" ({index})"));
        }
        if let Some(ext) = src.extension().filter(|_| is_file) {
            name.push(".");
            name.push(ext);
        }
        target = dir.join(name);
        if !target.try_exists().ok()? {
            return Some(target);
        }
    }
    None
}

/// Individual shell operations let us assign only successful pastes to a box.
pub fn transfer(owner: HWND, src: &Path, dir: &Path, cut: bool) -> Option<PathBuf> {
    if !src.is_absolute() || !dir.is_dir() || !src.exists() {
        return None;
    }
    if cut && src.parent() == Some(dir) {
        return Some(src.to_owned());
    }
    if src.is_dir()
        && dir
            .canonicalize()
            .ok()?
            .starts_with(src.canonicalize().ok()?)
    {
        return None;
    }
    let target = destination(src, dir)?;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain([0, 0])
            .collect::<Vec<_>>()
    };
    let from = wide(src);
    let to = wide(&target);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: if cut { FO_MOVE } else { FO_COPY },
        pFrom: PCWSTR(from.as_ptr()),
        pTo: PCWSTR(to.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_MULTIDESTFILES | FOF_RENAMEONCOLLISION).0 as u16,
        ..Default::default()
    };
    let status = unsafe { SHFileOperationW(&mut op) };
    (status == 0 && !op.fAnyOperationsAborted.as_bool() && target.exists()).then_some(target)
}
