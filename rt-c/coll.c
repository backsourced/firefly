/* Arrays, lists and maps (same layouts as rt/src/coll.rs).
 * Array: [len][elements...]   (compact: 1/2/4/8-byte elements; flags bits 8..15 = element size)   List: [len][cap][data ptr][flags]   Map: MapObj below. */
#ifdef _WIN32
#define _CRT_RAND_S
#endif
#include "firefly_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#ifndef _WIN32
#include <unistd.h>
#endif
#ifdef __APPLE__
#include <sys/random.h>
#endif

#define RD(p, w) (((i64 *)P(p))[w])

static i64 flag_esz(i64 flags) {
    i64 e = (flags >> 8) & 0xff;
    return e ? e : 8;
}

static i64 new_arr_sized(i64 n, int scan, i64 esz) {
    i64 p = W(ff_alloc((8 + (u64)n * (u64)esz + 7) & ~(u64)7, scan));
    RD(p, 0) = n;
    return p;
}

static i64 new_arr(i64 n, int scan) {
    i64 p = W(ff_alloc(8 + (u64)n * 8, scan));
    RD(p, 0) = n;
    return p;
}

static NORETURN void mismatch(i64 line, i64 n, i64 m) {
    char b[96];
    snprintf(b, sizeof b, "array length mismatch: %lld vs %lld", (long long)n, (long long)m);
    ff_rt_error(line, b);
}

i64 firefly_arr_new(i64 n, i64 flags, i64 line) {
    char b[96];
    if (n < 0) {
        snprintf(b, sizeof b, "cannot create an array of negative length %lld", (long long)n);
        ff_rt_error(line, b);
    }
    if (n > ((i64)1 << 36)) {
        snprintf(b, sizeof b, "array length %lld is too large", (long long)n);
        ff_rt_error(line, b);
    }
    if (n > ((i64)1 << 28)) ff_rt_error(line, "out of memory");
    ff_gc_poll();
    return new_arr_sized(n, flags & 1, flag_esz(flags));
}
i64 firefly_arr_copy(i64 a, i64 flags) {
    ff_gc_poll();
    i64 n = RD(a, 0), esz = flag_esz(flags);
    i64 o = new_arr_sized(n, flags & 1, esz);
    memcpy(P(o) + 8, P(a) + 8, (size_t)(n * esz));
    return o;
}

/* `at`, once `n` bytes are known to lie there in the array. */
static i64 part(i64 a, i64 at, i64 n, i64 line) {
    i64 len = RD(a, 0);
    if (at < 0 || n < 0 || at > len - n) {
        char b[160];
        snprintf(b, sizeof b, "%lld bytes at position %lld are out of bounds: the length is %lld", (long long)n, (long long)at, (long long)len);
        ff_rt_error(line, b);
    }
    return at;
}
void firefly_bytes_copy(i64 a, i64 from, i64 b, i64 at, i64 n, i64 line) {
    memmove(P(b) + 8 + part(b, at, n, line), P(a) + 8 + part(a, from, n, line), (size_t)n);
}
void firefly_bytes_put_text(i64 b, i64 at, i64 s, i64 line) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    memcpy(P(b) + 8 + part(b, at, (i64)n, line), p, n);
}
i64 firefly_bytes_text(i64 a, i64 from, i64 n, i64 line) {
    from = part(a, from, n, line);
    ff_gc_poll();
    return ff_mk_str(P(a) + 8 + from, (size_t)n);
}

