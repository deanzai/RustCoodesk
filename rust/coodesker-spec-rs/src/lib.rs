//! C ABI for `coodesker_spec.c`: drop-in replacements with the original names and signatures, generated
//! by rust-anything from `rust-anything.json`. All of the crate's `unsafe` code lives in this file.

pub mod port;

/// `CoodeskTextFormatSpec` as C lays it out: passed and returned by value.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoodeskTextFormatSpec {
    pub format_flags: u32,
    pub trimming: i32,
}

/// `CoodeskRect` as C lays it out: passed and returned by value.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoodeskRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// `CoodeskCliDispatchResult` as C lays it out: passed and returned by value.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoodeskCliDispatchResult {
    pub action_code: i32,
    pub exit_code: i32,
    pub schedule_mode: i32,
    pub handled_and_exit: i32,
}

mod __rust_anything_c_abi {

    /// A `const` byte pointer and its length as a slice; empty for `NULL` or a zero length.
    pub(super) fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
        if ptr.is_null() || len == 0 || len > isize::MAX as usize {
            return &[];
        }

        // SAFETY: the C API passes `len` readable bytes at `ptr` that stay valid for the call;
        // NULL and lengths above `isize::MAX` are handled above.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }

    /// A writable byte pointer and its size as a slice; empty for `NULL` or a zero size.
    pub(super) fn bytes_mut<'a>(ptr: *mut u8, len: usize) -> &'a mut [u8] {
        if ptr.is_null() || len == 0 || len > isize::MAX as usize {
            return &mut [];
        }

        // SAFETY: the C API passes `len` writable bytes at `ptr`, used by nothing else during the
        // call; NULL and lengths above `isize::MAX` are handled above.
        unsafe { std::slice::from_raw_parts_mut(ptr, len) }
    }

    /// A C length as `usize`; a negative length is zero.
    pub(super) fn len<T: TryInto<usize>>(n: T) -> usize {
        n.try_into().unwrap_or(0)
    }
}

/// `size_t coodesk_bf_get_output_length(size_t input_len)` (`coodesker_spec.c:112`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_bf_get_output_length(input_len: usize) -> usize {
    port::coodesk_bf_get_output_length(input_len)
}

/// `coodesk_bf_get_output_length` as `rust_anything_coodesk_bf_get_output_length`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_bf_get_output_length(input_len: usize) -> usize {
    port::coodesk_bf_get_output_length(input_len)
}

/// `int32_t coodesk_bf_encode_ecb( const uint8_t* key, size_t key_len, const uint8_t* in_buf, size_t in_len, uint8_t* out_buf, size_t out_cap )` (`coodesker_spec.c:118`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_bf_encode_ecb(
    key: *const u8,
    key_len: usize,
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    port::coodesk_bf_encode_ecb(
        crate::__rust_anything_c_abi::bytes(
            key.cast::<u8>(),
            crate::__rust_anything_c_abi::len(key_len),
        ),
        crate::__rust_anything_c_abi::bytes(
            in_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(in_len),
        ),
        crate::__rust_anything_c_abi::bytes_mut(
            out_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(out_cap),
        ),
    )
}

/// `coodesk_bf_encode_ecb` as `rust_anything_coodesk_bf_encode_ecb`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_bf_encode_ecb(
    key: *const u8,
    key_len: usize,
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    port::coodesk_bf_encode_ecb(
        crate::__rust_anything_c_abi::bytes(
            key.cast::<u8>(),
            crate::__rust_anything_c_abi::len(key_len),
        ),
        crate::__rust_anything_c_abi::bytes(
            in_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(in_len),
        ),
        crate::__rust_anything_c_abi::bytes_mut(
            out_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(out_cap),
        ),
    )
}

/// `int32_t coodesk_bf_decode_ecb( const uint8_t* key, size_t key_len, const uint8_t* in_buf, size_t in_len, uint8_t* out_buf, size_t out_cap )` (`coodesker_spec.c:154`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_bf_decode_ecb(
    key: *const u8,
    key_len: usize,
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    port::coodesk_bf_decode_ecb(
        crate::__rust_anything_c_abi::bytes(
            key.cast::<u8>(),
            crate::__rust_anything_c_abi::len(key_len),
        ),
        crate::__rust_anything_c_abi::bytes(
            in_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(in_len),
        ),
        crate::__rust_anything_c_abi::bytes_mut(
            out_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(out_cap),
        ),
    )
}

