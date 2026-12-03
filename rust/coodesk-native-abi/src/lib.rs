//! Re-exports every Win64 C ABI symbol from `rust_coodesk::ffi` into a standalone DLL (`coodesk_native_abi.dll`).

pub use rust_coodesk::ffi::{
    coodesk_bf_decode_ecb, coodesk_bf_decrypt_auto_json, coodesk_bf_encode_ecb,
    coodesk_bf_get_output_length, coodesk_dispatch_cli_verb, coodesk_fit_expanded_rect,
    coodesk_map_text_format, coodesk_native_buffer_size, coodesk_native_read,
    coodesk_native_start, coodesk_native_stop, coodesk_native_write,
};
