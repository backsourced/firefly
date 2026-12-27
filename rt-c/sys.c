/* Printing, panics, math, random numbers, time, args/env, files (via JS imports), stdin,
 * class checks, the threading stubs that make sense on a single-threaded target, and the
 * entry point / JavaScript-facing exports. */
#include "firefly_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#include <time.h>
#include <unistd.h>
#ifdef __wasm__
#include <wasi/api.h>
#endif

/* ---------------------------------------------------------------- output */

static char obuf[1 << 16];
static size_t olen;

static void write_all(int fd, const void *b, size_t n) {
    const char *p = b;
    while (n) {
        ssize_t w = write(fd, p, n);
        if (w <= 0) return;
        p += w;
        n -= (size_t)w;
    }
}
void ff_flush(void) {
    if (olen) write_all(1, obuf, olen);
    olen = 0;
}
void ff_out(const void *b, size_t n) {
    if (olen + n > sizeof obuf) {
        ff_flush();
        if (n > sizeof obuf) {
            write_all(1, b, n);
            return;
        }
    }
    memcpy(obuf + olen, b, n);
    olen += n;
}
void ff_err(const void *b, size_t n) { write_all(2, b, n); }
static void outs(const char *s) { ff_out(s, strlen(s)); }

NORETURN static void die(int code) {
    ff_flush();
    _Exit(code);
}

/* ---------------------------------------------------------------- recovery
 * `__catch(f)` runs a closure and returns 1 if it ended with a runtime error or panic. A `try`
 * that can catch runtime errors runs its body this way (src/faults.rs). Native targets use
 * setjmp/longjmp; on wasm the host does it with a JavaScript exception (web/glue.js), and the
 * shadow stack pointer is put back here. The abandoned frames hold nothing that needs cleanup. */
static char *fault_msg;
static size_t fault_len;
static i64 fault_line;
static i64 thrown; /* the exception on its way to a catch, 0 for other runtime errors */
static int raising; /* an exception object: `thrown` */

#ifdef __wasm__
IMPORT("firefly", "catch") int32_t ffjs_catch(int32_t closure);
/* returns only when no catch is active */
IMPORT("firefly", "fault") void ffjs_fault(void);
i64 firefly_catch(i64 closure) {
    if (closure == 0) return 0;
    void *sp;
    __asm__ volatile("global.get __stack_pointer\nlocal.set %0" : "=r"(sp));
    int32_t r = ffjs_catch((int32_t)closure);
    __asm__ volatile("local.get %0\nglobal.set __stack_pointer" : : "r"(sp));
    return r;
}
#else
#include <setjmp.h>
typedef struct Catch {
    jmp_buf env;
    struct Catch *up;
} Catch;
static Catch *catching;
i64 firefly_catch(i64 closure) {
    volatile i64 keep = closure; /* visible to the collector until the end */
    if (closure == 0) return 0;
    Catch c;
    c.up = catching;
    if (setjmp(c.env)) {
        catching = catching->up;
        return 1;
    }
    catching = &c;
    ((void (*)(i64))(uintptr_t)(*(i64 *)P(keep)))(keep);
    catching = c.up;
    return 0;
}
#endif

/* Jump to the innermost active catch; returns when there is none. */
static void unwind(const char *msg, size_t n, i64 line) {
    static const char dead[] = "deadlock";
    if (n >= sizeof dead - 1 && memcmp(msg, dead, sizeof dead - 1) == 0) return;
    if (n == 13 && memcmp(msg, "out of memory", 13) == 0) return;
#ifndef __wasm__
    if (!catching) return;
#endif
    char *m = malloc(n + 1);
    if (!m) return;
    memcpy(m, msg, n);
    free(fault_msg);
    fault_msg = m;
    fault_len = n;
    fault_line = line;
    if (!raising) thrown = 0;
    raising = 0;
#ifdef __wasm__
    ffjs_fault();
#else
    longjmp(catching->env, 1);
#endif
}
void firefly_keep_exception(i64 e) {
    static int known;
    if (!known) {
        known = 1;
        firefly_gc_add_root((i64)(uintptr_t)&thrown);
    }
    thrown = e;
}
i64 firefly_take_exception(i64 type) {
    (void)type;
    i64 e = thrown;
    thrown = 0;
    return e;
}
i64 firefly_fault_message(void) { return ff_mk_str(fault_msg ? fault_msg : "", fault_len); }
i64 firefly_fault_line(void) { return (fault_line >> 20) == 1 ? 0 : fault_line; }
i64 firefly_panic_message(void) {
    if (fault_line <= 0 || (fault_line >> 20) == 1) return firefly_fault_message();
    char *t = ff_malloc(fault_len + 40);
    memcpy(t, fault_msg, fault_len);
    int k = snprintf(t + fault_len, 40, " (line %lld)", (long long)(fault_line & 0xFFFFF));
    i64 s = ff_mk_str(t, fault_len + (size_t)k);
    free(t);
    return s;
}
/* raise a caught error again */
void firefly_refault(i64 msg, i64 line) {
    size_t n;
    const u8 *p = ff_bytes(msg, &n);
    char *m = ff_malloc(n + 1);
    memcpy(m, p, n);
    m[n] = 0;
    ff_rt_error(line, m);
}

