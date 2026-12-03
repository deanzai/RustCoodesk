#[cfg(not(feature = "no-ffi-exports"))]
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::RECT;

#[cfg(not(feature = "no-ffi-exports"))]
use crate::config::coodesker_import::decrypt_coodesker_blob;
use crate::config::coodesker_import::{blowfish_get_output_length, Blowfish};
use crate::lifecycle::classify_cli_verb;
use crate::ui::gdi::fit_expanded_item_rect;
#[cfg(not(feature = "no-ffi-exports"))]
use crate::ui::gdi::map_draw_text_flags;

/// Exact shared memory buffer size (`0xa788` = 42,888 bytes) exported by `Native-x64.dll` (`Read`/`Write`).
pub const NATIVE_SHARED_BUFFER_SIZE: usize = 0xA788;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoodeskRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoodeskTextFormatSpec {
    pub format_flags: u32,
    pub trimming: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoodeskCliDispatchResult {
    pub action_code: i32,
    pub exit_code: i32,
    pub schedule_mode: i32,
    pub handled_and_exit: i32,
}

#[repr(C)]
pub struct CoodeskSharedBuffer {
    pub data: [u8; NATIVE_SHARED_BUFFER_SIZE],
}

#[cfg(not(feature = "no-ffi-exports"))]
fn shared_buffer() -> &'static Mutex<Vec<u8>> {
    static BUF: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();
    BUF.get_or_init(|| Mutex::new(vec![0u8; NATIVE_SHARED_BUFFER_SIZE]))
}

/// Safe slice adapter for C `*const u8` + `usize`.
#[cfg(not(feature = "no-ffi-exports"))]
unsafe fn read_c_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 || len > isize::MAX as usize {
        return &[];
    }
    // SAFETY: Caller guarantees `ptr` points to `len` valid readable bytes for this call.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// Safe slice adapter for C `*mut u8` + `usize`.
#[cfg(not(feature = "no-ffi-exports"))]
unsafe fn write_c_bytes<'a>(ptr: *mut u8, len: usize) -> &'a mut [u8] {
    if ptr.is_null() || len == 0 || len > isize::MAX as usize {
        return &mut [];
    }
    // SAFETY: Caller guarantees `ptr` points to `len` valid writable, non-aliased bytes.
    unsafe { std::slice::from_raw_parts_mut(ptr, len) }
}

pub fn bf_encode_ecb_safe(key: &[u8], in_buf: &[u8], out_buf: &mut [u8]) -> i32 {
    if in_buf.is_empty() {
        return 0;
    }
    if out_buf.is_empty() {
        return -1;
    }
    if key.is_empty() {
        if out_buf.len() < in_buf.len() || in_buf.len() > i32::MAX as usize {
            return -2;
        }
        out_buf[..in_buf.len()].copy_from_slice(in_buf);
        return in_buf.len() as i32;
    }
    let out_len = blowfish_get_output_length(in_buf.len());
    if out_buf.len() < out_len || out_len > i32::MAX as usize {
        return -2;
    }
    let Ok(bf) = Blowfish::try_new(key) else {
        return -1;
    };
    let Ok(written) = bf.encrypt_le_ecb_into(in_buf, &mut out_buf[..out_len]) else {
        return -1;
    };
    written as i32
}

pub fn bf_decode_ecb_safe(key: &[u8], in_buf: &[u8], out_buf: &mut [u8]) -> i32 {
    if in_buf.is_empty() {
        return 0;
    }
    if out_buf.is_empty() {
        return -1;
    }
    if key.is_empty() {
        if out_buf.len() < in_buf.len() || in_buf.len() > i32::MAX as usize {
            return -2;
        }
        out_buf[..in_buf.len()].copy_from_slice(in_buf);
        return in_buf.len() as i32;
    }
    if in_buf.len() < 8 || (in_buf.len() & 7) != 0 {
        return -3;
    }
    if out_buf.len() < in_buf.len() || in_buf.len() > i32::MAX as usize {
        return -2;
    }
    let Ok(bf) = Blowfish::try_new(key) else {
        return -1;
    };
    let Ok(written) = bf.decrypt_le_ecb_into(in_buf, &mut out_buf[..in_buf.len()]) else {
        return -1;
    };
    written as i32
}

