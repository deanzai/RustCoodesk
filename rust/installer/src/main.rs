#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetStockObject, HBRUSH, HGDIOBJ, WHITE_BRUSH,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHBrowseForFolderW, SHGetPathFromIDListW, ShellLink, BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS, BROWSEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetDlgItem, GetMessageW,
    GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetWindowTextW, ShowWindow, TranslateMessage,
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, ES_AUTOHSCROLL,
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const PAYLOAD_EXE: &[u8] = include_bytes!("../../../target/dist-build/release/rust-coodesk.exe");
const APP_NAME: &str = "RustCoodesk";
const APP_DISPLAY_NAME: &str = "RustCoodesk 桌面整理";
const APP_VERSION: &str = "0.1.0";
const APP_EXE_NAME: &str = "rust-coodesk.exe";
const UNINSTALL_EXE_NAME: &str = "uninstall.exe";
const UNINSTALL_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustCoodesk";
const RUN_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BST_CHECKED_VAL: usize = 1;

const ID_ED_DIR: i32 = 101;
const ID_BTN_BROWSE: i32 = 102;
const ID_CB_START_MENU: i32 = 103;
const ID_CB_DESKTOP_LNK: i32 = 104;
const ID_CB_AUTOSTART: i32 = 105;
const ID_CB_MIGRATE: i32 = 106;
const ID_CB_LAUNCH: i32 = 107;
const ID_BTN_INSTALL: i32 = 108;
const ID_BTN_UNINSTALL: i32 = 109;
const ID_LBL_STATUS: i32 = 110;

struct InstallOptions {
    install_dir: PathBuf,
    start_menu_shortcut: bool,
    desktop_shortcut: bool,
    auto_start: bool,
    migrate_coodesker: bool,
    launch_after: bool,
    register_system: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            install_dir: default_install_dir(),
            start_menu_shortcut: true,
            desktop_shortcut: false,
            auto_start: true,
            migrate_coodesker: should_migrate_by_default(),
            launch_after: true,
            register_system: true,
        }
    }
}

fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join(APP_NAME)
    } else if let Ok(profile) = std::env::var("USERPROFILE") {
        PathBuf::from(profile).join("AppData\\Local").join(APP_NAME)
    } else {
        PathBuf::from("C:\\RustCoodesk")
    }
}

fn should_migrate_by_default() -> bool {
    has_coodesker_cache()
        && std::env::var_os("APPDATA").is_some_and(|dir| {
            !PathBuf::from(dir)
                .join(APP_NAME)
                .join("config.json")
                .exists()
        })
}

fn has_coodesker_cache() -> bool {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return false;
    };
    let cache = PathBuf::from(appdata).join("Coodesker").join("cache");
    cache.join("desk.cache").is_file() || cache.join("layout").is_dir()
}

fn start_menu_dir() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\RustCoodesk"))
}

fn user_desktop_dir() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .map(|p| PathBuf::from(p).join("Desktop"))
}

fn stop_running_instances() {
    // Ask controller window to shut down gracefully first so NativeIconsRestoreGuard runs cleanly.
    // SAFETY: Read-only FindWindowW followed by asynchronous WM_CLOSE.
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("RustCoodeskControllerWnd"), PCWSTR::null()) {
            if !hwnd.0.is_null() {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                std::thread::sleep(std::time::Duration::from_millis(450));
            }
        }
    }
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", APP_EXE_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "rust_coodesk.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    std::thread::sleep(std::time::Duration::from_millis(200));
}

fn create_shortcut(
    lnk_path: &Path,
    target: &Path,
    args: &str,
    work_dir: &Path,
    desc: &str,
) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建快捷方式目录失败: {e}"))?;
    }
    let w_target = HSTRING::from(target.to_string_lossy().as_ref());
    let w_args = HSTRING::from(args);
    let w_work = HSTRING::from(work_dir.to_string_lossy().as_ref());
    let w_desc = HSTRING::from(desc);
    let w_lnk = HSTRING::from(lnk_path.to_string_lossy().as_ref());

    // SAFETY: COM apartment initialized by caller; all pointers are valid wide strings.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("创建 IShellLinkW 失败: {e}"))?;
        link.SetPath(PCWSTR(w_target.as_ptr()))
            .map_err(|e| format!("SetPath 失败: {e}"))?;
        if !args.is_empty() {
            link.SetArguments(PCWSTR(w_args.as_ptr()))
                .map_err(|e| format!("SetArguments 失败: {e}"))?;
        }
        link.SetWorkingDirectory(PCWSTR(w_work.as_ptr()))
            .map_err(|e| format!("SetWorkingDirectory 失败: {e}"))?;
        link.SetDescription(PCWSTR(w_desc.as_ptr()))
            .map_err(|e| format!("SetDescription 失败: {e}"))?;
        let pf: IPersistFile = link
            .cast()
            .map_err(|e| format!("获取 IPersistFile 失败: {e}"))?;
        pf.Save(PCWSTR(w_lnk.as_ptr()), true)
            .map_err(|e| format!("保存快捷方式失败: {e}"))?;
    }
    Ok(())
}

