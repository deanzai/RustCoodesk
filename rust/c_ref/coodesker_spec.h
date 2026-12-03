#ifndef COODESKER_SPEC_H
#define COODESKER_SPEC_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define COODESK_NATIVE_BUFFER_SIZE ((size_t)0xA788)

typedef struct CoodeskRect {
    int32_t left;
    int32_t top;
    int32_t right;
    int32_t bottom;
} CoodeskRect;

typedef struct CoodeskTextFormatSpec {
    uint32_t format_flags;
    int32_t trimming;
} CoodeskTextFormatSpec;

typedef struct CoodeskCliDispatchResult {
    int32_t action_code;
    int32_t exit_code;
    int32_t schedule_mode;
    int32_t handled_and_exit;
} CoodeskCliDispatchResult;

size_t coodesk_bf_get_output_length(size_t input_len);

int32_t coodesk_bf_encode_ecb(
    const uint8_t* key,
    size_t key_len,
    const uint8_t* in_buf,
    size_t in_len,
    uint8_t* out_buf,
    size_t out_cap
);

int32_t coodesk_bf_decode_ecb(
    const uint8_t* key,
    size_t key_len,
    const uint8_t* in_buf,
    size_t in_len,
    uint8_t* out_buf,
    size_t out_cap
);

CoodeskTextFormatSpec coodesk_map_text_format(uint32_t dt_flags, uint8_t line_limit);

CoodeskRect coodesk_fit_expanded_rect(
    CoodeskRect orig,
    int32_t needed_total_h,
    int32_t content_top,
    int32_t content_bottom
);

CoodeskCliDispatchResult coodesk_dispatch_cli_verb(const uint8_t* verb, size_t verb_len);

size_t coodesk_native_buffer_size(void);
int32_t coodesk_native_write(const uint8_t* src);
int32_t coodesk_native_read(uint8_t* dst);

#ifdef __cplusplus
}
#endif

#endif