/// `coodesk_bf_decode_ecb` as `rust_anything_coodesk_bf_decode_ecb`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_bf_decode_ecb(
    key: *const u8,
    key_len: usize,
    in_buf: *const u8,
    in_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> i32 {
    port::coodesk_bf_decode_ecb(
        crate::__rust_anything_c_abi::bytes(
            key.cast::<u8>(),
            crate::__rust_anything_c_abi::len(key_len),
        ),
        crate::__rust_anything_c_abi::bytes(
            in_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(in_len),
        ),
        crate::__rust_anything_c_abi::bytes_mut(
            out_buf.cast::<u8>(),
            crate::__rust_anything_c_abi::len(out_cap),
        ),
    )
}

/// `CoodeskTextFormatSpec coodesk_map_text_format(uint32_t dt_flags, uint8_t line_limit)` (`coodesker_spec.c:186`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_map_text_format(
    dt_flags: u32,
    line_limit: u8,
) -> crate::CoodeskTextFormatSpec {
    port::coodesk_map_text_format(dt_flags, line_limit)
}

/// `coodesk_map_text_format` as `rust_anything_coodesk_map_text_format`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_map_text_format(
    dt_flags: u32,
    line_limit: u8,
) -> crate::CoodeskTextFormatSpec {
    port::coodesk_map_text_format(dt_flags, line_limit)
}

/// `CoodeskRect coodesk_fit_expanded_rect( CoodeskRect orig, int32_t needed_total_h, int32_t content_top, int32_t content_bottom )` (`coodesker_spec.c:197`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_fit_expanded_rect(
    orig: CoodeskRect,
    needed_total_h: i32,
    content_top: i32,
    content_bottom: i32,
) -> crate::CoodeskRect {
    port::coodesk_fit_expanded_rect(orig, needed_total_h, content_top, content_bottom)
}

/// `coodesk_fit_expanded_rect` as `rust_anything_coodesk_fit_expanded_rect`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_fit_expanded_rect(
    orig: CoodeskRect,
    needed_total_h: i32,
    content_top: i32,
    content_bottom: i32,
) -> crate::CoodeskRect {
    port::coodesk_fit_expanded_rect(orig, needed_total_h, content_top, content_bottom)
}

/// `CoodeskCliDispatchResult coodesk_dispatch_cli_verb(const uint8_t* verb, size_t verb_len)` (`coodesker_spec.c:225`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_dispatch_cli_verb(
    verb: *const u8,
    verb_len: usize,
) -> crate::CoodeskCliDispatchResult {
    port::coodesk_dispatch_cli_verb(crate::__rust_anything_c_abi::bytes(
        verb.cast::<u8>(),
        crate::__rust_anything_c_abi::len(verb_len),
    ))
}

/// `coodesk_dispatch_cli_verb` as `rust_anything_coodesk_dispatch_cli_verb`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_dispatch_cli_verb(
    verb: *const u8,
    verb_len: usize,
) -> crate::CoodeskCliDispatchResult {
    port::coodesk_dispatch_cli_verb(crate::__rust_anything_c_abi::bytes(
        verb.cast::<u8>(),
        crate::__rust_anything_c_abi::len(verb_len),
    ))
}

/// `size_t coodesk_native_buffer_size(void)` (`coodesker_spec.c:251`).
#[cfg(not(feature = "shadow"))]
// SAFETY: exported under the C name it replaces: link it instead of the original object.
#[unsafe(no_mangle)]
pub extern "C" fn coodesk_native_buffer_size() -> usize {
    port::coodesk_native_buffer_size()
}

/// `coodesk_native_buffer_size` as `rust_anything_coodesk_native_buffer_size`, for shadow builds beside the original.
// SAFETY: a name no C code defines.
#[unsafe(no_mangle)]
pub extern "C" fn rust_anything_coodesk_native_buffer_size() -> usize {
    port::coodesk_native_buffer_size()
}