fn reg_set_sz(hkey: HKEY, name: &str, val: &str) {
    let wname = HSTRING::from(name);
    let wval: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `hkey` is an open registry key and `wval` is null-terminated UTF-16.
    unsafe {
        let bytes = std::slice::from_raw_parts(wval.as_ptr().cast::<u8>(), wval.len() * 2);
        let _ = RegSetValueExW(hkey, PCWSTR(wname.as_ptr()), 0, REG_SZ, Some(bytes));
    }
}

fn reg_set_dword(hkey: HKEY, name: &str, val: u32) {
    let wname = HSTRING::from(name);
    let bytes = val.to_le_bytes();
    // SAFETY: `hkey` is an open registry key and `bytes` is a 4-byte little-endian DWORD.
    unsafe {
        let _ = RegSetValueExW(hkey, PCWSTR(wname.as_ptr()), 0, REG_DWORD, Some(&bytes));
    }
}

fn write_uninstall_registry(install_dir: &Path, exe_path: &Path, uninst_path: &Path) {
    let sub = HSTRING::from(UNINSTALL_REG_KEY);
    // SAFETY: Writes standard per-user Uninstall metadata under HKCU.
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .is_ok()
        {
            reg_set_sz(hkey, "DisplayName", APP_DISPLAY_NAME);
            reg_set_sz(hkey, "DisplayVersion", APP_VERSION);
            reg_set_sz(hkey, "Publisher", "RustCoodesk");
            reg_set_sz(
                hkey,
                "InstallLocation",
                install_dir.to_string_lossy().as_ref(),
            );
            reg_set_sz(hkey, "DisplayIcon", exe_path.to_string_lossy().as_ref());
            let uninst_cmd = format!(
                "\"{}\" --uninstall --dir \"{}\"",
                uninst_path.display(),
                install_dir.display()
            );
            reg_set_sz(hkey, "UninstallString", &uninst_cmd);
            reg_set_sz(
                hkey,
                "QuietUninstallString",
                &format!("{uninst_cmd} --silent"),
            );
            reg_set_dword(hkey, "NoModify", 1);
            reg_set_dword(hkey, "NoRepair", 1);
            reg_set_dword(hkey, "EstimatedSize", (PAYLOAD_EXE.len() / 1024) as u32);
            let _ = RegCloseKey(hkey);
        }
    }
}

fn set_autostart_registry(exe_path: &Path, enabled: bool) {
    let sub = HSTRING::from(RUN_REG_KEY);
    let val_name = HSTRING::from(APP_NAME);
    // SAFETY: Standard per-user HKCU Run key update.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            if enabled {
                let cmd = format!("\"{}\"", exe_path.display());
                reg_set_sz(hkey, APP_NAME, &cmd);
            } else {
                let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            }
            let _ = RegCloseKey(hkey);
        }
    }
}