static double fop(int op, double x, double y) {
    switch (op) {
    case 0: return x + y;
    case 1: return x - y;
    case 2: return x * y;
    default: return x / y;
    }
}
static i64 iop(int op, i64 x, i64 y, i64 line) {
    i64 r;
    switch (op) {
    case 0:
        if (__builtin_add_overflow(x, y, &r)) firefly_panic_overflow(x, y, 0, line);
        return r;
    case 1:
        if (__builtin_sub_overflow(x, y, &r)) firefly_panic_overflow(x, y, 1, line);
        return r;
    case 2:
        if (__builtin_mul_overflow(x, y, &r)) firefly_panic_overflow(x, y, 2, line);
        return r;
    default:
        if (y == 0) ff_rt_error(line, "integer division by zero");
        if (y == -1 && x == INT64_MIN) firefly_panic_overflow(x, y, 3, line);
        return x / y;
    }
}
static double F(i64 arr, i64 i) {
    double d;
    memcpy(&d, P(arr) + 8 + 8 * i, 8);
    return d;
}
static void SF(i64 arr, i64 i, double d) { memcpy(P(arr) + 8 + 8 * i, &d, 8); }

i64 firefly_arr_aa_f(i64 op, i64 a, i64 b, i64 line) {
    i64 n = RD(a, 0), m = RD(b, 0);
    if (n != m) mismatch(line, n, m);
    ff_gc_poll();
    i64 o = new_arr(n, 0);
    for (i64 i = 0; i < n; i++) SF(o, i, fop((int)op, F(a, i), F(b, i)));
    return o;
}
i64 firefly_arr_aa_i(i64 op, i64 a, i64 b, i64 line) {
    i64 n = RD(a, 0), m = RD(b, 0);
    if (n != m) mismatch(line, n, m);
    ff_gc_poll();
    i64 o = new_arr(n, 0);
    for (i64 i = 0; i < n; i++) RD(o, 1 + i) = iop((int)op, RD(a, 1 + i), RD(b, 1 + i), line);
    return o;
}
i64 firefly_arr_as_f(i64 op, i64 a, double s, i64 line) {
    (void)line;
    ff_gc_poll();
    i64 n = RD(a, 0), o = new_arr(n, 0);
    for (i64 i = 0; i < n; i++) SF(o, i, fop((int)op, F(a, i), s));
    return o;
}
i64 firefly_arr_sa_f(i64 op, double s, i64 a, i64 line) {
    (void)line;
    ff_gc_poll();
    i64 n = RD(a, 0), o = new_arr(n, 0);
    for (i64 i = 0; i < n; i++) SF(o, i, fop((int)op, s, F(a, i)));
    return o;
}
i64 firefly_arr_as_i(i64 op, i64 a, i64 s, i64 line) {
    ff_gc_poll();
    i64 n = RD(a, 0), o = new_arr(n, 0);
    for (i64 i = 0; i < n; i++) RD(o, 1 + i) = iop((int)op, RD(a, 1 + i), s, line);
    return o;
}
i64 firefly_arr_sa_i(i64 op, i64 s, i64 a, i64 line) {
    ff_gc_poll();
    i64 n = RD(a, 0), o = new_arr(n, 0);
    for (i64 i = 0; i < n; i++) RD(o, 1 + i) = iop((int)op, s, RD(a, 1 + i), line);
    return o;
}
double firefly_sum_f(i64 a) {
    double s = 0.0;
    for (i64 i = 0, n = RD(a, 0); i < n; i++) s += F(a, i);
    return s;
}
i64 firefly_sum_i(i64 a, i64 line) {
    /* halves: no step overflows, only the end result can */
    i64 hi = 0, r;
    u64 lo = 0;
    for (i64 i = 0, n = RD(a, 0); i < n; i++) {
        i64 x = RD(a, 1 + i);
        hi += x >> 32;
        lo += (u64)x & 0xFFFFFFFFu;
    }
    hi += (i64)(lo >> 32);
    if (hi < INT32_MIN || hi > INT32_MAX) ff_rt_error(line, "integer overflow: the sum does not fit in int");
    r = (i64)((u64)hi << 32 | (lo & 0xFFFFFFFFu));
    return r;
}
double firefly_dot_f(i64 a, i64 b, i64 line) {
    i64 n = RD(a, 0), k = RD(b, 0);
    if (n != k) mismatch(line, n, k);
    double s = 0.0;
    for (i64 i = 0; i < n; i++) s += F(a, i) * F(b, i);
    return s;
}
i64 firefly_dot_i(i64 a, i64 b, i64 line) {
    i64 n = RD(a, 0), k = RD(b, 0);
    if (n != k) mismatch(line, n, k);
    i64 s = 0, p;
    for (i64 i = 0; i < n; i++) {
        if (__builtin_mul_overflow(RD(a, 1 + i), RD(b, 1 + i), &p) || __builtin_add_overflow(s, p, &s)) {
            ff_rt_error(line, "integer overflow: the dot product does not fit in int");
        }
    }
    return s;
}