pub fn dispatch_cli_verb_safe(verb: &[u8]) -> CoodeskCliDispatchResult {
    let Ok(s) = std::str::from_utf8(verb) else {
        return CoodeskCliDispatchResult::default();
    };
    match classify_cli_verb(s) {
        Some(act) => {
            let code = act as i32;
            CoodeskCliDispatchResult {
                action_code: code,
                exit_code: 0,
                schedule_mode: i32::from(code == 1),
                handled_and_exit: 1,
            }
        }
        None => CoodeskCliDispatchResult::default(),
    }
}

pub fn fit_expanded_rect_safe(
    orig: CoodeskRect,
    needed_total_h: i32,
    content_top: i32,
    content_bottom: i32,
) -> CoodeskRect {
    let r = fit_expanded_item_rect(
        RECT {
            left: orig.left,
            top: orig.top,
            right: orig.right,
            bottom: orig.bottom,
        },
        needed_total_h,
        content_top,
        content_bottom,
    );
    CoodeskRect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// Exported C ABI (`FUN_140104380`).
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_bf_get_output_length(input_len: usize) -> usize {
    blowfish_get_output_length(input_len)
}

/// Exported C ABI (`FUN_140104390` + `FUN_140104230` + `FUN_140108790` NULL-key parity).
///
/// # Safety
/// `in_buf` must be readable for `in_len` bytes when `in_len > 0`, `key` readable for `key_len`
/// bytes when non-null, and `out_buf` writable for `out_cap` bytes.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coodesk_bf_encode_ecb(
    key: *const u8,
    key_len: usize,
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    if in_len == 0 {
        return 0;
    }
    if in_buf.is_null() || out_buf.is_null() {
        return -1;
    }
    // SAFETY: Non-null checks completed above; slice bounds match caller lengths.
    let key_slice = unsafe { read_c_bytes(key, key_len) };
    // SAFETY: `in_buf` validated non-null above.
    let in_slice = unsafe { read_c_bytes(in_buf, in_len) };
    // SAFETY: `out_buf` validated non-null above.
    let out_slice = unsafe { write_c_bytes(out_buf, out_cap) };
    bf_encode_ecb_safe(key_slice, in_slice, out_slice)
}

/// Exported C ABI (`FUN_140104390` + `FUN_140104170` + `FUN_140108330` NULL-key parity).
///
/// # Safety
/// `in_buf` must be readable for `in_len` bytes when `in_len > 0`, `key` readable for `key_len`
/// bytes when non-null, and `out_buf` writable for `out_cap` bytes.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coodesk_bf_decode_ecb(
    key: *const u8,
    key_len: usize,
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    if in_len == 0 {
        return 0;
    }
    if in_buf.is_null() || out_buf.is_null() {
        return -1;
    }
    // SAFETY: Non-null checks completed above.
    let key_slice = unsafe { read_c_bytes(key, key_len) };
    // SAFETY: `in_buf` validated non-null above.
    let in_slice = unsafe { read_c_bytes(in_buf, in_len) };
    // SAFETY: `out_buf` validated non-null above.
    let out_slice = unsafe { write_c_bytes(out_buf, out_cap) };
    bf_decode_ecb_safe(key_slice, in_slice, out_slice)
}

