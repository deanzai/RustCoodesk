#include "coodesker_spec.h"
#include "bf_tables.inc"
#include <string.h>

typedef struct BfCtx {
    uint32_t p[18];
    uint32_t s[4][256];
} BfCtx;

static uint8_t ascii_tolower(uint8_t c) {
    return (c >= 'A' && c <= 'Z') ? (uint8_t)(c + ('a' - 'A')) : c;
}

static int ascii_eq_ci(const uint8_t* a, size_t a_len, const char* b) {
    size_t b_len = strlen(b);
    if (a_len != b_len) return 0;
    for (size_t i = 0; i < a_len; i++) {
        if (ascii_tolower(a[i]) != ascii_tolower((uint8_t)b[i])) return 0;
    }
    return 1;
}

static uint32_t bf_f(const BfCtx* ctx, uint32_t x) {
    uint32_t a = (x >> 24) & 0xFFu;
    uint32_t b = (x >> 16) & 0xFFu;
    uint32_t c = (x >> 8) & 0xFFu;
    uint32_t d = x & 0xFFu;
    return ((ctx->s[0][a] + ctx->s[1][b]) ^ ctx->s[2][c]) + ctx->s[3][d];
}

static void bf_enc_block(const BfCtx* ctx, uint32_t* xl_p, uint32_t* xr_p) {
    uint32_t xl = *xl_p;
    uint32_t xr = *xr_p;
    for (int i = 0; i < 16; i++) {
        xl ^= ctx->p[i];
        xr ^= bf_f(ctx, xl);
        uint32_t tmp = xl;
        xl = xr;
        xr = tmp;
    }
    uint32_t tmp = xl;
    xl = xr;
    xr = tmp;
    xr ^= ctx->p[16];
    xl ^= ctx->p[17];
    *xl_p = xl;
    *xr_p = xr;
}

static void bf_dec_block(const BfCtx* ctx, uint32_t* xl_p, uint32_t* xr_p) {
    uint32_t xl = *xl_p;
    uint32_t xr = *xr_p;
    for (int i = 17; i >= 2; i--) {
        xl ^= ctx->p[i];
        xr ^= bf_f(ctx, xl);
        uint32_t tmp = xl;
        xl = xr;
        xr = tmp;
    }
    uint32_t tmp = xl;
    xl = xr;
    xr = tmp;
    xr ^= ctx->p[1];
    xl ^= ctx->p[0];
    *xl_p = xl;
    *xr_p = xr;
}

static int bf_init(BfCtx* ctx, const uint8_t* key, size_t key_len) {
    if (!ctx || !key || key_len == 0) return 0;
    memcpy(ctx->p, COODESK_BF_P_INIT, sizeof(ctx->p));
    memcpy(ctx->s, COODESK_BF_S_INIT, sizeof(ctx->s));
    size_t j = 0;
    for (int i = 0; i < 18; i++) {
        uint32_t d = 0;
        for (int k = 0; k < 4; k++) {
            d = (d << 8) | key[j];
            j = (j + 1) % key_len;
        }
        ctx->p[i] ^= d;
    }
    uint32_t xl = 0, xr = 0;
    for (int i = 0; i < 18; i += 2) {
        bf_enc_block(ctx, &xl, &xr);
        ctx->p[i] = xl;
        ctx->p[i + 1] = xr;
    }
    for (int k = 0; k < 4; k++) {
        for (int i = 0; i < 256; i += 2) {
            bf_enc_block(ctx, &xl, &xr);
            ctx->s[k][i] = xl;
            ctx->s[k][i + 1] = xr;
        }
    }
    return 1;
}

