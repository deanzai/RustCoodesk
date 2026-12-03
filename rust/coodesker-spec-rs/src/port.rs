//! The Rust port of `coodesker_spec.c`: safe Rust; `lib.rs` exports each function under its C name.

#![forbid(unsafe_code)]

use rust_coodesk::config::coodesker_import::blowfish_get_output_length;
use rust_coodesk::ffi::{
    CoodeskRect as CoreRect, NATIVE_SHARED_BUFFER_SIZE, bf_decode_ecb_safe, bf_encode_ecb_safe,
    dispatch_cli_verb_safe, fit_expanded_rect_safe,
};
use rust_coodesk::ui::gdi::map_draw_text_flags;

/// Port of `size_t coodesk_bf_get_output_length(size_t input_len)` (`coodesker_spec.c:112`).
pub fn coodesk_bf_get_output_length(input_len: usize) -> usize {
    blowfish_get_output_length(input_len)
}

/// Port of `int32_t coodesk_bf_encode_ecb(...)` (`coodesker_spec.c:118`).
pub fn coodesk_bf_encode_ecb(key: &[u8], in_buf: &[u8], out_buf: &mut [u8]) -> i32 {
    bf_encode_ecb_safe(key, in_buf, out_buf)
}

/// Port of `int32_t coodesk_bf_decode_ecb(...)` (`coodesker_spec.c:154`).
pub fn coodesk_bf_decode_ecb(key: &[u8], in_buf: &[u8], out_buf: &mut [u8]) -> i32 {
    bf_decode_ecb_safe(key, in_buf, out_buf)
}

/// Port of `CoodeskTextFormatSpec coodesk_map_text_format(...)` (`coodesker_spec.c:186`).
pub fn coodesk_map_text_format(dt_flags: u32, line_limit: u8) -> crate::CoodeskTextFormatSpec {
    let (format_flags, trimming) = map_draw_text_flags(dt_flags, line_limit != 0);
    crate::CoodeskTextFormatSpec {
        format_flags,
        trimming,
    }
}

/// Port of `CoodeskRect coodesk_fit_expanded_rect(...)` (`coodesker_spec.c:197`).
pub fn coodesk_fit_expanded_rect(
    orig: crate::CoodeskRect,
    needed_total_h: i32,
    content_top: i32,
    content_bottom: i32,
) -> crate::CoodeskRect {
    let out = fit_expanded_rect_safe(
        CoreRect {
            left: orig.left,
            top: orig.top,
            right: orig.right,
            bottom: orig.bottom,
        },
        needed_total_h,
        content_top,
        content_bottom,
    );
    crate::CoodeskRect {
        left: out.left,
        top: out.top,
        right: out.right,
        bottom: out.bottom,
    }
}

/// Port of `CoodeskCliDispatchResult coodesk_dispatch_cli_verb(...)` (`coodesker_spec.c:225`).
pub fn coodesk_dispatch_cli_verb(verb: &[u8]) -> crate::CoodeskCliDispatchResult {
    let out = dispatch_cli_verb_safe(verb);
    crate::CoodeskCliDispatchResult {
        action_code: out.action_code,
        exit_code: out.exit_code,
        schedule_mode: out.schedule_mode,
        handled_and_exit: out.handled_and_exit,
    }
}

/// Port of `size_t coodesk_native_buffer_size(void)` (`coodesker_spec.c:251`).
pub fn coodesk_native_buffer_size() -> usize {
    NATIVE_SHARED_BUFFER_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_roundtrip_and_edge_cases() {
        assert_eq!(coodesk_bf_get_output_length(0), 0);
        assert_eq!(coodesk_bf_get_output_length(7), 8);
        assert_eq!(coodesk_bf_get_output_length(8), 8);
        assert_eq!(coodesk_bf_get_output_length(9), 16);

        let mut enc = [0u8; 32];
        let enc_len = coodesk_bf_encode_ecb(b"FindWindow", br#"{"ok":1}"#, &mut enc);
        assert_eq!(enc_len, 8);
        assert_eq!(&enc[..8], &[0x23, 0x84, 0x3f, 0xa2, 0x7f, 0x98, 0x24, 0x30]);

        let mut dec = [0u8; 32];
        let dec_len = coodesk_bf_decode_ecb(b"FindWindow", &enc[..8], &mut dec);
        assert_eq!(dec_len, 8);
        assert_eq!(&dec[..8], br#"{"ok":1}"#);

        // Error branches: short output buffer & unaligned ciphertext
        let mut tiny = [0u8; 4];
        assert_eq!(
            coodesk_bf_encode_ecb(b"FindWindow", br#"{"ok":1}"#, &mut tiny),
            -2
        );
        assert_eq!(
            coodesk_bf_decode_ecb(b"FindWindow", &[1, 2, 3], &mut dec),
            -3
        );

        let fmt = coodesk_map_text_format(0x8020, 1);
        assert_eq!(fmt.format_flags, 0x3000);
        assert_eq!(fmt.trimming, 3);

        let rect = coodesk_fit_expanded_rect(
            crate::CoodeskRect {
                left: 10,
                top: 100,
                right: 90,
                bottom: 180,
            },
            150,
            20,
            200,
        );
        assert_eq!(rect.top, 50);
        assert_eq!(rect.bottom, 200);

        let cli = coodesk_dispatch_cli_verb(b"Activate");
        assert_eq!(cli.action_code, 7);
        assert_eq!(cli.handled_and_exit, 1);
        assert_eq!(coodesk_native_buffer_size(), 0xA788);
    }
}