/// Auto-decrypts Coodesker cache/backup bytes (`FindWindow` -> `ShellExecute` -> plaintext UTF-8 JSON).
///
/// # Safety
/// `in_buf` must be readable for `in_len` bytes; `out_buf` writable for `out_cap` bytes.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coodesk_bf_decrypt_auto_json(
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    if in_buf.is_null() || in_len == 0 || out_buf.is_null() {
        return -1;
    }
    // SAFETY: Caller supplies readable `in_len` bytes and writable `out_cap` bytes.
    let in_slice = unsafe { read_c_bytes(in_buf, in_len) };
    // SAFETY: `out_buf` validated non-null above.
    let out_slice = unsafe { write_c_bytes(out_buf, out_cap) };
    let Ok(json) = decrypt_coodesker_blob(in_slice) else {
        return -3;
    };
    let bytes = json.as_bytes();
    if out_slice.len() < bytes.len() || bytes.len() > i32::MAX as usize {
        return -2;
    }
    out_slice[..bytes.len()].copy_from_slice(bytes);
    bytes.len() as i32
}

/// Exported C ABI (`FUN_1400e8e80`).
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_map_text_format(dt_flags: u32, line_limit: u8) -> CoodeskTextFormatSpec {
    let (format_flags, trimming) = map_draw_text_flags(dt_flags, line_limit != 0);
    CoodeskTextFormatSpec {
        format_flags,
        trimming,
    }
}

/// Exported C ABI for expanded single-selection icon bounding rect calculation.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_fit_expanded_rect(
    orig: CoodeskRect,
    needed_total_h: i32,
    content_top: i32,
    content_bottom: i32,
) -> CoodeskRect {
    fit_expanded_rect_safe(orig, needed_total_h, content_top, content_bottom)
}

/// Exported C ABI (`FUN_1401231f0`).
///
/// # Safety
/// `verb` must be readable for `verb_len` bytes when non-null.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coodesk_dispatch_cli_verb(
    verb: *const u8,
    verb_len: usize,
) -> CoodeskCliDispatchResult {
    // SAFETY: `read_c_bytes` safely returns empty slice when `verb` is null or `verb_len == 0`.
    let slice = unsafe { read_c_bytes(verb, verb_len) };
    dispatch_cli_verb_safe(slice)
}

/// Returns the fixed shared buffer size (`0xa788` = 42,888 bytes) of `Native-x64.dll`.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_native_buffer_size() -> usize {
    NATIVE_SHARED_BUFFER_SIZE
}

/// Non-injecting replacement for `Native-x64.dll!Start` (`spec_coodesker.md` §5.2).
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub extern "system" fn coodesk_native_start() -> i32 {
    1
}

/// Non-injecting replacement for `Native-x64.dll!Stop` (`spec_coodesker.md` §5.2).
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub extern "system" fn coodesk_native_stop() -> i32 {
    1
}

/// Exact Win64 ABI parity with `Native-x64.dll!Write` (`0x1800110f0`):
/// copies `42,888` bytes when `src` is non-null and always returns `1`.
///
/// # Safety
/// When non-null, `src` must point to at least `NATIVE_SHARED_BUFFER_SIZE` (42,888) readable bytes.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn coodesk_native_write(src: *const u8) -> i32 {
    if !src.is_null() {
        // SAFETY: Caller contract guarantees 42,888 readable bytes at `src` per `Native-x64.dll!Write`.
        let slice = unsafe { std::slice::from_raw_parts(src, NATIVE_SHARED_BUFFER_SIZE) };
        if let Ok(mut guard) = shared_buffer().lock() {
            guard.copy_from_slice(slice);
        }
    }
    1
}

/// Exact Win64 ABI parity with `Native-x64.dll!Read` (`0x1800110c0`):
/// copies `42,888` bytes when `dst` is non-null and always returns `1`.
///
/// # Safety
/// When non-null, `dst` must point to at least `NATIVE_SHARED_BUFFER_SIZE` (42,888) writable bytes.
#[cfg(not(feature = "no-ffi-exports"))]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn coodesk_native_read(dst: *mut u8) -> i32 {
    if !dst.is_null() {
        // SAFETY: Caller contract guarantees 42,888 writable bytes at `dst` per `Native-x64.dll!Read`.
        let slice = unsafe { std::slice::from_raw_parts_mut(dst, NATIVE_SHARED_BUFFER_SIZE) };
        if let Ok(guard) = shared_buffer().lock() {
            slice.copy_from_slice(&guard);
        }
    }
    1
}