NORETURN void ff_rt_error(i64 line, const char *msg) {
    unwind(msg, strlen(msg), line);
    ff_flush();
    char b[96];
    if (line > 0 && (line >> 20) != 1) snprintf(b, sizeof b, "runtime error (line %lld): ", (long long)(line & 0xFFFFF));
    else snprintf(b, sizeof b, "runtime error: ");
    ff_err(b, strlen(b));
    ff_err(msg, strlen(msg));
    ff_err("\n", 1);
    die(1);
}

static int class_has_id(i64 obj, i64 id) {
    if (obj == 0) return 0;
    i64 vt = *(i64 *)P(obj);
    if (vt == 0) return 0;
    i64 *ids = (i64 *)P(*(i64 *)P(vt));
    i64 n = ids[0];
    for (i64 k = 0; k < n; k++)
        if (ids[1 + k] == id) return 1;
    return 0;
}

i64 firefly_is_instance(i64 obj, i64 id) { return class_has_id(obj, id); }
i64 firefly_class_cast(i64 obj, i64 id, i64 line) {
    if (obj != 0 && !class_has_id(obj, id)) ff_rt_error(line, "invalid class cast: the object is not an instance of the requested type");
    return obj;
}
void firefly_print_int(i64 v) {
    char t[32];
    ff_out(t, (size_t)snprintf(t, sizeof t, "%lld", (long long)v));
}
void firefly_print_uint(i64 v) {
    char t[32];
    ff_out(t, (size_t)snprintf(t, sizeof t, "%llu", (unsigned long long)v));
}
void firefly_print_char(i64 v) {
    char t[8];
    u32 c = (u32)v;
    if (c > 0x10FFFF || (c >= 0xD800 && c <= 0xDFFF)) c = 0xFFFD;
    ff_out(t, ff_utf8_put(c, t));
}
void firefly_print_f32(double v) {
    char t[64];
    ff_out(t, ff_fmt_debug((double)(float)v, 1, t));
}
void firefly_print_float(double v) {
    char t[64];
    ff_out(t, ff_fmt_debug(v, 0, t));
}
void firefly_print_bool(i64 v) { outs(v & 1 ? "true" : "false"); }
void firefly_print_str(i64 s) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    ff_out(p, n);
}
void firefly_print_sp(void) { ff_out(" ", 1); }
void firefly_print_nl(void) { ff_out("\n", 1); }
void firefly_flush(void) { ff_flush(); }
void firefly_panic(i64 msg, i64 line) {
    {
        size_t n;
        const u8 *p = ff_bytes(msg, &n);
        unwind((const char *)p, n, line);
    }
    ff_flush();
    char b[64];
    snprintf(b, sizeof b, "panic (line %lld): ", (long long)(line & 0xFFFFF));
    ff_err(b, strlen(b));
    size_t n;
    const u8 *p = ff_bytes(msg, &n);
    /* lossy UTF-8, like Rust's text() */
    size_t i = 0;
    char t[8];
    while (i < n) {
        size_t j = i;
        u32 c = (u32)ff_utf8_next(p, n, &j);
        if (c == 0xFFFD) ff_err(t, ff_utf8_put(c, t));
        else ff_err(p + i, j - i);
        i = j;
    }
    ff_err("\n", 1);
    die(1);
}
/* stack traces are not recorded on the wasm target: an uncaught exception prints its message */
void firefly_panic_uncaught(i64 msg, i64 line) {
    raising = 1;
    firefly_panic(msg, line);
}
void firefly_trace_throw(void) {}
void firefly_panic_bounds(i64 idx, i64 len, i64 line) {
    char b[128];
    snprintf(b, sizeof b, "index %lld is out of bounds for length %lld", (long long)idx, (long long)len);
    ff_rt_error(line, b);
}
void firefly_panic_div(i64 line) { ff_rt_error(line, "integer division by zero"); }
/* `code`: the operator (+ - * / **), the bits of the type (0: int) from bit 4, unsigned at bit 12 */
void firefly_panic_overflow(i64 a, i64 b, i64 code, i64 line) {
    static const char *const ops[] = {"+", "-", "*", "/", "**"};
    int op = (int)(code & 15), bits = (int)(code >> 4 & 255), u = (int)(code >> 12 & 1);
    const char *o = ops[op > 4 ? 4 : op];
    char sa[32], sb[32], m[200];
    if (u) {
        snprintf(sa, sizeof sa, "%llu", (unsigned long long)a);
        snprintf(sb, sizeof sb, "%llu", (unsigned long long)b);
    } else {
        snprintf(sa, sizeof sa, "%lld", (long long)a);
        snprintf(sb, sizeof sb, b < 0 ? "(%lld)" : "%lld", (long long)b);
    }
    int n = op == 1 && a == 0 ? snprintf(m, sizeof m, "integer overflow: -%s does not fit in ", sb)
                              : snprintf(m, sizeof m, "integer overflow: %s %s %s does not fit in ", sa, o, sb);
    n += bits ? snprintf(m + n, sizeof m - (size_t)n, "%c%d", u ? 'u' : 'i', bits) : snprintf(m + n, sizeof m - (size_t)n, "int");
    if (op < 3) snprintf(m + n, sizeof m - (size_t)n, " (`%s%%` wraps around instead)", o);
    ff_rt_error(line, m);
}
void firefly_panic_noreturn(i64 line) { ff_rt_error(line, "function ended without returning a value"); }
void firefly_panic_match(i64 line) { ff_rt_error(line, "no match arm matched the value"); }
/* the closure to call when the program ends (`at_exit`) */
static i64 exit_hook = 0;
void firefly_set_exit_hook(i64 f) { exit_hook = f; }
void ff_run_exit_hook(void) {
    i64 f = exit_hook;
    exit_hook = 0;
    if (f) ((void (*)(i64))(uintptr_t)(*(i64 *)P(f)))(f);
}
void firefly_exit(i64 code) {
    ff_run_exit_hook();
    die((int)code);
}
i64 firefly_ipow(i64 base, i64 exp, i64 line) {
    if (exp < 0) ff_rt_error(line, "negative exponent in integer power (use float operands)");
    i64 b = base, r = 1;
    u64 e = (u64)exp;
    while (e > 0) {
        if (e & 1 && __builtin_mul_overflow(r, b, &r)) firefly_panic_overflow(base, exp, 4, line);
        e >>= 1;
        if (e > 0 && __builtin_mul_overflow(b, b, &b)) firefly_panic_overflow(base, exp, 4, line);
    }
    return r;
}
double firefly_sin(double x) { return ff_m_sin(x); }
double firefly_cos(double x) { return ff_m_cos(x); }
double firefly_tan(double x) { return ff_m_tan(x); }
double firefly_asin(double x) { return ff_m_asin(x); }
double firefly_acos(double x) { return ff_m_acos(x); }
double firefly_atan(double x) { return ff_m_atan(x); }
double firefly_sinh(double x) { return ff_m_sinh(x); }
double firefly_cosh(double x) { return ff_m_cosh(x); }
double firefly_tanh(double x) { return ff_m_tanh(x); }
double firefly_exp(double x) { return ff_m_exp(x); }
double firefly_ln(double x) { return ff_m_log(x); }
double firefly_log10(double x) { return ff_m_log10(x); }
double firefly_round(double x) { return round(x); }
double firefly_cbrt(double x) { return ff_m_cbrt(x); }
double firefly_pow(double a, double b) { return ff_m_pow(a, b); }
double firefly_atan2(double a, double b) { return ff_m_atan2(a, b); }
double firefly_hypot(double a, double b) { return ff_m_hypot(a, b); }
double firefly_fmod(double a, double b) { return fmod(a, b); }

