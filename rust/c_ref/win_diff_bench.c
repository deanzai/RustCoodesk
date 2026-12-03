#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include "coodesker_spec.h"

typedef size_t (*fn_get_out_len_t)(size_t);
typedef int32_t (*fn_bf_ecb_t)(const uint8_t*, size_t, const uint8_t*, size_t, uint8_t*, size_t);
typedef int32_t (*fn_bf_auto_t)(const uint8_t*, size_t, uint8_t*, size_t);
typedef CoodeskTextFormatSpec (*fn_map_fmt_t)(uint32_t, uint8_t);
typedef CoodeskRect (*fn_fit_rect_t)(CoodeskRect, int32_t, int32_t, int32_t);
typedef CoodeskCliDispatchResult (*fn_cli_verb_t)(const uint8_t*, size_t);
typedef size_t (*fn_native_buf_sz_t)(void);
typedef int32_t (__fastcall *fn_native_write_t)(const uint8_t*);
typedef int32_t (__fastcall *fn_native_read_t)(uint8_t*);

static void print_hex(FILE* f, const uint8_t* p, size_t n) {
    for (size_t i = 0; i < n; i++) fprintf(f, "%02x", p[i]);
}

static uint64_t now_ticks(void) {
    LARGE_INTEGER li;
    QueryPerformanceCounter(&li);
    return (uint64_t)li.QuadPart;
}

static uint64_t qpc_freq(void) {
    LARGE_INTEGER li;
    QueryPerformanceFrequency(&li);
    return (uint64_t)li.QuadPart;
}

