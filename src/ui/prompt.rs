use std::cell::RefCell;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetStockObject, DEFAULT_GUI_FONT, HFONT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowTextLengthW, GetWindowTextW, IsWindowVisible, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    BS_DEFPUSHBUTTON, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, GWLP_USERDATA, HWND_TOPMOST, MSG,
    SWP_NOMOVE, SWP_NOSIZE, SW_SHOW, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_SETFONT, WNDCLASSEXW,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::desktop::host::active_screen_work_area;

const ID_EDIT: usize = 1001;
const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const EM_SETSEL_MSG: u32 = 0x00B1;

struct PromptState {
    edit_hwnd: HWND,
    font: HFONT,
    accepted: bool,
    result_text: String,
    done: bool,
}

/// Shows a clean, dependency-free modal text input dialog and returns `Some(new_text)` on OK.
pub fn prompt_text(owner: HWND, title: &str, label: &str, initial: &str) -> Option<String> {
    prompt_with_selection(owner, title, label, initial, -1)
}

pub fn prompt_rename(owner: HWND, name: &str, is_dir: bool) -> Option<String> {
    let end = if is_dir {
        -1
    } else {
        std::path::Path::new(name)
            .file_stem()
            .and_then(|s| s.to_str())
            .map_or(-1, |s| s.encode_utf16().count() as isize)
    };
    prompt_with_selection(owner, "重命名", "请输入新名称", name, end)
}

fn prompt_with_selection(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
    selection_end: isize,
) -> Option<String> {
    let class_name = w!("RustCoodeskPromptWnd");
    // SAFETY: Standard Win32 modal dialog window lifecycle.
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(prompt_wndproc),
            hInstance: hinst.into(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                (windows::Win32::Graphics::Gdi::COLOR_WINDOW.0 + 1) as *mut _,
            ),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let w = 360;
        let h = 152;
        let wa = active_screen_work_area();
        let x = wa.left + (wa.width() - w) / 2;
        let y = wa.top + (wa.height() - h) / 2;
        let visible_owner = !owner.0.is_null() && IsWindowVisible(owner).as_bool();
        let parent_hwnd = if visible_owner {
            owner
        } else {
            HWND::default()
        };

        let font = CreateFontW(
            -14,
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

        let state = Box::new(RefCell::new(PromptState {
            edit_hwnd: HWND::default(),
            font,
            accepted: false,
            result_text: String::new(),
            done: false,
        }));
        let state_ptr = Box::into_raw(state);

        let wtitle = HSTRING::from(title);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            class_name,
            PCWSTR(wtitle.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent_hwnd,
            None,
            hinst,
            Some(state_ptr.cast()),
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            let s = Box::from_raw(state_ptr);
            if !s.borrow().font.0.is_null() {
                let _ = DeleteObject(s.borrow().font);
            }
            return None;
        }

        let use_font = if !font.0.is_null() {
            font
        } else {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        };

        let wlabel = HSTRING::from(label);
        let lbl = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(wlabel.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            16,
            14,
            316,
            20,
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(lbl, WM_SETFONT, WPARAM(use_font.0 as usize), LPARAM(1));

        let winit = HSTRING::from(initial);
        let edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(winit.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            16,
            40,
            316,
            26,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_EDIT as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(edit, WM_SETFONT, WPARAM(use_font.0 as usize), LPARAM(1));
        (*state_ptr).borrow_mut().edit_hwnd = edit;

        let ok_btn = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("确定"),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            164,
            78,
            80,
            28,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_OK as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(ok_btn, WM_SETFONT, WPARAM(use_font.0 as usize), LPARAM(1));

        let cancel_btn = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("取消"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            252,
            78,
            80,
            28,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_CANCEL as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            cancel_btn,
            WM_SETFONT,
            WPARAM(use_font.0 as usize),
            LPARAM(1),
        );

        if visible_owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(edit);
        let _ = SendMessageW(edit, EM_SETSEL_MSG, WPARAM(0), LPARAM(selection_end));

        let mut msg = MSG::default();
        while !(*state_ptr).borrow().done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool()
        {
            // Handle Enter / Escape inside modal dialog
            if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN {
                let vk = msg.wParam.0 as u16;
                if vk == 0x0D {
                    let _ = SendMessageW(hwnd, WM_COMMAND, WPARAM(ID_OK), LPARAM(0));
                    continue;
                } else if vk == 0x1B {
                    let _ = SendMessageW(hwnd, WM_COMMAND, WPARAM(ID_CANCEL), LPARAM(0));
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if visible_owner {
            let _ = EnableWindow(owner, true);
        }
        let _ = DestroyWindow(hwnd);

        let final_state = Box::from_raw(state_ptr);
        let borrow = final_state.borrow();
        if !borrow.font.0.is_null() {
            let _ = DeleteObject(borrow.font);
        }
        if borrow.accepted {
            Some(borrow.result_text.clone())
        } else {
            None
        }
    }
}

unsafe extern "system" fn prompt_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Userdata pointer is managed by `prompt_text`.
    unsafe {
        if msg == WM_CREATE {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return LRESULT(0);
        }
        let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
            as *const RefCell<PromptState>;
        if !ptr.is_null() {
            let state = &*ptr;
            match msg {
                WM_COMMAND => {
                    let id = wparam.0 & 0xFFFF;
                    if id == ID_OK {
                        let edit = state.borrow().edit_hwnd;
                        let len = GetWindowTextLengthW(edit) as usize;
                        let mut buf = vec![0u16; len + 1];
                        let copied = GetWindowTextW(edit, &mut buf) as usize;
                        let text = String::from_utf16_lossy(&buf[..copied]);
                        let mut b = state.borrow_mut();
                        b.result_text = text;
                        b.accepted = true;
                        b.done = true;
                        return LRESULT(0);
                    } else if id == ID_CANCEL {
                        state.borrow_mut().done = true;
                        return LRESULT(0);
                    }
                }
                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE | WM_DESTROY => {
                    state.borrow_mut().done = true;
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