static u64 rng = 0x9E3779B97F4A7C15ull;
double firefly_rand(void) {
    u64 x = rng;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    rng = x;
    u64 v = x * 0x2545F4914F6CDD1Dull;
    return (double)(v >> 11) / (double)((u64)1 << 53);
}
void firefly_seed(i64 n) { rng = ((u64)n ^ 0x9E3779B97F4A7C15ull) | 1; }

static double now_real(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec / 1e9;
}
static i64 mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (i64)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static i64 start_ns = -1;
double firefly_clock(void) { return now_real(); }
i64 firefly_now_ms(void) {
    if (start_ns < 0) start_ns = mono_ns();
    return (mono_ns() - start_ns) / 1000000;
}
i64 firefly_unix_time_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (i64)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}
i64 firefly_cpu_count(void) { return 1; }
i64 firefly_stop_requested(void) { return 0; }

#ifdef __wasm__ /* native targets: rt-c/native.c */
/* ------------------------------------------------------------ args / env */

static char **argv_;
static size_t argc_;
static void load_args(void) {
    if (argv_) return;
    __wasi_size_t n = 0, sz = 0;
    if (__wasi_args_sizes_get(&n, &sz) != 0 || n == 0) {
        argv_ = calloc(1, sizeof(char *));
        argc_ = 0;
        return;
    }
    char **v = calloc(n + 1, sizeof(char *));
    char *buf = ff_malloc(sz ? sz : 1);
    if (__wasi_args_get((uint8_t **)v, (uint8_t *)buf) != 0) n = 1;
    argv_ = v + 1; /* skip the program name */
    argc_ = n - 1;
}
i64 firefly_args_count(void) {
    load_args();
    return (i64)argc_;
}
i64 firefly_arg(i64 i) {
    load_args();
    if (i < 0 || (u64)i >= argc_) return 0;
    ff_gc_poll();
    return ff_mk_str(argv_[i], strlen(argv_[i]));
}
i64 firefly_args(void) {
    load_args();
    ff_gc_poll();
    i64 l = ff_list_new(1);
    for (size_t k = 0; k < argc_; k++) ff_list_push(l, ff_mk_str(argv_[k], strlen(argv_[k])));
    return l;
}
i64 firefly_env_var(i64 name) {
    size_t n;
    const u8 *p = ff_bytes(name, &n);
    if (n == 0 || memchr(p, '=', n) || memchr(p, 0, n)) return 0;
    char *z = ff_malloc(n + 1);
    memcpy(z, p, n);
    z[n] = 0;
    const char *v = getenv(z);
    free(z);
    if (!v) return 0;
    ff_gc_poll();
    return ff_mk_str(v, strlen(v));
}