/* ------------------------------------------------------------------ lists */

/* ff_list_new / ff_list_push never collect (for use inside runtime functions) */
/* flags: bit 0 = look for pointers, bits 8..16 = the bytes of an element that is a value with several
 * fields (0: every element is one word); such values come and go as the address of a copy */
#define FLAT(l) (RD(l, 3) & 0xff00)
#define WORDS(l) (FLAT(l) ? (RD(l, 3) >> 8 & 0xff) / 8 : 1)
#define ELEM(l, i) ((i64 *)P(RD(l, 2)) + (i) * WORDS(l))
i64 ff_list_new(i64 flags) {
    i64 l = W(ff_alloc(32, 1));
    RD(l, 3) = flags & 0xff01;
    return l;
}
i64 firefly_list_new(i64 flags) {
    ff_gc_poll();
    return ff_list_new(flags);
}
static void list_push(i64 l, i64 v, int poll) {
    i64 len = RD(l, 0), cap = RD(l, 1);
    if (len == cap) {
        if (poll) ff_gc_poll();
        i64 ncap = cap == 0 ? 4 : cap * 2;
        i64 nd = W(ff_alloc((u64)ncap * 8 * WORDS(l), RD(l, 3) & 1));
        if (len > 0) memcpy(P(nd), P(RD(l, 2)), (size_t)len * 8 * WORDS(l));
        ff_wb(&RD(l, 2)); /* the old buffer was copied into an unscanned new one */
        RD(l, 2) = nd;
        RD(l, 1) = ncap;
    }
    if (FLAT(l)) memcpy(ELEM(l, len), P(v), 8 * WORDS(l));
    else ((i64 *)P(RD(l, 2)))[len] = v;
    RD(l, 0) = len + 1;
}
void ff_list_push(i64 l, i64 v) { list_push(l, v, 0); }
void firefly_list_push(i64 l, i64 v) { list_push(l, v, 1); }
void firefly_list_reserve(i64 l, i64 n) {
    if (n > (i64)1 << 36) { /* the size in bytes has to fit in 64 bits */
        char b[96];
        snprintf(b, sizeof b, "a list cannot have room for %lld elements", (long long)n);
        ff_rt_error(0, b);
    }
    if (n <= RD(l, 1)) return;
    if ((u64)n > SIZE_MAX / 16 / WORDS(l)) ff_rt_error(0, "out of memory"); /* (32-bit sizes in WebAssembly) */
    ff_gc_poll();
    i64 len = RD(l, 0);
    i64 nd = W(ff_alloc((u64)n * 8 * WORDS(l), RD(l, 3) & 1));
    if (len > 0) memcpy(P(nd), P(RD(l, 2)), (size_t)len * 8 * WORDS(l));
    ff_wb(&RD(l, 2));
    RD(l, 2) = nd;
    RD(l, 1) = n;
}
void firefly_list_extend(i64 l, i64 other) {
    i64 len = RD(l, 0), more = RD(other, 0), cap = RD(l, 1);
    if (more == 0) return;
    if (len + more > cap) firefly_list_reserve(l, len + more > cap * 2 ? len + more : cap * 2);
    memcpy(ELEM(l, len), P(RD(other, 2)), (size_t)more * 8 * WORDS(l));
    RD(l, 0) = len + more;
}
/* `n` elements of `other` from `from` on, which the caller has checked */
void firefly_list_extend_part(i64 l, i64 other, i64 from, i64 n) {
    i64 len = RD(l, 0), cap = RD(l, 1), have = RD(other, 0);
    if (from < 0 || n <= 0 || n > have || from > have - n) return;
    if (len + n > cap) firefly_list_reserve(l, len + n > cap * 2 ? len + n : cap * 2);
    memcpy(ELEM(l, len), ELEM(other, from), (size_t)n * 8 * WORDS(l));
    RD(l, 0) = len + n;
}
void firefly_list_filled(i64 l, i64 n) { RD(l, 0) = n; }
i64 firefly_list_copy(i64 l) {
    ff_gc_poll();
    i64 out = ff_list_new(RD(l, 3));
    i64 n = RD(l, 0);
    if (n > 0) {
        i64 d = W(ff_alloc((u64)n * 8 * WORDS(l), RD(l, 3) & 1));
        memcpy(P(d), P(RD(l, 2)), (size_t)n * 8 * WORDS(l));
        RD(out, 2) = d;
        RD(out, 1) = n;
        RD(out, 0) = n;
    }
    return out;
}
volatile i64 firefly_multi; /* one thread only: stays 0 */
/* the collector here has no windows: they stay empty, and compiled code calls firefly_alloc */
i64 firefly_win[64 * 4];
i64 firefly_gc_born;
/* 0: the library's own merge sort does it, which keeps these builds small */
i64 firefly_list_sort(i64 l, i64 kind) {
    (void)l;
    (void)kind;
    return 0;
}
i64 firefly_list_pop(i64 l, i64 line) {
    i64 len = RD(l, 0);
    if (len == 0) ff_rt_error(line, "pop from an empty list");
    i64 *d = (i64 *)P(RD(l, 2));
    i64 v = d[len - 1];
    ff_wb(&d[len - 1]);
    d[len - 1] = 0;
    RD(l, 0) = len - 1;
    return v;
}
void firefly_list_insert(i64 l, i64 i, i64 v, i64 line) {
    i64 len = RD(l, 0);
    if (i < 0 || i > len) {
        char b[128];
        snprintf(b, sizeof b, "insert index %lld is out of bounds for list of length %lld", (long long)i, (long long)len);
        ff_rt_error(line, b);
    }
    if (len == RD(l, 1)) firefly_list_reserve(l, len == 0 ? 4 : len * 2);
    memmove(ELEM(l, i + 1), ELEM(l, i), (size_t)(len - i) * 8 * WORDS(l));
    if (FLAT(l)) memcpy(ELEM(l, i), P(v), 8 * WORDS(l));
    else *ELEM(l, i) = v;
    RD(l, 0) = len + 1;
}
/* take element `i` out; the others move down to its place, where the collector may have been already */
static void list_take(i64 l, i64 i, i64 *to, i64 line) {
    i64 len = RD(l, 0), w = WORDS(l);
    if (i < 0 || i >= len) {
        char b[128];
        snprintf(b, sizeof b, "remove index %lld is out of bounds for list of length %lld", (long long)i, (long long)len);
        ff_rt_error(line, b);
    }
    memcpy(to, ELEM(l, i), 8 * w);
    if (RD(l, 3) & 1)
        for (i64 k = 0; k < w; k++) {
            ff_wb(ELEM(l, i) + k);
            /* the collector looks at 2048 words at a time (PIECE in gc.c): these move from a piece it
             * may not have seen yet to one it has */
            for (i64 b = 2048; b + k < len * w; b += 2048)
                if (b + k >= i * w) ff_wb((i64 *)P(RD(l, 2)) + b + k);
        }
    memmove(ELEM(l, i), ELEM(l, i + 1), (size_t)(len - 1 - i) * 8 * w);
    memset(ELEM(l, len - 1), 0, 8 * w);
    RD(l, 0) = len - 1;
}
i64 firefly_list_remove(i64 l, i64 i, i64 line) {
    i64 v;
    list_take(l, i, &v, line);
    return v;
}
i64 firefly_list_remove_value(i64 l, i64 i, i64 line) {
    ff_gc_poll();
    i64 out = W(ff_alloc(8 * WORDS(l), RD(l, 3) & 1));
    list_take(l, i, (i64 *)P(out), line);
    return out;
}
i64 firefly_list_pop_value(i64 l, i64 line) {
    if (RD(l, 0) == 0) ff_rt_error(line, "pop from an empty list");
    return firefly_list_remove_value(l, RD(l, 0) - 1, line);
}
/* a list of copies (the keys or values of a map) as a list of the values themselves */
i64 firefly_list_of_values(i64 boxes, i64 flags) {
    ff_gc_poll();
    i64 l = ff_list_new(flags);
    for (i64 i = 0; i < RD(boxes, 0); i++) ff_list_push(l, *ELEM(boxes, i));
    return l;
}
void firefly_list_clear(i64 l) {
    RD(l, 0) = 0;
    RD(l, 1) = 0;
    ff_wb(&RD(l, 2));
    RD(l, 2) = 0;
}

