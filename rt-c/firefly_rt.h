/* Firefly runtime for WebAssembly (C implementation of the Rust runtime in rt/).
 *
 * Compiled with `zig cc -target wasm32-wasi`. Every value crosses the boundary to generated
 * code as i64 (integers, raw bits, pointers zero-extended from 32 bits) or double, exactly
 * like the native runtime; heap layouts are identical (8-byte slots).
 *
 * GC contract (see gc.c): a collection only happens when a runtime entry point polls
 * (`ff_gc_poll`) *before* it allocates anything, so runtime C code never has to root its
 * own temporaries: all live pointers at a poll are in the generated code's shadow-stack
 * root slots, in registered globals or reachable from them. */
#ifndef FIREFLY_RT_H
#define FIREFLY_RT_H
#include <stdint.h>
#include <stddef.h>
#include <string.h>

typedef int64_t i64;
typedef uint64_t u64;
typedef uint32_t u32;
typedef uint8_t u8;

#define P(x) ((char *)(uintptr_t)(x))
#define W(x) ((i64)(uintptr_t)(x))
#define NORETURN __attribute__((noreturn))
#define EXPORT(n) __attribute__((export_name(n), used))
#define IMPORT(m, n) __attribute__((import_module(m), import_name(n)))

/* gc.c */
void ff_gc_poll(void);
void *ff_malloc(size_t n); /* malloc that stops the program when there is no memory (WebAssembly does not trap at address 0) */
void *ff_alloc(u64 size, int scan); /* zeroed; never collects. 64 bits also where size_t has 32: a size shall not wrap */
void ff_gc_collect(void);
i64 ff_heap_bytes(void);
extern int ff_gc_inhibit;
void ff_root_add(i64 p);
void ff_root_remove(i64 p);
void firefly_gc_collect(void);
void ff_gc_report(void); /* FIREFLY_GC_STATS=1 summary on stderr */
/* write barrier (incremental marking): call before overwriting a pointer slot of a heap object */
extern volatile i64 firefly_gc_marking;
void ff_gc_shade(i64 w);
static inline void ff_wb(const void *slot) {
    if (firefly_gc_marking) {
        i64 old;
        memcpy(&old, slot, 8);
        ff_gc_shade(old);
    }
}

/* text.c */
i64 ff_mk_str(const void *b, size_t n);
void ff_text_forget(void);
/* String header: byte length in the low 48 bits, and whether the text is plain ASCII (see
 * rt/src/text.rs). A string made without either flag is looked at when it is first needed. */
#define FF_ASCII ((i64)1 << 62)
#define FF_WIDE ((i64)1 << 61)
#define FF_LEN (((i64)1 << 48) - 1)
static inline const u8 *ff_bytes(i64 s, size_t *n) {
    if (s == 0) {
        *n = 0;
        return (const u8 *)"";
    }
    *n = (size_t)(*(i64 *)P(s) & FF_LEN);
    return (const u8 *)P(s) + 8;
}
size_t ff_fmt_debug(double v, int is_f32, char *out); /* Rust `{:?}` of f64 / f32 */
int ff_utf8_next(const u8 *s, size_t n, size_t *i);  /* lossy decode: U+FFFD on errors */
size_t ff_utf8_put(u32 c, char *out);

/* fmath.c: correctly rounded / glibc-compatible libm replacements */
double ff_m_sin(double), ff_m_cos(double), ff_m_tan(double), ff_m_asin(double), ff_m_acos(double), ff_m_atan(double);
double ff_m_atan2(double, double), ff_m_sinh(double), ff_m_cosh(double), ff_m_tanh(double), ff_m_exp(double);
double ff_m_log(double), ff_m_log10(double), ff_m_cbrt(double), ff_m_pow(double, double), ff_m_hypot(double, double);

/* sys.c */
NORETURN void ff_rt_error(i64 line, const char *msg);
void firefly_panic_overflow(i64 a, i64 b, i64 code, i64 line);
void ff_out(const void *b, size_t n);
void ff_err(const void *b, size_t n);
void ff_flush(void);

/* coll.c */
void firefly_gc_add_root(i64 addr);
i64 ff_list_new(i64 flags);         /* never collects */
void ff_list_push(i64 l, i64 v);     /* never collects */

/* growable byte buffer (malloc, not GC) */
typedef struct {
    char *p;
    size_t n, cap;
} Buf;
void buf_put(Buf *b, const void *s, size_t n);
static inline void buf_puts(Buf *b, const char *s) { buf_put(b, s, strlen(s)); }
static inline void buf_free(Buf *b) {
    extern void free(void *);
    free(b->p);
    b->p = 0;
    b->n = b->cap = 0;
}
#endif