fn perform_install(opts: &InstallOptions) -> Result<PathBuf, String> {
    if opts.install_dir.as_os_str().is_empty() {
        return Err("安装目录不能为空".to_string());
    }
    if opts.register_system {
        stop_running_instances();
    }
    fs::create_dir_all(&opts.install_dir).map_err(|e| format!("无法创建安装目录: {e}"))?;

    let target_exe = opts.install_dir.join(APP_EXE_NAME);
    fs::write(&target_exe, PAYLOAD_EXE).map_err(|e| format!("写入程序文件失败: {e}"))?;

    let uninst_exe = opts.install_dir.join(UNINSTALL_EXE_NAME);
    if let Ok(self_exe) = std::env::current_exe() {
        if self_exe != uninst_exe {
            let _ = fs::copy(&self_exe, &uninst_exe);
        }
    }

    if opts.register_system {
        write_uninstall_registry(&opts.install_dir, &target_exe, &uninst_exe);
        set_autostart_registry(&target_exe, opts.auto_start);

        if opts.start_menu_shortcut {
            if let Some(sm) = start_menu_dir() {
                create_shortcut(
                    &sm.join("RustCoodesk.lnk"),
                    &target_exe,
                    "",
                    &opts.install_dir,
                    APP_DISPLAY_NAME,
                )?;
                let uargs = format!("--uninstall --dir \"{}\"", opts.install_dir.display());
                let _ = create_shortcut(
                    &sm.join("卸载 RustCoodesk.lnk"),
                    &uninst_exe,
                    &uargs,
                    &opts.install_dir,
                    "卸载 RustCoodesk",
                );
            }
        }

        if opts.desktop_shortcut {
            if let Some(desk) = user_desktop_dir() {
                create_shortcut(
                    &desk.join("RustCoodesk.lnk"),
                    &target_exe,
                    "",
                    &opts.install_dir,
                    APP_DISPLAY_NAME,
                )?;
            }
        }
    }

    if opts.launch_after {
        let mut cmd = Command::new(&target_exe);
        if opts.migrate_coodesker {
            cmd.arg("--restore-coodesker");
        }
        cmd.spawn()
            .map_err(|e| format!("安装成功，但启动应用失败: {e}"))?;
    }

    Ok(target_exe)
}