static uint32_t read_le32(const uint8_t* p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static void write_le32(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
    p[2] = (uint8_t)((v >> 16) & 0xFFu);
    p[3] = (uint8_t)((v >> 24) & 0xFFu);
}

size_t coodesk_bf_get_output_length(size_t input_len) {
    if (input_len == 0) return 0;
    size_t rem = input_len & 7u;
    return rem == 0 ? input_len : (input_len - rem) + 8u;
}

int32_t coodesk_bf_encode_ecb(
    const uint8_t* key,
    size_t key_len,
    const uint8_t* in_buf,
    size_t in_len,
    uint8_t* out_buf,
    size_t out_cap
) {
    if (in_len == 0) return 0;
    if (!in_buf || !out_buf) return -1;
    size_t out_len = coodesk_bf_get_output_length(in_len);
    if (out_cap < out_len || out_len > 0x7FFFFFFFu) return -2;

    if (!key || key_len == 0) {
        if (out_cap < in_len || in_len > 0x7FFFFFFFu) return -2;
        memcpy(out_buf, in_buf, in_len);
        return (int32_t)in_len;
    }

    BfCtx ctx;
    if (!bf_init(&ctx, key, key_len)) return -1;

    for (size_t off = 0; off < out_len; off += 8) {
        uint8_t blk[8] = {0, 0, 0, 0, 0, 0, 0, 0};
        size_t avail = (in_len > off) ? (in_len - off) : 0;
        if (avail > 8) avail = 8;
        if (avail > 0) memcpy(blk, in_buf + off, avail);
        uint32_t xl = read_le32(blk);
        uint32_t xr = read_le32(blk + 4);
        bf_enc_block(&ctx, &xl, &xr);
        write_le32(out_buf + off, xl);
        write_le32(out_buf + off + 4, xr);
    }
    return (int32_t)out_len;
}

int32_t coodesk_bf_decode_ecb(
    const uint8_t* key,
    size_t key_len,
    const uint8_t* in_buf,
    size_t in_len,
    uint8_t* out_buf,
    size_t out_cap
) {
    if (in_len == 0) return 0;
    if (!in_buf || !out_buf) return -1;

    if (!key || key_len == 0) {
        if (out_cap < in_len || in_len > 0x7FFFFFFFu) return -2;
        memcpy(out_buf, in_buf, in_len);
        return (int32_t)in_len;
    }
    if (in_len < 8 || (in_len & 7u) != 0) return -3;
    if (out_cap < in_len || in_len > 0x7FFFFFFFu) return -2;

    BfCtx ctx;
    if (!bf_init(&ctx, key, key_len)) return -1;

    for (size_t off = 0; off < in_len; off += 8) {
        uint32_t xl = read_le32(in_buf + off);
        uint32_t xr = read_le32(in_buf + off + 4);
        bf_dec_block(&ctx, &xl, &xr);
        write_le32(out_buf + off, xl);
        write_le32(out_buf + off + 4, xr);
    }
    return (int32_t)in_len;
}

CoodeskTextFormatSpec coodesk_map_text_format(uint32_t dt_flags, uint8_t line_limit) {
    CoodeskTextFormatSpec spec;
    uint32_t flags = 0;
    if (line_limit != 0) flags |= 0x2000u;
    if ((dt_flags & 0x20u) != 0) flags |= 0x1000u;
    if ((dt_flags & 0x100u) != 0) flags |= 0x4000u;
    spec.format_flags = flags;
    spec.trimming = ((dt_flags >> 15) & 1u) != 0 ? 3 : 0;
    return spec;
}

CoodeskRect coodesk_fit_expanded_rect(
    CoodeskRect orig,
    int32_t needed_total_h,
    int32_t content_top,
    int32_t content_bottom
) {
    int32_t orig_h = orig.bottom - orig.top;
    if (orig_h < 1) orig_h = 1;
    int32_t avail_h = content_bottom - content_top;
    if (avail_h < orig_h) avail_h = orig_h;
    int32_t target_h = needed_total_h > orig_h ? needed_total_h : orig_h;
    if (target_h > avail_h) target_h = avail_h;

    int32_t top = orig.top;
    int32_t bottom = top + target_h;
    if (bottom > content_bottom) {
        int32_t room_up = top - content_top;
        if (room_up < 0) room_up = 0;
        int32_t shift = bottom - content_bottom;
        if (shift > room_up) shift = room_up;
        top -= shift;
        bottom = top + target_h;
        if (bottom > content_bottom) bottom = content_bottom;
    }
    CoodeskRect out = {orig.left, top, orig.right, bottom};
    return out;
}

CoodeskCliDispatchResult coodesk_dispatch_cli_verb(const uint8_t* verb, size_t verb_len) {
    CoodeskCliDispatchResult res = {0, 0, 0, 0};
    if (!verb || verb_len == 0) return res;

    if (ascii_eq_ci(verb, verb_len, "createSchedulerTask")) {
        res.action_code = 1; res.schedule_mode = 1; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "deleteSchedulerTask")) {
        res.action_code = 2; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "instService")) {
        res.action_code = 3; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "uninstService")) {
        res.action_code = 4; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "service")) {
        res.action_code = 5; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "startService")) {
        res.action_code = 6; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "activate")) {
        res.action_code = 7; res.handled_and_exit = 1;
    } else if (ascii_eq_ci(verb, verb_len, "deactivate")) {
        res.action_code = 8; res.handled_and_exit = 1;
    }
    return res;
}

static uint8_t g_shared_buf[COODESK_NATIVE_BUFFER_SIZE];

size_t coodesk_native_buffer_size(void) {
    return COODESK_NATIVE_BUFFER_SIZE;
}

int32_t coodesk_native_write(const uint8_t* src) {
    if (src != NULL) {
        memcpy(g_shared_buf, src, COODESK_NATIVE_BUFFER_SIZE);
    }
    return 1;
}

int32_t coodesk_native_read(uint8_t* dst) {
    if (dst != NULL) {
        memcpy(dst, g_shared_buf, COODESK_NATIVE_BUFFER_SIZE);
    }
    return 1;
}