#endif

/* ------------------------------------------------------------------ stdin */

static char ibuf[4096];
static size_t ipos, ilen;
static int ieof;
static int getb(void) {
    if (ipos == ilen) {
        if (ieof) return -1;
        ssize_t r = read(0, ibuf, sizeof ibuf);
        if (r <= 0) {
            ieof = 1;
            return -1;
        }
        ipos = 0;
        ilen = (size_t)r;
    }
    return (u8)ibuf[ipos++];
}
i64 firefly_read_line(void) {
    ff_flush();
    Buf b = {0};
    int c, any = 0;
    while ((c = getb()) >= 0) {
        any = 1;
        char ch = (char)c;
        buf_put(&b, &ch, 1);
        if (c == '\n') break;
    }
    if (!any) return 0;
    while (b.n && (b.p[b.n - 1] == '\n' || b.p[b.n - 1] == '\r')) b.n--;
    ff_gc_poll();
    i64 r = ff_mk_str(b.p, b.n);
    buf_free(&b);
    return r;
}

#ifdef __wasm__ /* native targets: rt-c/native.c */
/* ------------------------------------------------- files (JavaScript side) */

IMPORT("firefly", "file_read") int32_t ffjs_file_read(const void *path, int32_t plen);
IMPORT("firefly", "file_take") void ffjs_file_take(void *dst);
IMPORT("firefly", "file_write") int32_t ffjs_file_write(const void *path, int32_t plen, const void *data, int32_t dlen, int32_t append);
IMPORT("firefly", "file_exists") int32_t ffjs_file_exists(const void *path, int32_t plen);
IMPORT("firefly", "last_error") int32_t ffjs_last_error(void *dst, int32_t cap);