fn restore_cabinet_before_uninstall(install_dir: &Path) {
    let cab_root = default_install_dir().join("Cabinet");
    let app_exe = install_dir.join(APP_EXE_NAME);
    if cab_root.is_dir() && app_exe.is_file() {
        let _ = Command::new(&app_exe)
            .arg("--restore-cabinet")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    // Fallback: ensure any remaining user-scope stowed items are returned directly to Desktop.
    let cab_user = cab_root.join("User");
    if cab_user.is_dir() {
        if let Some(desk) = user_desktop_dir() {
            if let Ok(rd) = fs::read_dir(&cab_user) {
                for entry in rd.flatten() {
                    let src = entry.path();
                    let name = entry.file_name();
                    let mut dst = desk.join(&name);
                    if dst.exists() {
                        let name_str = name.to_string_lossy();
                        let p = Path::new(name_str.as_ref());
                        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(&name_str);
                        let ext = p.extension().and_then(|s| s.to_str());
                        for idx in 2..10_000 {
                            let cand = match ext {
                                Some(e) if !name_str.starts_with('.') => {
                                    format!("{stem} ({idx}).{e}")
                                }
                                _ => format!("{name_str} ({idx})"),
                            };
                            let cpath = desk.join(cand);
                            if !cpath.exists() {
                                dst = cpath;
                                break;
                            }
                        }
                    }
                    let _ = fs::rename(&src, &dst);
                }
            }
        }
        let _ = fs::remove_dir(&cab_user);
    }
    let _ = fs::remove_dir(cab_root.join("Public"));
    let _ = fs::remove_dir(&cab_root);
}

fn perform_uninstall(install_dir: &Path, clean_system_entries: bool) -> Result<(), String> {
    if clean_system_entries {
        stop_running_instances();
        restore_cabinet_before_uninstall(install_dir);
        set_autostart_registry(install_dir, false);
        let sub = HSTRING::from(UNINSTALL_REG_KEY);
        // SAFETY: Removes the HKCU Uninstall entry written by the installer.
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()));
        }
        if let Some(sm) = start_menu_dir() {
            let _ = fs::remove_dir_all(sm);
        }
        if let Some(desk) = user_desktop_dir() {
            let _ = fs::remove_file(desk.join("RustCoodesk.lnk"));
        }
    }

    let app_exe = install_dir.join(APP_EXE_NAME);
    if app_exe.exists() {
        fs::remove_file(&app_exe).map_err(|e| format!("删除主程序失败: {e}"))?;
    }

    let uninst_exe = install_dir.join(UNINSTALL_EXE_NAME);
    if let Ok(self_exe) = std::env::current_exe() {
        let self_canon = fs::canonicalize(&self_exe).unwrap_or(self_exe);
        let uninst_canon = fs::canonicalize(&uninst_exe).unwrap_or(uninst_exe.clone());
        if self_canon == uninst_canon {
            // Schedule deferred removal once the uninstaller exits
            let script = format!(
                "ping 127.0.0.1 -n 2 >nul & del /f /q \"{}\" & rmdir /q \"{}\"",
                uninst_exe.display(),
                install_dir.display()
            );
            let _ = Command::new("cmd")
                .args(["/C", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            return Ok(());
        }
    }

    if uninst_exe.exists() {
        let _ = fs::remove_file(&uninst_exe);
    }
    let _ = fs::remove_dir(install_dir);
    Ok(())
}

struct InstallerUiState {
    font: HGDIOBJ,
}

fn create_ui_font() -> HGDIOBJ {
    // SAFETY: Standard GDI font allocation freed in WM_DESTROY.
    unsafe {
        let hf = CreateFontW(
            -15,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            w!("Microsoft YaHei UI"),
        );
        HGDIOBJ(hf.0)
    }
}

unsafe fn set_ctrl_font(hwnd: HWND, font: HGDIOBJ) {
    if !font.0.is_null() {
        // SAFETY: Caller passes valid control HWND and GDI font handle.
        unsafe {
            let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        }
    }
}

unsafe fn get_ctrl_text(parent: HWND, id: i32) -> String {
    // SAFETY: Valid dialog/parent HWND.
    unsafe {
        let Ok(ctrl) = GetDlgItem(parent, id) else {
            return String::new();
        };
        let len = GetWindowTextLengthW(ctrl);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(ctrl, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

unsafe fn is_checked(parent: HWND, id: i32) -> bool {
    // SAFETY: Valid dialog/parent HWND.
    unsafe {
        let Ok(ctrl) = GetDlgItem(parent, id) else {
            return false;
        };
        SendMessageW(ctrl, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize == BST_CHECKED_VAL
    }
}

unsafe fn browse_folder(owner: HWND, current: &str) -> Option<PathBuf> {
    let mut display = [0u16; 260];
    let title = w!("选择 RustCoodesk 安装目录");
    let bi = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: PWSTR(display.as_mut_ptr()),
        lpszTitle: title,
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: LPARAM(0),
        iImage: 0,
    };
    let _ = current;
    // SAFETY: Standard Shell folder picker; PIDL freed with CoTaskMemFree.
    unsafe {
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut path_buf).as_bool();
        CoTaskMemFree(Some(pidl.cast()));
        if ok {
            let end = path_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(path_buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&path_buf[..end])))
        } else {
            None
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let font = create_ui_font();
            let boxed = Box::into_raw(Box::new(InstallerUiState { font }));
            // SAFETY: Valid HWND and heap pointer cleaned in WM_DESTROY.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    boxed as isize,
                );
                let hinst = GetModuleHandleW(None).unwrap_or_default();
                let mk = |cls: PCWSTR,
                          text: &str,
                          style: u32,
                          ex: u32,
                          x: i32,
                          y: i32,
                          w: i32,
                          h: i32,
                          id: i32|
                 -> HWND {
                    let wt = HSTRING::from(text);
                    let child = CreateWindowExW(
                        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(ex),
                        cls,
                        PCWSTR(wt.as_ptr()),
                        windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                            WS_CHILD.0 | WS_VISIBLE.0 | style,
                        ),
                        x,
                        y,
                        w,
                        h,
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::HMENU(id as isize as *mut _),
                        hinst,
                        None,
                    )
                    .unwrap_or_default();
                    set_ctrl_font(child, font);
                    child
                };

                let title_lbl = mk(
                    w!("STATIC"),
                    "RustCoodesk 桌面整理安装向导 (v0.1.0 x64)",
                    0,
                    0,
                    22,
                    18,
                    460,
                    24,
                    0,
                );
                let _ = title_lbl;
                mk(
                    w!("STATIC"),
                    "无注入原生 Rust 版 Coodesker，兼容原有 .backup / desk.cache 布局与双击隐藏。",
                    0,
                    0,
                    22,
                    44,
                    470,
                    20,
                    0,
                );
                mk(w!("STATIC"), "安装目录:", 0, 0, 22, 80, 90, 22, 0);
                mk(
                    w!("EDIT"),
                    default_install_dir().to_string_lossy().as_ref(),
                    WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32,
                    0,
                    22,
                    104,
                    382,
                    26,
                    ID_ED_DIR,
                );
                mk(
                    w!("BUTTON"),
                    "浏览...",
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    0,
                    412,
                    104,
                    80,
                    26,
                    ID_BTN_BROWSE,
                );

                let cb_sm = mk(
                    w!("BUTTON"),
                    "创建开始菜单快捷方式",
                    WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                    0,
                    22,
                    148,
                    260,
                    24,
                    ID_CB_START_MENU,
                );
                SendMessageW(cb_sm, BM_SETCHECK, WPARAM(BST_CHECKED_VAL), LPARAM(0));

                mk(
                    w!("BUTTON"),
                    "创建桌面快捷方式",
                    WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                    0,
                    290,
                    148,
                    200,
                    24,
                    ID_CB_DESKTOP_LNK,
                );

                let cb_auto = mk(
                    w!("BUTTON"),
                    "开机自动启动",
                    WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                    0,
                    22,
                    178,
                    260,
                    24,
                    ID_CB_AUTOSTART,
                );
                SendMessageW(cb_auto, BM_SETCHECK, WPARAM(BST_CHECKED_VAL), LPARAM(0));

                let cb_launch = mk(
                    w!("BUTTON"),
                    "安装完成后立即启动 RustCoodesk",
                    WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                    0,
                    290,
                    178,
                    220,
                    24,
                    ID_CB_LAUNCH,
                );
                SendMessageW(cb_launch, BM_SETCHECK, WPARAM(BST_CHECKED_VAL), LPARAM(0));

                let cb_mig = mk(
                    w!("BUTTON"),
                    "自动迁移本机 Coodesker 布局（如存在 desk.cache / .backup）",
                    WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                    0,
                    22,
                    208,
                    468,
                    24,
                    ID_CB_MIGRATE,
                );
                if should_migrate_by_default() {
                    SendMessageW(cb_mig, BM_SETCHECK, WPARAM(BST_CHECKED_VAL), LPARAM(0));
                } else if !has_coodesker_cache() {
                    let _ = EnableWindow(cb_mig, BOOL(0));
                }

                mk(
                    w!("STATIC"),
                    "准备就绪（免管理员权限，纯系统 DLL 依赖）。",
                    0,
                    0,
                    22,
                    248,
                    470,
                    22,
                    ID_LBL_STATUS,
                );
                let btn_inst = mk(
                    w!("BUTTON"),
                    "立即安装",
                    WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
                    0,
                    270,
                    286,
                    108,
                    32,
                    ID_BTN_INSTALL,
                );
                mk(
                    w!("BUTTON"),
                    "卸载清理",
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    0,
                    386,
                    286,
                    106,
                    32,
                    ID_BTN_UNINSTALL,
                );
                let _ = SetFocus(btn_inst);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            // SAFETY: Valid window handle and dialog control IDs.
            unsafe {
                match id {
                    ID_BTN_BROWSE => {
                        let cur = get_ctrl_text(hwnd, ID_ED_DIR);
                        if let Some(chosen) = browse_folder(hwnd, &cur) {
                            let target = if chosen
                                .file_name()
                                .is_some_and(|n| n.eq_ignore_ascii_case(APP_NAME))
                            {
                                chosen
                            } else {
                                chosen.join(APP_NAME)
                            };
                            if let Ok(ed) = GetDlgItem(hwnd, ID_ED_DIR) {
                                let wt = HSTRING::from(target.to_string_lossy().as_ref());
                                let _ = SetWindowTextW(ed, PCWSTR(wt.as_ptr()));
                            }
                        }
                    }
                    ID_BTN_INSTALL => {
                        if let Ok(lbl) = GetDlgItem(hwnd, ID_LBL_STATUS) {
                            let _ = SetWindowTextW(lbl, w!("正在安装文件并配置快捷方式..."));
                        }
                        let opts = InstallOptions {
                            install_dir: PathBuf::from(get_ctrl_text(hwnd, ID_ED_DIR).trim()),
                            start_menu_shortcut: is_checked(hwnd, ID_CB_START_MENU),
                            desktop_shortcut: is_checked(hwnd, ID_CB_DESKTOP_LNK),
                            auto_start: is_checked(hwnd, ID_CB_AUTOSTART),
                            migrate_coodesker: is_checked(hwnd, ID_CB_MIGRATE),
                            launch_after: is_checked(hwnd, ID_CB_LAUNCH),
                            register_system: true,
                        };
                        match perform_install(&opts) {
                            Ok(exe) => {
                                let msg = HSTRING::from(format!(
                                    "RustCoodesk 已成功安装至：\n{}\n\n可在 Windows「设置 -> 应用」中随时卸载。",
                                    exe.display()
                                ));
                                MessageBoxW(
                                    hwnd,
                                    PCWSTR(msg.as_ptr()),
                                    w!("安装完成"),
                                    MB_OK | MB_ICONINFORMATION,
                                );
                                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                            }
                            Err(e) => {
                                let msg = HSTRING::from(format!("安装失败：{e}"));
                                MessageBoxW(
                                    hwnd,
                                    PCWSTR(msg.as_ptr()),
                                    w!("安装错误"),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                    }
                    ID_BTN_UNINSTALL => {
                        let dir = PathBuf::from(get_ctrl_text(hwnd, ID_ED_DIR).trim());
                        let confirm = MessageBoxW(
                            hwnd,
                            w!("确定卸载 RustCoodesk 并移除安装目录及快捷方式吗？"),
                            w!("确认卸载"),
                            MB_YESNO | MB_ICONINFORMATION,
                        );
                        if confirm.0 == 6 {
                            match perform_uninstall(&dir, true) {
                                Ok(()) => {
                                    MessageBoxW(
                                        hwnd,
                                        w!("RustCoodesk 已卸载清理完成。"),
                                        w!("卸载完成"),
                                        MB_OK | MB_ICONINFORMATION,
                                    );
                                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                                }
                                Err(e) => {
                                    let msg = HSTRING::from(format!("卸载失败：{e}"));
                                    MessageBoxW(
                                        hwnd,
                                        PCWSTR(msg.as_ptr()),
                                        w!("卸载错误"),
                                        MB_OK | MB_ICONERROR,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Reclaims the state allocated in WM_CREATE.
            unsafe {
                let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut InstallerUiState;
                if !ptr.is_null() {
                    let st = Box::from_raw(ptr);
                    if !st.font.0.is_null() {
                        let _ = DeleteObject(st.font);
                    }
                }
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn run_gui() {
    // SAFETY: Standard Win32 window class registration and message loop.
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls_name = w!("RustCoodeskSetupWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: cls_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let w = 528;
        let h = 372;
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let x = ((sx - w) / 2).max(0);
        let y = ((sy - h) / 2).max(0);

        let hwnd = CreateWindowExW(
            Default::default(),
            cls_name,
            w!("RustCoodesk 安装程序"),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_VISIBLE.0,
            ),
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        if !hwnd.0.is_null() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            let mut rc = RECT::default();
            let _ = &mut rc;
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn main() {
    // SAFETY: COM apartment initialized for IShellLinkW shortcut creation.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let args: Vec<String> = std::env::args().collect();
    let silent = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("/S"));
    let uninstall = args.iter().any(|a| a.eq_ignore_ascii_case("--uninstall"));
    let no_launch = args.iter().any(|a| a.eq_ignore_ascii_case("--no-launch"));
    let no_sys = args.iter().any(|a| a.eq_ignore_ascii_case("--sandbox"));

    let mut custom_dir: Option<PathBuf> = None;
    let mut i = 1usize;
    while i < args.len() {
        if (args[i].eq_ignore_ascii_case("--dir") || args[i].eq_ignore_ascii_case("-d"))
            && i + 1 < args.len()
        {
            custom_dir = Some(PathBuf::from(&args[i + 1]));
            i += 2;
            continue;
        }
        i += 1;
    }

    if uninstall {
        let dir = custom_dir.unwrap_or_else(default_install_dir);
        let res = perform_uninstall(&dir, !no_sys);
        if !silent {
            // SAFETY: Standard Win32 completion feedback.
            unsafe {
                match &res {
                    Ok(()) => {
                        MessageBoxW(
                            HWND::default(),
                            w!("RustCoodesk 已卸载清理完成。"),
                            w!("卸载完成"),
                            MB_OK | MB_ICONINFORMATION,
                        );
                    }
                    Err(e) => {
                        let msg = HSTRING::from(format!("卸载失败：{e}"));
                        MessageBoxW(
                            HWND::default(),
                            PCWSTR(msg.as_ptr()),
                            w!("卸载错误"),
                            MB_OK | MB_ICONERROR,
                        );
                    }
                }
            }
        }
        unsafe { CoUninitialize() };
        if res.is_err() {
            std::process::exit(1);
        }
        return;
    }

    if silent {
        let mut opts = InstallOptions::default();
        if let Some(d) = custom_dir {
            opts.install_dir = d;
        }
        if no_launch {
            opts.launch_after = false;
        }
        if no_sys {
            opts.register_system = false;
            opts.auto_start = false;
            opts.start_menu_shortcut = false;
            opts.desktop_shortcut = false;
            opts.migrate_coodesker = false;
        }
        let res = perform_install(&opts);
        unsafe { CoUninitialize() };
        if let Err(e) = res {
            eprintln!("Install error: {e}");
            std::process::exit(1);
        }
        return;
    }

    run_gui();
    // SAFETY: Balanced COM cleanup.
    unsafe { CoUninitialize() };
}