/* ------------------------------------------------------------------- maps */

typedef struct {
    i64 len, used, cap_e, cap_i, keys, vals, live, idx, kind, kptr, vptr;
    i64 version; /* counts the changes: `equals` and `hash` of a key may change the map they are in */
} MapObj;
#define M(p) ((MapObj *)P(p))

static u64 splitmix(u64 x) {
    x += 0x9E3779B97F4A7C15ull;
    x = (x ^ (x >> 30)) * 0xBF58476D1CE4E5B9ull;
    x = (x ^ (x >> 27)) * 0x94D049BB133111EBull;
    return x ^ (x >> 31);
}
typedef struct {
    i64 (*hash)(i64, i64);
    i64 (*eq)(i64, i64, i64);
} KeyFns;
#define KEY_FNS(kind) ((KeyFns *)P((kind) >> 8))
/* Different in every run. Without it, whoever chooses the keys (names in a form, say) can choose
 * them so that all land in one place, and every search goes through all of them. */
static u64 seed(void) {
    static u64 s;
    if (!s) {
#ifdef _WIN32
        unsigned a = 0, b = 0;
        rand_s(&a);
        rand_s(&b);
        s = (u64)a << 32 | b;
#else
        if (getentropy(&s, sizeof s) != 0) s = splitmix((u64)time(NULL) ^ (u64)W(&s));
#endif
        s |= 1;
    }
    return s;
}
/* a round of a hash: both halves of the 128-bit product, so no bits are lost */
static u64 fold(u64 a, u64 b) {
    unsigned __int128 r = (unsigned __int128)a * b;
    return (u64)r ^ (u64)(r >> 64);
}
static u64 hash_bytes(const u8 *b, size_t n) {
    const u64 k0 = 0x9E3779B97F4A7C15ull, k1 = 0xBF58476D1CE4E5B9ull;
    u64 h = seed() ^ (u64)n * k0, w = 0;
    size_t i = 0;
    for (; i + 8 <= n; i += 8) {
        memcpy(&w, b + i, 8);
        h = fold(h ^ w, k1);
    }
    w = 0;
    memcpy(&w, b + i, n - i);
    return fold(fold(h ^ w, k1), k0);
}
static u64 hash_key(i64 kind, i64 k) {
    if ((kind & 0xff) == 3) return splitmix((u64)KEY_FNS(kind)->hash(0, k) ^ seed());
    /* boxed value-type key of (kind >> 8) bytes, compared bytewise */
    if ((kind & 0xff) == 2) return hash_bytes((const u8 *)P(k), (size_t)(kind >> 8));
    if (kind == 1) {
        size_t n;
        const u8 *b = ff_bytes(k, &n);
        return hash_bytes(b, n);
    }
    return splitmix((u64)k ^ seed());
}
static int keys_eq(i64 kind, i64 a, i64 b) {
    if ((kind & 0xff) == 3) return a == b || KEY_FNS(kind)->eq(0, a, b) != 0;
    if ((kind & 0xff) == 2) return memcmp(P(a), P(b), (size_t)(kind >> 8)) == 0;
    if (kind == 1) {
        size_t x, y;
        const u8 *pa = ff_bytes(a, &x), *pb = ff_bytes(b, &y);
        return x == y && memcmp(pa, pb, x) == 0;
    }
    return a == b;
}
static u64 next_pow2(u64 x) {
    u64 p = 1;
    while (p < x) p <<= 1;
    return p;
}
static void alloc_tables(MapObj *mo, i64 cap_e) {
    mo->cap_e = cap_e;
    mo->cap_i = (i64)next_pow2((u64)(cap_e * 2));
    ff_wb(&mo->keys); /* map_clear / rebuild: the old tables are logged while marking */
    ff_wb(&mo->vals);
    ff_wb(&mo->live);
    ff_wb(&mo->idx);
    mo->keys = W(ff_alloc((u64)cap_e * 8, mo->kptr != 0));
    mo->vals = W(ff_alloc((u64)cap_e * 8, mo->vptr != 0));
    mo->live = W(ff_alloc((u64)cap_e, 0));
    mo->idx = W(ff_alloc((u64)mo->cap_i * 8, 0));
    mo->used = 0;
}
static void unchanged(MapObj *mo, i64 version) {
    if (mo->version != version) ff_rt_error(0, "a map was changed while it was being searched, by `equals` or `hash` of one of its keys or by another thread");
}
static i64 map_find_hash(MapObj *mo, i64 key, u64 hash) {
    u64 mask = (u64)mo->cap_i - 1;
    u64 i = hash & mask;
    i64 version = mo->version;
    for (;;) {
        i64 e = ((i64 *)P(mo->idx))[i];
        if (e == 0) return -1;
        i64 ei = e - 1;
        if (((u8 *)P(mo->live))[ei]) {
            int same = keys_eq(mo->kind, ((i64 *)P(mo->keys))[ei], key);
            unchanged(mo, version); /* (the tables may be others now) */
            if (same) return ei;
        }
        i = (i + 1) & mask;
    }
}
static i64 map_find(MapObj *mo, i64 key) { return map_find_hash(mo, key, hash_key(mo->kind, key)); }
static void index_entry(MapObj *mo, i64 ei, u64 hash) {
    u64 mask = (u64)mo->cap_i - 1;
    u64 i = hash & mask;
    while (((i64 *)P(mo->idx))[i] != 0) i = (i + 1) & mask;
    ((i64 *)P(mo->idx))[i] = ei + 1;
}
static void rebuild(i64 mp, i64 ncap) {
    MapObj old = *M(mp);
    MapObj t = old;
    alloc_tables(&t, ncap); /* never collects: the old tables stay valid */
    i64 n = 0;
    for (i64 e = 0; e < old.used; e++)
        if (((u8 *)P(old.live))[e]) {
            ((i64 *)P(t.keys))[n] = ((i64 *)P(old.keys))[e];
            ((i64 *)P(t.vals))[n] = ((i64 *)P(old.vals))[e];
            ((u8 *)P(t.live))[n] = 1;
            n++;
        }
    t.used = n;
    for (i64 e = 0; e < n; e++) index_entry(&t, e, hash_key(t.kind, ((i64 *)P(t.keys))[e]));
    unchanged(M(mp), old.version);
    t.version++;
    *M(mp) = t;
}