static char last_err[512];
static size_t last_err_len;
static void grab_error(void) {
    int32_t n = ffjs_last_error(last_err, sizeof last_err);
    last_err_len = n < 0 ? 0 : (size_t)n > sizeof last_err ? sizeof last_err : (size_t)n;
}
i64 firefly_read_file(i64 path) {
    size_t pn;
    const u8 *pp = ff_bytes(path, &pn);
    int32_t n = ffjs_file_read(pp, (int32_t)pn);
    if (n < 0) {
        grab_error();
        return 0;
    }
    ff_gc_poll();
    char *s = ff_alloc(8 + (size_t)n, 0);
    *(i64 *)s = n;
    ffjs_file_take(s + 8);
    return W(s);
}
i64 firefly_write_file(i64 path, i64 content, i64 append) {
    size_t pn, cn;
    const u8 *pp = ff_bytes(path, &pn), *cp = ff_bytes(content, &cn);
    if (ffjs_file_write(pp, (int32_t)pn, cp, (int32_t)cn, append != 0)) return 1;
    grab_error();
    return 0;
}
i64 firefly_cpu_arch(void) { return ff_mk_str("wasm32", 6); }
i64 firefly_os_name(void) { return ff_mk_str("web", 3); }
i64 firefly_file_exists(i64 path) {
    size_t pn;
    const u8 *pp = ff_bytes(path, &pn);
    return ffjs_file_exists(pp, (int32_t)pn) != 0;
}
i64 firefly_last_error(void) {
    ff_gc_poll();
    return ff_mk_str(last_err, last_err_len);
}

#endif

/* ------------------------------------------- threads: single-threaded target */

void firefly_thread_sleep_ms(i64 ms) {
    if (ms <= 0) return;
#ifdef _WIN32
    extern void ff_win_sleep(i64);
    ff_win_sleep(ms);
    return;
#endif
    struct timespec ts = {(time_t)(ms / 1000), (long)(ms % 1000) * 1000000};
    nanosleep(&ts, 0);
}
i64 firefly_thread_current(void) { return 0; }
void firefly_thread_yield(void) {}

#ifdef __wasm__ /* native targets: rt-c/native.c */
/* ------------------------------------------------- entry and JS-facing API */

extern void firefly_user_main(void);

EXPORT("firefly_main") int32_t firefly_main(void) {
    if (start_ns < 0) start_ns = mono_ns();
    firefly_user_main();
    ff_run_exit_hook();
    ff_flush();
    ff_gc_report();
    return 0;
}
/* a new string of `len` bytes; JS writes the bytes at ptr + 8. Never collects. */
EXPORT("ff_str_new") int32_t ff_str_new(int32_t len) {
    char *p = ff_alloc((size_t)(len < 0 ? 0 : len) + 8, 0);
    *(i64 *)p = len < 0 ? 0 : len;
    return (int32_t)(uintptr_t)p;
}
EXPORT("ff_pin") void ff_pin(int32_t p) { ff_root_add((i64)(uint32_t)p); }
EXPORT("ff_unpin") void ff_unpin(int32_t p) { ff_root_remove((i64)(uint32_t)p); }
EXPORT("ff_gc") void ff_gc(void) { firefly_gc_collect(); }
EXPORT("ff_heap") double ff_heap(void) { return (double)ff_heap_bytes(); }
EXPORT("ff_flush") void ff_flush_export(void) { ff_flush(); }
/* Call a Firefly `fn() -> void` closure (layout [fnptr, captures...], called as fnptr(closure)).
 * Hosts use it for callbacks, e.g. the DOM UI backend running a view closure once per frame
 * (see web/ui.js). The caller keeps the closure pinned (ff_pin) while it holds it. */
EXPORT("ff_call_closure0") void ff_call_closure0(int32_t c) {
    i64 clo = (i64)(uint32_t)c;
    ((void (*)(i64))(uintptr_t)(*(i64 *)P(clo)))(clo);
}
#endif
/* local time zone offset in minutes (std/time.ffx); browsers and cross targets: UTC */
i64 firefly_local_offset_min(i64 secs) { (void)secs; return 0; }