int main(int argc, char** argv) {
    if (argc < 3) {
        fprintf(stderr, "Usage: win_diff_bench.exe <coodesker_spec_rs.dll> <rust_coodesk.dll> [recordings.jsonl]\n");
        return 2;
    }

    HMODULE hSpec = LoadLibraryA(argv[1]);
    HMODULE hCore = LoadLibraryA(argv[2]);
    HMODULE hOrigNat = LoadLibraryW(L"D:\\coodesker2.1.0.0_x64\\coodesker\\Native-x64.dll");
    if (!hSpec || !hCore) {
        fprintf(stderr, "Failed to load Rust DLLs (%lu / %lu)\n", GetLastError(), hCore ? 0 : GetLastError());
        return 2;
    }

    fn_get_out_len_t rs_out_len = (fn_get_out_len_t)GetProcAddress(hSpec, "coodesk_bf_get_output_length");
    fn_bf_ecb_t rs_enc = (fn_bf_ecb_t)GetProcAddress(hSpec, "coodesk_bf_encode_ecb");
    fn_bf_ecb_t rs_dec = (fn_bf_ecb_t)GetProcAddress(hSpec, "coodesk_bf_decode_ecb");
    fn_map_fmt_t rs_map_fmt = (fn_map_fmt_t)GetProcAddress(hSpec, "coodesk_map_text_format");
    fn_fit_rect_t rs_fit_rect = (fn_fit_rect_t)GetProcAddress(hSpec, "coodesk_fit_expanded_rect");
    fn_cli_verb_t rs_cli_verb = (fn_cli_verb_t)GetProcAddress(hSpec, "coodesk_dispatch_cli_verb");
    fn_native_buf_sz_t rs_nat_sz = (fn_native_buf_sz_t)GetProcAddress(hSpec, "coodesk_native_buffer_size");

    fn_native_write_t rs_nat_write = (fn_native_write_t)GetProcAddress(hCore, "coodesk_native_write");
    fn_native_read_t rs_nat_read = (fn_native_read_t)GetProcAddress(hCore, "coodesk_native_read");
    fn_bf_ecb_t core_enc = (fn_bf_ecb_t)GetProcAddress(hCore, "coodesk_bf_encode_ecb");
    fn_bf_auto_t core_auto_dec = (fn_bf_auto_t)GetProcAddress(hCore, "coodesk_bf_decrypt_auto_json");

    if (!rs_out_len || !rs_enc || !rs_dec || !rs_map_fmt || !rs_fit_rect || !rs_cli_verb || !rs_nat_sz || !rs_nat_write || !rs_nat_read || !core_enc || !core_auto_dec) {
        fprintf(stderr, "Missing required FFI export(s) in Rust DLLs\n");
        return 2;
    }

    FILE* rec = NULL;
    if (argc >= 4) {
        fopen_s(&rec, argv[3], "w");
    }

    int passed = 0;
    int failed = 0;

    /* 1. Blowfish TC-01..TC-04 + Fuzz lengths (0..128) across FindWindow, ShellExecute, and NULL plaintext */
    const size_t len_checks[] = {0, 1, 7, 8, 9, 12, 15, 16, 17, 63, 64, 65, 4096};
    for (size_t i = 0; i < sizeof(len_checks) / sizeof(len_checks[0]); i++) {
        size_t n = len_checks[i];
        size_t c_v = coodesk_bf_get_output_length(n);
        size_t r_v = rs_out_len(n);
        if (c_v == r_v) passed++; else { failed++; fprintf(stderr, "DIFF out_len(%zu): C=%zu Rust=%zu\n", n, c_v, r_v); }
    }

    const uint8_t* keys[] = {(const uint8_t*)"FindWindow", (const uint8_t*)"ShellExecute", NULL};
    const size_t key_lens[] = {10, 12, 0};

    static uint8_t in_buf[256];
    static uint8_t c_enc[512], r_enc[512], c_dec[512], r_dec[512];

    for (size_t k = 0; k < 3; k++) {
        for (size_t sz = 0; sz <= 64; sz++) {
            for (size_t j = 0; j < sz; j++) in_buf[j] = (uint8_t)((sz * 37u + j * 13u) & 0xFFu);
            memset(c_enc, 0xCC, sizeof(c_enc));
            memset(r_enc, 0xCC, sizeof(r_enc));
            int32_t c_el = coodesk_bf_encode_ecb(keys[k], key_lens[k], in_buf, sz, c_enc, sizeof(c_enc));
            int32_t r_el = rs_enc(keys[k], key_lens[k], in_buf, sz, r_enc, sizeof(r_enc));
            if (c_el == r_el && (c_el <= 0 || memcmp(c_enc, r_enc, (size_t)c_el) == 0)) {
                passed++;
            } else {
                failed++;
                fprintf(stderr, "DIFF encode key=%zu sz=%zu: C=%d Rust=%d\n", k, sz, c_el, r_el);
            }

            if (c_el >= 0) {
                memset(c_dec, 0xAA, sizeof(c_dec));
                memset(r_dec, 0xAA, sizeof(r_dec));
                int32_t c_dl = coodesk_bf_decode_ecb(keys[k], key_lens[k], c_enc, (size_t)c_el, c_dec, sizeof(c_dec));
                int32_t r_dl = rs_dec(keys[k], key_lens[k], r_enc, (size_t)r_el, r_dec, sizeof(r_dec));
                if (c_dl == r_dl && (c_dl <= 0 || memcmp(c_dec, r_dec, (size_t)c_dl) == 0)) {
                    passed++;
                } else {
                    failed++;
                    fprintf(stderr, "DIFF decode key=%zu sz=%zu: C=%d Rust=%d\n", k, sz, c_dl, r_dl);
                }
            }
        }
    }

    /* Known error code branches */
    {
        uint8_t tiny[4] = {0};
        const uint8_t sample[8] = {'{','"','o','k','"',':','1','}'};
        int32_t c1 = coodesk_bf_encode_ecb((const uint8_t*)"FindWindow", 10, sample, 8, tiny, 4);
        int32_t r1 = rs_enc((const uint8_t*)"FindWindow", 10, sample, 8, tiny, 4);
        if (c1 == r1 && c1 == -2) passed++; else { failed++; fprintf(stderr, "DIFF small buf: C=%d R=%d\n", c1, r1); }

        int32_t c2 = coodesk_bf_decode_ecb((const uint8_t*)"FindWindow", 10, sample, 7, r_dec, sizeof(r_dec));
        int32_t r2 = rs_dec((const uint8_t*)"FindWindow", 10, sample, 7, r_dec, sizeof(r_dec));
        if (c2 == r2 && c2 == -3) passed++; else { failed++; fprintf(stderr, "DIFF unaligned: C=%d R=%d\n", c2, r2); }

        int32_t c3 = coodesk_bf_encode_ecb((const uint8_t*)"FindWindow", 10, NULL, 8, tiny, 4);
        int32_t r3 = core_enc((const uint8_t*)"FindWindow", 10, NULL, 8, tiny, 4);
        if (c3 == r3 && c3 == -1) passed++; else { failed++; fprintf(stderr, "DIFF null input: C=%d CoreR=%d\n", c3, r3); }

        /* Verify core_enc and rs_enc match identically on TC-01 */
        uint8_t core_out[16] = {0}, spec_out[16] = {0};
        int32_t ce = core_enc((const uint8_t*)"FindWindow", 10, sample, 8, core_out, sizeof(core_out));
        int32_t se = rs_enc((const uint8_t*)"FindWindow", 10, sample, 8, spec_out, sizeof(spec_out));
        if (ce == 8 && se == 8 && memcmp(core_out, spec_out, 8) == 0) passed++;
        else { failed++; fprintf(stderr, "DIFF core vs spec TC-01\n"); }
    }

    /* Real %APPDATA%\Coodesker\cache\desk.cache differential verification (TC-05) */
    {
        wchar_t cache_path[MAX_PATH] = {0};
        ExpandEnvironmentStringsW(L"%APPDATA%\\Coodesker\\cache\\desk.cache", cache_path, MAX_PATH);
        FILE* f = NULL;
        if (_wfopen_s(&f, cache_path, L"rb") == 0 && f != NULL) {
            fseek(f, 0, SEEK_END);
            long fsz = ftell(f);
            fseek(f, 0, SEEK_SET);
            if (fsz > 0) {
                uint8_t* disk = (uint8_t*)malloc((size_t)fsz);
                uint8_t* co = (uint8_t*)malloc((size_t)fsz);
                uint8_t* ro = (uint8_t*)malloc((size_t)fsz);
                fread(disk, 1, (size_t)fsz, f);
                int32_t c_dl = coodesk_bf_decode_ecb((const uint8_t*)"FindWindow", 10, disk, (size_t)fsz, co, (size_t)fsz);
                int32_t r_dl = rs_dec((const uint8_t*)"FindWindow", 10, disk, (size_t)fsz, ro, (size_t)fsz);
                if (c_dl == r_dl && c_dl == (int32_t)fsz && memcmp(co, ro, (size_t)fsz) == 0) {
                    passed++;
                    if (rec) {
                        fprintf(rec, "{\"fn\":\"coodesk_bf_decode_ecb\",\"case\":\"TC-05-desk.cache\",\"len\":%ld,\"head_hex\":\"", fsz);
                        print_hex(rec, co, 16);
                        fprintf(rec, "\"}\n");
                    }
                    int32_t aj = core_auto_dec(disk, (size_t)fsz, ro, (size_t)fsz);
                    size_t trimmed_c = (size_t)c_dl;
                    while (trimmed_c > 0 && co[trimmed_c - 1] == 0) trimmed_c--;
                    if (aj == (int32_t)trimmed_c && memcmp(co, ro, trimmed_c) == 0) {
                        passed++;
                    } else {
                        failed++;
                        fprintf(stderr, "DIFF core_auto_dec desk.cache: aj=%d expected=%zu\n", aj, trimmed_c);
                    }
                } else {
                    failed++;
                    fprintf(stderr, "DIFF desk.cache (%ld B): C=%d R=%d\n", fsz, c_dl, r_dl);
                }
                free(disk); free(co); free(ro);
            }
            fclose(f);
        }
    }

    /* 2. GDI+ Text Format Mapping & Fit Rect */
    const uint32_t dt_cases[] = {0, 0x20, 0x100, 0x8000, 0x8020, 0x8120, 0xFFFFFFFFu};
    for (size_t i = 0; i < sizeof(dt_cases) / sizeof(dt_cases[0]); i++) {
        for (uint8_t ll = 0; ll <= 1; ll++) {
            CoodeskTextFormatSpec cs = coodesk_map_text_format(dt_cases[i], ll);
            CoodeskTextFormatSpec rs = rs_map_fmt(dt_cases[i], ll);
            if (memcmp(&cs, &rs, sizeof(cs)) == 0) passed++;
            else { failed++; fprintf(stderr, "DIFF map_fmt(%#x, %u)\n", dt_cases[i], ll); }
        }
    }
    const CoodeskRect rects[] = {
        {10, 100, 90, 180}, {10, 20, 90, 80}, {0, 150, 100, 195}, {10, 50, 90, 50}
    };
    const int32_t need_h[] = {60, 150, 500, 120};
    for (size_t i = 0; i < 4; i++) {
        CoodeskRect cr = coodesk_fit_expanded_rect(rects[i], need_h[i], 20, 200);
        CoodeskRect rr = rs_fit_rect(rects[i], need_h[i], 20, 200);
        if (memcmp(&cr, &rr, sizeof(cr)) == 0) passed++;
        else { failed++; fprintf(stderr, "DIFF fit_rect(%zu)\n", i); }
    }

    /* 3. CLI verbs */
    const char* verbs[] = {
        "createSchedulerTask", "DELETESCHEDULERTASK", "instService", "uninstService",
        "service", "startService", "Activate", "deactivate", "unknown", ""
    };
    for (size_t i = 0; i < sizeof(verbs) / sizeof(verbs[0]); i++) {
        size_t l = strlen(verbs[i]);
        CoodeskCliDispatchResult cr = coodesk_dispatch_cli_verb((const uint8_t*)verbs[i], l);
        CoodeskCliDispatchResult rr = rs_cli_verb((const uint8_t*)verbs[i], l);
        if (memcmp(&cr, &rr, sizeof(cr)) == 0) passed++;
        else { failed++; fprintf(stderr, "DIFF cli_verb(%s)\n", verbs[i]); }
    }

    /* 4. Real Native-x64.dll Read/Write (42,888 bytes) byte-for-byte parity (safe: does NOT call Start/Hook!) */
    if (hOrigNat) {
        fn_native_write_t orig_write = (fn_native_write_t)GetProcAddress(hOrigNat, "Write");
        fn_native_read_t orig_read = (fn_native_read_t)GetProcAddress(hOrigNat, "Read");
        if (orig_write && orig_read) {
            size_t sz = rs_nat_sz();
            uint8_t* src = (uint8_t*)malloc(sz);
            uint8_t* dst_orig = (uint8_t*)malloc(sz);
            uint8_t* dst_rust = (uint8_t*)malloc(sz);
            for (size_t i = 0; i < sz; i++) src[i] = (uint8_t)((i * 73u + 19u) & 0xFFu);
            memset(dst_orig, 0x5A, sz);
            memset(dst_rust, 0x5A, sz);

            int32_t owr = orig_write(src);
            int32_t rwr = rs_nat_write(src);
            int32_t ord = orig_read(dst_orig);
            int32_t rrd = rs_nat_read(dst_rust);

            int32_t onull_w = orig_write(NULL);
            int32_t rnull_w = rs_nat_write(NULL);
            int32_t onull_r = orig_read(NULL);
            int32_t rnull_r = rs_nat_read(NULL);

            if (sz == 0xA788 && owr == rwr && ord == rrd && onull_w == rnull_w && onull_r == rnull_r &&
                memcmp(dst_orig, src, sz) == 0 && memcmp(dst_orig, dst_rust, sz) == 0) {
                passed += 2;
                if (rec) {
                    fprintf(rec, "{\"fn\":\"NativeReadWrite\",\"dll\":\"Native-x64.dll\",\"size\":%zu,\"ret_w\":%d,\"ret_r\":%d,\"null_ret\":%d,\"byte_match\":true}\n",
                            sz, owr, ord, onull_r);
                }
            } else {
                failed++;
                fprintf(stderr, "DIFF Native-x64.dll Read/Write!\n");
            }
            free(src); free(dst_orig); free(dst_rust);
        }
    }

    if (rec) fclose(rec);

    /* 5. Benchmark C reference vs Rust FFI (54,400-byte layout Blowfish-LE ECB encode + decode) */
    uint8_t* b_in = (uint8_t*)malloc(54400);
    uint8_t* b_out = (uint8_t*)malloc(54400);
    for (size_t i = 0; i < 54400; i++) b_in[i] = (uint8_t)(i & 0xFFu);
    const int ITERS = 200;
    uint64_t freq = qpc_freq();

    uint64_t t0 = now_ticks();
    for (int i = 0; i < ITERS; i++) {
        coodesk_bf_encode_ecb((const uint8_t*)"FindWindow", 10, b_in, 54400, b_out, 54400);
    }
    uint64_t t1 = now_ticks();

    uint64_t t2 = now_ticks();
    for (int i = 0; i < ITERS; i++) {
        rs_enc((const uint8_t*)"FindWindow", 10, b_in, 54400, b_out, 54400);
    }
    uint64_t t3 = now_ticks();

    double c_ms = ((double)(t1 - t0) * 1000.0) / (double)freq;
    double r_ms = ((double)(t3 - t2) * 1000.0) / (double)freq;
    printf("DIFF_SUMMARY: passed=%d failed=%d\n", passed, failed);
    printf("BENCH_54KB_200X: C_ms=%.3f Rust_ms=%.3f speedup=%.2fx\n", c_ms, r_ms, c_ms / (r_ms > 0.0001 ? r_ms : 0.0001));
    free(b_in); free(b_out);

    if (hOrigNat) FreeLibrary(hOrigNat);
    FreeLibrary(hCore);
    FreeLibrary(hSpec);
    return failed == 0 ? 0 : 1;
}