i64 firefly_map_new(i64 kind, i64 kptr, i64 vptr) {
    ff_gc_poll();
    i64 p = W(ff_alloc(sizeof(MapObj), 1));
    MapObj *mo = M(p);
    mo->kind = kind;
    mo->kptr = kptr;
    mo->vptr = vptr;
    mo->len = 0;
    alloc_tables(mo, 8);
    return p;
}
i64 firefly_map_new_by(i64 hash, i64 eq, i64 vptr) {
    static KeyFns known[1024];
    static int n = 0;
    KeyFns f;
    f.hash = (i64 (*)(i64, i64))P(((i64 *)P(hash))[0]);
    f.eq = (i64 (*)(i64, i64, i64))P(((i64 *)P(eq))[0]);
    int i = 0;
    while (i < n && known[i].hash != f.hash) i++;
    if (i == n) {
        if (n == 1024) ff_rt_error(0, "a program can have maps with at most 1024 types of keys");
        known[n++] = f;
    }
    return firefly_map_new(3 | W(&known[i]) << 8, 1, vptr);
}
i64 firefly_hash_str(i64 s) { return (i64)hash_key(1, s); }
i64 firefly_hash_float(double x) {
    i64 v = 0;
    if (x != 0.0) memcpy(&v, &x, 8);
    return v;
}
i64 firefly_hash_mix(i64 h, i64 x) { return (i64)splitmix((u64)h ^ splitmix((u64)x)); }
i64 firefly_map_len(i64 mp) { return M(mp)->len; }
i64 firefly_map_has(i64 mp, i64 key) { return map_find(M(mp), key) >= 0; }
i64 firefly_map_find(i64 mp, i64 key) { return map_find(M(mp), key); }
i64 firefly_map_at(i64 mp, i64 e) { return ((i64 *)P(M(mp)->vals))[e]; }
i64 firefly_map_get(i64 mp, i64 key, i64 line) {
    i64 e = map_find(M(mp), key);
    if (e < 0) {
        if (M(mp)->kind != 1) ff_rt_error(line, "key not found in map");
        size_t n;
        const u8 *k = ff_bytes(key, &n);
        char msg[200];
        snprintf(msg, sizeof msg, "key not found in map: \"%.*s\"", (int)(n < 80 ? n : 80), (const char *)k);
        ff_rt_error(line, msg);
    }
    return ((i64 *)P(M(mp)->vals))[e];
}
void firefly_map_set(i64 mp, i64 key, i64 val) {
    u64 hash = hash_key(M(mp)->kind, key);
    i64 e = map_find_hash(M(mp), key, hash);
    if (e >= 0) {
        ff_wb(&((i64 *)P(M(mp)->vals))[e]);
        ((i64 *)P(M(mp)->vals))[e] = val;
        return;
    }
    if (M(mp)->used == M(mp)->cap_e) {
        ff_gc_poll();
        i64 cap = M(mp)->cap_e;
        rebuild(mp, M(mp)->len * 2 > cap ? cap * 2 : cap);
    }
    MapObj *mo = M(mp);
    e = mo->used;
    ((i64 *)P(mo->keys))[e] = key;
    ((i64 *)P(mo->vals))[e] = val;
    ((u8 *)P(mo->live))[e] = 1;
    mo->used++;
    mo->len++;
    mo->version++;
    index_entry(mo, e, hash);
}
i64 firefly_map_remove(i64 mp, i64 key) {
    i64 e = map_find(M(mp), key);
    if (e < 0) return 0;
    MapObj *mo = M(mp);
    ((u8 *)P(mo->live))[e] = 0;
    ff_wb(&((i64 *)P(mo->vals))[e]);
    ((i64 *)P(mo->vals))[e] = 0;
    mo->len--;
    mo->version++;
    return 1;
}
void firefly_map_clear(i64 mp) {
    ff_gc_poll();
    M(mp)->len = 0;
    M(mp)->version++;
    alloc_tables(M(mp), 8);
}
static i64 entries(i64 mp, int vals) {
    ff_gc_poll();
    MapObj *mo = M(mp);
    i64 l = ff_list_new(vals ? mo->vptr : mo->kptr);
    for (i64 e = 0; e < M(mp)->used; e++)
        if (((u8 *)P(M(mp)->live))[e]) ff_list_push(l, ((i64 *)P(vals ? M(mp)->vals : M(mp)->keys))[e]);
    return l;
}
i64 firefly_map_keys(i64 mp) { return entries(mp, 0); }
i64 firefly_map_values(i64 mp) { return entries(mp, 1); }
