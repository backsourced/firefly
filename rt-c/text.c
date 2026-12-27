/* Strings (layout: word 0 = byte length and flags, bytes follow; 0 = ""), number formatting that
 * matches Rust's `{:?}` / `{:.N}` output byte for byte, and lossy UTF-8 handling. */
#include "firefly_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#include <errno.h>

void buf_put(Buf *b, const void *s, size_t n) {
    if (b->n + n + 1 > b->cap) {
        if (n > SIZE_MAX / 2 - b->n) ff_rt_error(0, "out of memory");
        size_t nc = b->cap ? b->cap * 2 : 64;
        while (nc < b->n + n + 1) nc *= 2;
        char *p = realloc(b->p, nc);
        if (!p) ff_rt_error(0, "out of memory");
        b->p = p;
        b->cap = nc;
    }
    if (n) memcpy(b->p + b->n, s, n);
    b->n += n;
    b->p[b->n] = 0;
}

i64 ff_mk_str(const void *b, size_t n) {
    char *p = ff_alloc(8 + n, 0);
    *(i64 *)p = (i64)n;
    if (n) memcpy(p + 8, b, n);
    return W(p);
}
static i64 mk_cstr(const char *s) { return ff_mk_str(s, strlen(s)); }
static i64 mk_buf(Buf *b) {
    i64 r = ff_mk_str(b->p ? b->p : "", b->n);
    buf_free(b);
    return r;
}

/* ------------------------------------------------------------------ UTF-8 */

/* Decode one scalar at *i (advancing it). Invalid sequences yield U+FFFD and consume the
 * maximal invalid prefix, like String::from_utf8_lossy. */
int ff_utf8_next(const u8 *s, size_t n, size_t *i) {
    size_t k = *i;
    u8 c = s[k];
    if (c < 0x80) {
        *i = k + 1;
        return c;
    }
    int len;
    u32 cp;
    u8 lo = 0x80, hi = 0xBF;
    if (c >= 0xC2 && c <= 0xDF) len = 2, cp = c & 0x1F;
    else if (c >= 0xE0 && c <= 0xEF) {
        len = 3, cp = c & 0x0F;
        if (c == 0xE0) lo = 0xA0;
        if (c == 0xED) hi = 0x9F;
    } else if (c >= 0xF0 && c <= 0xF4) {
        len = 4, cp = c & 0x07;
        if (c == 0xF0) lo = 0x90;
        if (c == 0xF4) hi = 0x8F;
    } else {
        *i = k + 1;
        return 0xFFFD;
    }
    size_t j = k + 1;
    for (int t = 1; t < len; t++, j++) {
        u8 lo_t = t == 1 ? lo : 0x80, hi_t = t == 1 ? hi : 0xBF;
        if (j >= n || s[j] < lo_t || s[j] > hi_t) {
            *i = j;
            return 0xFFFD;
        }
        cp = (cp << 6) | (s[j] & 0x3F);
    }
    *i = j;
    return (int)cp;
}

size_t ff_utf8_put(u32 c, char *o) {
    if (c < 0x80) {
        o[0] = (char)c;
        return 1;
    }
    if (c < 0x800) {
        o[0] = (char)(0xC0 | (c >> 6));
        o[1] = (char)(0x80 | (c & 0x3F));
        return 2;
    }
    if (c < 0x10000) {
        o[0] = (char)(0xE0 | (c >> 12));
        o[1] = (char)(0x80 | ((c >> 6) & 0x3F));
        o[2] = (char)(0x80 | (c & 0x3F));
        return 3;
    }
    o[0] = (char)(0xF0 | (c >> 18));
    o[1] = (char)(0x80 | ((c >> 12) & 0x3F));
    o[2] = (char)(0x80 | ((c >> 6) & 0x3F));
    o[3] = (char)(0x80 | (c & 0x3F));
    return 4;
}

static int valid_scalar(i64 v) { return v >= 0 && v <= 0x10FFFF && !(v >= 0xD800 && v <= 0xDFFF); }

/* ------------------------------------------------------ character positions */

/* Same rules as rt/src/text.rs: positions count code points, a byte that is not part of valid
 * UTF-8 counts as one, and the last positions used are remembered so loops stay linear. */

static int is_ascii(i64 s) {
    if (s == 0) return 1;
    i64 *h = (i64 *)P(s);
    if ((*h & (FF_ASCII | FF_WIDE)) == 0) {
        size_t n;
        const u8 *p = ff_bytes(s, &n);
        int wide = 0;
        for (size_t i = 0; i < n && !wide; i++) wide = p[i] >= 0x80;
        *h |= wide ? FF_WIDE : FF_ASCII;
    }
    return (*h & FF_ASCII) != 0;
}

static size_t char_width(const u8 *p, size_t n) {
    size_t i = 0;
    if (p[0] < 0x80) return 1;
    if (ff_utf8_next(p, n, &i) == 0xFFFD && !(n >= 3 && p[0] == 0xEF && p[1] == 0xBF && p[2] == 0xBD)) return 1;
    return i;
}

/* the character that ends at p + n */
static size_t width_before(const u8 *p, size_t n) {
    for (size_t k = 2; k <= 4 && k <= n; k++)
        if (char_width(p + n - k, k) == k) return k;
    return 1;
}

typedef struct {
    i64 s;
    size_t idx, off, total;
} Mark;
static Mark marks[4];
static int next_mark;

/* Called when a sweep starts: addresses may be given to other strings from now on. */
void ff_text_forget(void) { memset(marks, 0, sizeof marks); }

static Mark *mark_of(i64 s) {
    for (int i = 0; i < 4; i++)
        if (marks[i].s == s) return &marks[i];
    Mark *m = &marks[next_mark];
    next_mark = (next_mark + 1) % 4;
    m->s = s;
    m->idx = m->off = 0;
    m->total = (size_t)-1;
    return m;
}

static size_t char_len(i64 s) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    if (is_ascii(s)) return n;
    Mark *m = mark_of(s);
    if (m->total == (size_t)-1) {
        size_t i = m->idx, o = m->off;
        while (o < n) o += char_width(p + o, n - o), i++;
        m->total = i;
    }
    return m->total;
}

/* byte offset of character i; 0 when it is past the end (the end itself is a position) */
static int byte_offset(i64 s, u64 i, size_t *off) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    if (i > n) return 0; /* (before it is made to fit 32 bits) */
    if (is_ascii(s)) {
        *off = i;
        return i <= n;
    }
    Mark *m = mark_of(s);
    if (i < m->idx / 2) m->idx = m->off = 0;
    while (m->idx > i) m->off -= width_before(p, m->off), m->idx--;
    while (m->idx < i) {
        if (m->off >= n) {
            m->total = m->idx;
            return 0;
        }
        m->off += char_width(p + m->off, n - m->off), m->idx++;
    }
    *off = m->off;
    return 1;
}

static size_t char_index(i64 s, size_t off) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    if (is_ascii(s)) return off;
    Mark *m = mark_of(s);
    if (off < m->off / 2) m->idx = m->off = 0;
    while (m->off > off) m->off -= width_before(p, m->off), m->idx--;
    while (m->off < off) m->off += char_width(p + m->off, n - m->off), m->idx++;
    return m->idx;
}

/* ------------------------------------------------------- float formatting */

/* Shortest digits that round-trip: fills `dig` (no dot, no sign) and returns the decimal
 * exponent e such that value = 0.d1d2d3... * 10^e  (i.e. d1.d2.. * 10^(e-1)). */
static int shortest(double v, int is_f32, char *dig, int *ndig) {
    char tmp[64];
    for (int p = 1; p <= 17; p++) {
        snprintf(tmp, sizeof tmp, "%.*e", p - 1, v);
        int ok;
        if (is_f32) ok = strtof(tmp, 0) == (float)v;
        else ok = strtod(tmp, 0) == v;
        if (ok || p == 17) {
            /* tmp = d[.ddd]e[+-]xx */
            int n = 0;
            char *q = tmp;
            for (; *q && *q != 'e'; q++)
                if (*q >= '0' && *q <= '9') dig[n++] = *q;
            int e = atoi(q + 1);
            while (n > 1 && dig[n - 1] == '0') n--;
            dig[n] = 0;
            *ndig = n;
            return e + 1;
        }
    }
    return 0;
}

/* Rust's Debug formatting of f64 (or f32 when is_f32): shortest round-trip digits, decimal
 * notation for 1e-4 <= |v| < 1e16 (with ".0" for integral values), otherwise `1.5e-7`. */
size_t ff_fmt_debug(double v, int is_f32, char *out) {
    char *o = out;
    if (v != v) return (size_t)sprintf(out, "NaN");
    if (isinf(v)) return (size_t)sprintf(out, v > 0 ? "inf" : "-inf");
    if (signbit(v)) *o++ = '-', v = -v;
    if (v == 0) {
        strcpy(o, "0.0");
        return (size_t)(o - out) + 3;
    }
    char dig[32];
    int n;
    int e = shortest(v, is_f32, dig, &n);
    if (v < 1e-4 || v >= 1e16) {
        *o++ = dig[0];
        if (n > 1) {
            *o++ = '.';
            memcpy(o, dig + 1, n - 1);
            o += n - 1;
        }
        o += sprintf(o, "e%d", e - 1);
        return (size_t)(o - out);
    }
    if (e <= 0) {
        *o++ = '0';
        *o++ = '.';
        for (int k = 0; k < -e; k++) *o++ = '0';
        memcpy(o, dig, n);
        o += n;
    } else if (e >= n) {
        memcpy(o, dig, n);
        o += n;
        for (int k = n; k < e; k++) *o++ = '0';
        *o++ = '.';
        *o++ = '0';
    } else {
        memcpy(o, dig, e);
        o += e;
        *o++ = '.';
        memcpy(o, dig + e, n - e);
        o += n - e;
    }
    *o = 0;
    return (size_t)(o - out);
}

/* Rust `{:.N}` (Display with precision): exact decimal expansion, correctly rounded. */
static size_t fmt_fixed(double v, int d, char *out, size_t cap) {
    if (v != v) return (size_t)snprintf(out, cap, "NaN");
    if (isinf(v)) return (size_t)snprintf(out, cap, v > 0 ? "inf" : "-inf");
    return (size_t)snprintf(out, cap, "%.*f", d, v);
}

/* --------------------------------------------------------- case & spaces */

static int is_ws(u32 c) {
    return (c >= 9 && c <= 13) || c == 32 || c == 0x85 || c == 0xA0 || c == 0x1680 || (c >= 0x2000 && c <= 0x200A) ||
           c == 0x2028 || c == 0x2029 || c == 0x202F || c == 0x205F || c == 0x3000;
}

/* Simple (one-to-one) case mapping for the common alphabets; `ß` uppercases to "SS". */
static u32 to_upper1(u32 c) {
    if (c >= 'a' && c <= 'z') return c - 32;
    if (c < 0x80) return c;
    if ((c >= 0xE0 && c <= 0xFE && c != 0xF7)) return c - 32;
    if (c == 0xFF) return 0x178;
    if (c == 0xB5) return 0x39C;
    if (c >= 0x100 && c <= 0x17F) {
        if ((c >= 0x139 && c <= 0x148) || (c >= 0x179 && c <= 0x17E)) return (c & 1) ? c : c - 1;
        if (c == 0x131) return 'I';
        if (c == 0x17F) return 'S';
        if (c == 0x138 || c == 0x149) return c;
        return (c & 1) ? c - 1 : c;
    }
    if (c >= 0x3B1 && c <= 0x3C9 && c != 0x3C2) return c - 32;
    if (c == 0x3C2) return 0x3A3;
    if (c == 0x3AC) return 0x386;
    if (c >= 0x3AD && c <= 0x3AF) return c - 37;
    if (c == 0x3CC) return 0x38C;
    if (c == 0x3CD || c == 0x3CE) return c - 63;
    if (c >= 0x430 && c <= 0x44F) return c - 32;
    if (c >= 0x450 && c <= 0x45F) return c - 80;
    if (c >= 0x460 && c <= 0x4FF && !(c >= 0x482 && c <= 0x489)) return (c & 1) ? c - 1 : c;
    if (c >= 0x561 && c <= 0x586) return c - 48;
    if (c >= 0x1E00 && c <= 0x1EFF && c != 0x1E9E && !(c >= 0x1E96 && c <= 0x1E9F)) return (c & 1) ? c - 1 : c;
    if (c >= 0xFF41 && c <= 0xFF5A) return c - 32;
    return c;
}
static u32 to_lower1(u32 c) {
    if (c >= 'A' && c <= 'Z') return c + 32;
    if (c < 0x80) return c;
    if (c >= 0xC0 && c <= 0xDE && c != 0xD7) return c + 32;
    if (c == 0x178) return 0xFF;
    if (c >= 0x100 && c <= 0x17F) {
        if ((c >= 0x139 && c <= 0x148) || (c >= 0x179 && c <= 0x17E)) return (c & 1) ? c + 1 : c;
        if (c == 0x130) return 'i'; /* (Rust gives "i\u0307") */
        if (c == 0x138 || c == 0x149 || c == 0x17F) return c;
        return (c & 1) ? c : c + 1;
    }
    if (c >= 0x391 && c <= 0x3A9 && c != 0x3A2) return c + 32;
    if (c == 0x386) return 0x3AC;
    if (c >= 0x388 && c <= 0x38A) return c + 37;
    if (c == 0x38C) return 0x3CC;
    if (c == 0x38E || c == 0x38F) return c + 63;
    if (c >= 0x410 && c <= 0x42F) return c + 32;
    if (c >= 0x400 && c <= 0x40F) return c + 80;
    if (c >= 0x460 && c <= 0x4FF && !(c >= 0x482 && c <= 0x489)) return (c & 1) ? c : c + 1;
    if (c >= 0x531 && c <= 0x556) return c + 48;
    if (c >= 0x1E00 && c <= 0x1EFF && !(c >= 0x1E96 && c <= 0x1E9F)) return (c & 1) ? c : c + 1;
    if (c == 0x1E9E) return 0xDF;
    if (c >= 0xFF21 && c <= 0xFF3A) return c + 32;
    return c;
}

/* ------------------------------------------------------------- parsing */

static void trimmed(i64 s, const u8 **p, size_t *n) {
    size_t len;
    const u8 *b = ff_bytes(s, &len);
    size_t i = 0, start = len, end = 0;
    /* first non-space */
    while (i < len) {
        size_t j = i;
        u32 c = (u32)ff_utf8_next(b, len, &j);
        if (!is_ws(c)) {
            start = i;
            break;
        }
        i = j;
    }
    if (start == len) {
        *p = b;
        *n = 0;
        return;
    }
    i = start;
    end = start;
    while (i < len) {
        size_t j = i;
        u32 c = (u32)ff_utf8_next(b, len, &j);
        if (!is_ws(c)) end = j;
        i = j;
    }
    *p = b + start;
    *n = end - start;
}

/* Rust's i64::from_str */
static int parse_i64(const u8 *p, size_t n, i64 *out) {
    size_t i = 0;
    int neg = 0;
    if (n == 0) return 0;
    if (p[0] == '+' || p[0] == '-') {
        neg = p[0] == '-';
        i = 1;
        if (n == 1) return 0;
    }
    u64 acc = 0;
    u64 lim = neg ? (u64)1 << 63 : ((u64)1 << 63) - 1;
    for (; i < n; i++) {
        if (p[i] < '0' || p[i] > '9') return 0;
        u64 d = p[i] - '0';
        if (acc > (lim - d) / 10) return 0;
        acc = acc * 10 + d;
    }
    *out = neg ? (i64)(0 - acc) : (i64)acc;
    return 1;
}

static int ieq(const u8 *p, size_t n, const char *w) {
    size_t m = strlen(w);
    if (n != m) return 0;
    for (size_t k = 0; k < n; k++) {
        u8 c = p[k];
        if (c >= 'A' && c <= 'Z') c += 32;
        if (c != (u8)w[k]) return 0;
    }
    return 1;
}

/* Rust's f64::from_str grammar, then strtod for the (correctly rounded) value. */
static int parse_f64(const u8 *p, size_t n, double *out) {
    size_t i = 0;
    int neg = 0;
    if (n && (p[0] == '+' || p[0] == '-')) {
        neg = p[0] == '-';
        i = 1;
    }
    const u8 *q = p + i;
    size_t m = n - i;
    if (ieq(q, m, "inf") || ieq(q, m, "infinity")) {
        *out = neg ? -INFINITY : INFINITY;
        return 1;
    }
    if (ieq(q, m, "nan")) {
        *out = NAN;
        return 1;
    }
    size_t k = 0, digits = 0;
    while (k < m && q[k] >= '0' && q[k] <= '9') k++, digits++;
    if (k < m && q[k] == '.') {
        k++;
        while (k < m && q[k] >= '0' && q[k] <= '9') k++, digits++;
    }
    if (digits == 0) return 0;
    if (k < m && (q[k] == 'e' || q[k] == 'E')) {
        k++;
        if (k < m && (q[k] == '+' || q[k] == '-')) k++;
        size_t ed = 0;
        while (k < m && q[k] >= '0' && q[k] <= '9') k++, ed++;
        if (ed == 0) return 0;
    }
    if (k != m) return 0;
    char *tmp = ff_malloc(n + 1);
    memcpy(tmp, p, n);
    tmp[n] = 0;
    *out = strtod(tmp, 0);
    free(tmp);
    return 1;
}

static size_t find_sub(const u8 *h, size_t hn, const u8 *nd, size_t nn, size_t from, int *found) {
    *found = 0;
    if (nn == 0) {
        if (from <= hn) *found = 1;
        return from;
    }
    if (hn < nn || from > hn - nn) return 0;
    for (size_t i = from; i <= hn - nn; i++)
        if (h[i] == nd[0] && memcmp(h + i, nd, nn) == 0) {
            *found = 1;
            return i;
        }
    return 0;
}

/* ------------------------------------------------------------ runtime API */

static i64 joined(const i64 *parts, int k) {
    ff_gc_poll();
    u64 n = 0;
    size_t x;
    for (int i = 0; i < k; i++) {
        ff_bytes(parts[i], &x);
        n += x;
    }
    char *p = ff_alloc(8 + n, 0);
    *(i64 *)p = (i64)n;
    char *to = p + 8;
    for (int i = 0; i < k; i++) {
        const u8 *b = ff_bytes(parts[i], &x);
        memcpy(to, b, x);
        to += x;
    }
    return W(p);
}
i64 firefly_str_concat(i64 a, i64 b) { return joined((i64[]){a, b}, 2); }
i64 firefly_str_concat3(i64 a, i64 b, i64 c) { return joined((i64[]){a, b, c}, 3); }
i64 firefly_str_concat4(i64 a, i64 b, i64 c, i64 d) { return joined((i64[]){a, b, c, d}, 4); }
i64 firefly_str_eq(i64 a, i64 b) {
    size_t x, y;
    const u8 *pa = ff_bytes(a, &x), *pb = ff_bytes(b, &y);
    return x == y && memcmp(pa, pb, x) == 0;
}
i64 firefly_str_cmp(i64 a, i64 b) {
    size_t x, y;
    const u8 *pa = ff_bytes(a, &x), *pb = ff_bytes(b, &y);
    int c = memcmp(pa, pb, x < y ? x : y);
    if (c) return c < 0 ? -1 : 1;
    return x < y ? -1 : x > y ? 1 : 0;
}
i64 firefly_str_len(i64 a) { return (i64)char_len(a); }
i64 firefly_str_byte_len(i64 a) {
    size_t n;
    ff_bytes(a, &n);
    return (i64)n;
}
i64 firefly_str_byte_at(i64 s, i64 i, i64 line) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    if (i < 0 || (u64)i >= n) {
        char m[128];
        snprintf(m, sizeof m, "byte index %lld is out of bounds for a string of %zu bytes", (long long)i, n);
        ff_rt_error(line, m);
    }
    return p[i];
}
i64 firefly_str_byte_slice(i64 s, i64 a, i64 b, i64 line) {
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    if (a < 0 || b < a || (u64)b > n) {
        char m[160];
        snprintf(m, sizeof m, "byte range %lld..%lld is out of bounds for a string of %zu bytes", (long long)a, (long long)b, n);
        ff_rt_error(line, m);
    }
    ff_gc_poll();
    return ff_mk_str(p + a, (size_t)(b - a));
}
i64 firefly_str_starts_with(i64 s, i64 p) {
    size_t n, k;
    const u8 *x = ff_bytes(s, &n), *y = ff_bytes(p, &k);
    return k <= n && memcmp(x, y, k) == 0;
}
i64 firefly_str_ends_with(i64 s, i64 p) {
    size_t n, k;
    const u8 *x = ff_bytes(s, &n), *y = ff_bytes(p, &k);
    return k <= n && memcmp(x + n - k, y, k) == 0;
}
i64 firefly_str_substr(i64 s, i64 a, i64 b, i64 line) {
    size_t x, y;
    if (a < 0 || b < a || !byte_offset(s, (u64)a, &x) || !byte_offset(s, (u64)b, &y)) {
        char m[160];
        snprintf(m, sizeof m, "substring range %lld..%lld is out of bounds for a string of length %zu", (long long)a,
                 (long long)b, char_len(s));
        ff_rt_error(line, m);
    }
    ff_gc_poll();
    size_t n;
    return ff_mk_str(ff_bytes(s, &n) + x, y - x);
}
i64 firefly_str_byte_find(i64 s, i64 sub, i64 from) {
    size_t n, m;
    const u8 *a = ff_bytes(s, &n), *b = ff_bytes(sub, &m);
    if (m > n) return -1;
    for (u64 i = from < 0 ? 0 : (u64)from; i <= n - m; i++)
        if (memcmp(a + i, b, m) == 0) return (i64)i;
    return -1;
}
i64 firefly_str_find(i64 s, i64 sub, i64 from) {
    size_t hn, nn, at;
    const u8 *h = ff_bytes(s, &hn), *nd = ff_bytes(sub, &nn);
    if (!byte_offset(s, from < 0 ? 0 : (u64)from, &at)) return -1;
    int found;
    size_t r = find_sub(h, hn, nd, nn, at, &found);
    return found ? (i64)char_index(s, r) : -1;
}
static i64 map_case(i64 s, int upper) {
    ff_gc_poll();
    size_t n, i = 0;
    const u8 *p = ff_bytes(s, &n);
    Buf b = {0};
    char tmp[8];
    while (i < n) {
        u32 c = (u32)ff_utf8_next(p, n, &i);
        if (upper && c == 0xDF) {
            buf_put(&b, "SS", 2);
            continue;
        }
        if (!upper && c == 0x3A3) {
            /* final sigma: at the end of a word */
            size_t j = i;
            int final = 0;
            if (j >= n) final = 1;
            else {
                size_t jj = j;
                u32 nx = (u32)ff_utf8_next(p, n, &jj);
                if (!((nx >= 0x370 && nx <= 0x3FF) || (nx >= 'a' && nx <= 'z') || (nx >= 'A' && nx <= 'Z'))) final = 1;
            }
            size_t pos = i - 2;
            if (final && pos > 0) {
                buf_put(&b, "\xcf\x82", 2);
                continue;
            }
        }
        u32 m = upper ? to_upper1(c) : to_lower1(c);
        buf_put(&b, tmp, ff_utf8_put(m, tmp));
    }
    return mk_buf(&b);
}
i64 firefly_str_upper(i64 s) { return map_case(s, 1); }
i64 firefly_str_lower(i64 s) { return map_case(s, 0); }
i64 firefly_str_trim(i64 s) {
    ff_gc_poll();
    const u8 *p;
    size_t n;
    trimmed(s, &p, &n);
    /* lossy: re-encode invalid bytes as U+FFFD */
    Buf b = {0};
    size_t i = 0;
    char tmp[8];
    while (i < n) {
        size_t j = i;
        u32 c = (u32)ff_utf8_next(p, n, &j);
        if (c == 0xFFFD) buf_put(&b, tmp, ff_utf8_put(c, tmp));
        else buf_put(&b, p + i, j - i);
        i = j;
    }
    return mk_buf(&b);
}
i64 firefly_str_replace(i64 s, i64 from, i64 to) {
    size_t hn, fn, tn;
    const u8 *h = ff_bytes(s, &hn), *f = ff_bytes(from, &fn), *t = ff_bytes(to, &tn);
    if (fn == 0) return s;
    ff_gc_poll();
    Buf b = {0};
    size_t i = 0;
    int found;
    for (;;) {
        size_t j = find_sub(h, hn, f, fn, i, &found);
        if (!found) break;
        buf_put(&b, h + i, j - i);
        buf_put(&b, t, tn);
        i = j + fn;
    }
    buf_put(&b, h + i, hn - i);
    return mk_buf(&b);
}
i64 firefly_str_split(i64 s, i64 sep) {
    ff_gc_poll();
    i64 list = ff_list_new(1);
    size_t hn, pn;
    const u8 *h = ff_bytes(s, &hn), *p = ff_bytes(sep, &pn);
    if (pn == 0) {
        size_t i = 0;
        while (i < hn) {
            size_t w = char_width(h + i, hn - i);
            ff_list_push(list, ff_mk_str(h + i, w));
            i += w;
        }
        return list;
    }
    size_t i = 0;
    int found;
    for (;;) {
        size_t j = find_sub(h, hn, p, pn, i, &found);
        if (!found) break;
        ff_list_push(list, ff_mk_str(h + i, j - i));
        i = j + pn;
    }
    ff_list_push(list, ff_mk_str(h + i, hn - i));
    return list;
}
i64 firefly_str_from_int(i64 v) {
    ff_gc_poll();
    char t[32];
    return ff_mk_str(t, (size_t)snprintf(t, sizeof t, "%lld", (long long)v));
}
i64 firefly_str_from_uint(i64 v) {
    ff_gc_poll();
    char t[32];
    return ff_mk_str(t, (size_t)snprintf(t, sizeof t, "%llu", (unsigned long long)v));
}
i64 firefly_str_from_char(i64 v) {
    ff_gc_poll();
    char t[8];
    return ff_mk_str(t, ff_utf8_put(valid_scalar((u32)v) ? (u32)v : 0xFFFD, t));
}
i64 firefly_str_from_f32(double v) {
    ff_gc_poll();
    char t[64];
    return ff_mk_str(t, ff_fmt_debug((double)(float)v, 1, t));
}
i64 firefly_str_chars(i64 s) {
    ff_gc_poll();
    i64 list = ff_list_new(0);
    size_t n, i = 0;
    const u8 *p = ff_bytes(s, &n);
    while (i < n) ff_list_push(list, ff_utf8_next(p, n, &i));
    return list;
}
i64 firefly_str_from_chars(i64 list) {
    ff_gc_poll();
    Buf b = {0};
    i64 n = *(i64 *)P(list);
    i64 data = *(i64 *)P(list + 16);
    char t[8];
    for (i64 i = 0; i < n; i++) {
        i64 c = *(i64 *)P(data + 8 * i);
        buf_put(&b, t, ff_utf8_put(valid_scalar((u32)c) ? (u32)c : 0xFFFD, t));
    }
    return mk_buf(&b);
}
i64 firefly_str_from_float(double v) {
    ff_gc_poll();
    char t[64];
    return ff_mk_str(t, ff_fmt_debug(v, 0, t));
}
i64 firefly_str_from_bool(i64 v) {
    ff_gc_poll();
    return mk_cstr(v & 1 ? "true" : "false");
}
i64 firefly_str_fmt_exp(double v, i64 digits) {
    char t[160];
    int d = digits < 0 ? 0 : digits > 100 ? 100 : (int)digits;
    snprintf(t, sizeof t, "%.*e", d, v);
    /* e+03 becomes e3 */
    char *e = strchr(t, 'e');
    if (e) {
        char *from = e + 1, *to = e + 1;
        if (*from == '-') *to++ = *from++;
        else if (*from == '+') from++;
        while (*from == '0' && from[1]) from++;
        memmove(to, from, strlen(from) + 1);
    }
    return ff_mk_str(t, strlen(t));
}
i64 firefly_str_radix(i64 v, i64 base) {
    char t[72];
    int i = 72;
    u64 u = v < 0 ? 0 - (u64)v : (u64)v, b = (u64)(base < 0 ? -base : base);
    const char *digits = base < 0 ? "0123456789ABCDEF" : "0123456789abcdef";
    do {
        t[--i] = digits[u % b];
        u /= b;
    } while (u);
    if (v < 0) t[--i] = '-';
    return ff_mk_str(t + i, (size_t)(72 - i));
}
static void buf_fill(Buf *b, i64 n, u32 c) {
    char t[8];
    int k = ff_utf8_put(c, t);
    while (n-- > 0) buf_put(b, t, (size_t)k);
}
/* see `Format::flags` in the compiler's ast.rs */
i64 firefly_str_format(i64 s, i64 width, i64 flags) {
    ff_gc_poll();
    size_t n, i;
    const char *p = (const char *)ff_bytes(s, &n);
    const char *sign = "";
    if (n && *p == '-' && (flags & 28)) {
        sign = "-";
        p++;
        n--;
    } else if (flags & 8) sign = "+";
    Buf body = {0};
    size_t whole = 0;
    if (flags & 16)
        while (whole < n && p[whole] >= '0' && p[whole] <= '9') whole++;
    for (i = 0; i < n; i++) {
        if (i > 0 && i < whole && (whole - i) % 3 == 0) buf_put(&body, ",", 1);
        buf_put(&body, p + i, 1);
    }
    i64 chars = (i64)strlen(sign);
    i64 text = mk_buf(&body);
    p = (const char *)ff_bytes(text, &n);
    for (i = 0; i < n; i++) chars += ((u8)p[i] & 0xC0) != 0x80;
    i64 missing = width > chars ? width - chars : 0;
    u32 fill = (u32)(flags >> 8);
    int how = (int)(flags & 7);
    Buf b = {0};
    if (how < 4) buf_fill(&b, how == 1 ? 0 : how == 3 ? missing / 2 : missing, fill);
    buf_put(&b, sign, strlen(sign));
    if (how >= 4) buf_fill(&b, missing, '0');
    buf_put(&b, p, n);
    if (how < 4) buf_fill(&b, how == 1 ? missing : how == 3 ? missing - missing / 2 : 0, fill);
    return mk_buf(&b);
}
i64 firefly_str_fmt_float(double v, i64 digits) {
    ff_gc_poll();
    int d = digits < 0 ? 0 : digits > 30 ? 30 : (int)digits;
    char small[400];
    size_t n = fmt_fixed(v, d, small, sizeof small);
    if (n < sizeof small) return ff_mk_str(small, n);
    char *big = ff_malloc(n + 1);
    fmt_fixed(v, d, big, n + 1);
    i64 r = ff_mk_str(big, n);
    free(big);
    return r;
}
i64 firefly_str_quote(i64 s) {
    ff_gc_poll();
    Buf b = {0};
    buf_put(&b, "\"", 1);
    size_t n, i = 0;
    const u8 *p = ff_bytes(s, &n);
    char t[8];
    while (i < n) {
        u32 c = (u32)ff_utf8_next(p, n, &i);
        switch (c) {
        case '"': buf_put(&b, "\\\"", 2); break;
        case '\\': buf_put(&b, "\\\\", 2); break;
        case '\n': buf_put(&b, "\\n", 2); break;
        case '\t': buf_put(&b, "\\t", 2); break;
        default: buf_put(&b, t, ff_utf8_put(c, t));
        }
    }
    buf_put(&b, "\"", 1);
    return mk_buf(&b);
}
/* the bytes of character i, or a runtime error */
static const u8 *char_range(i64 s, i64 i, i64 line, size_t *w) {
    size_t n, o;
    const u8 *p = ff_bytes(s, &n);
    if (i < 0 || !byte_offset(s, (u64)i, &o) || o >= n) {
        char m[128];
        snprintf(m, sizeof m, "string index %lld is out of bounds for length %zu", (long long)i, char_len(s));
        ff_rt_error(line, m);
    }
    *w = char_width(p + o, n - o);
    return p + o;
}
i64 firefly_str_char_at(i64 s, i64 i, i64 line) {
    size_t w;
    ff_gc_poll();
    const u8 *p = char_range(s, i, line, &w);
    return ff_mk_str(p, w);
}
i64 firefly_str_code(i64 s, i64 i, i64 line) {
    size_t w, k = 0;
    const u8 *p = char_range(s, i, line, &w);
    return ff_utf8_next(p, w, &k);
}
/* the contents of an embedded file that is not UTF-8: a character (U+0000 to U+00FF) for each byte */
i64 firefly_embedded(i64 s) {
    size_t n, k = 0;
    const u8 *p = ff_bytes(s, &n);
    char *t = malloc(n + 1);
    if (!t) ff_rt_error(0, "out of memory");
    for (size_t i = 0; i < n; i++) t[k++] = (char)(p[i] < 0x80 ? p[i] : (p[i] & 3) << 6 | (p[i + 1] & 63)), i += p[i] >= 0x80;
    ff_gc_poll();
    i64 r = ff_mk_str(t, k);
    free(t);
    return r;
}
i64 firefly_str_from_code(i64 c) {
    ff_gc_poll();
    char t[8];
    if (!valid_scalar((u32)c)) return mk_cstr("?");
    return ff_mk_str(t, ff_utf8_put((u32)c, t));
}
i64 firefly_str_repeat(i64 s, i64 k) {
    ff_gc_poll();
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    if (n && k > ((i64)1 << 40) / (i64)n) ff_rt_error(0, "repeat: the text would be longer than any computer can hold");
    if (n && k > ((i64)1 << 31) / (i64)n) ff_rt_error(0, "out of memory");
    size_t times = k < 0 || !n ? 0 : (size_t)k;
    char *o = ff_alloc(8 + (u64)n * times, 0);
    *(i64 *)o = (i64)(n * times);
    p = ff_bytes(s, &n);
    for (size_t t = 0; t < times; t++) memcpy(o + 8 + t * n, p, n);
    return W(o);
}
i64 firefly_str_is_int(i64 s) {
    const u8 *p;
    size_t n;
    i64 v;
    trimmed(s, &p, &n);
    return parse_i64(p, n, &v);
}
i64 firefly_str_to_int(i64 s) {
    const u8 *p;
    size_t n;
    i64 v;
    trimmed(s, &p, &n);
    return parse_i64(p, n, &v) ? v : 0;
}
i64 firefly_str_is_float(i64 s) {
    const u8 *p;
    size_t n;
    double v;
    trimmed(s, &p, &n);
    return parse_f64(p, n, &v);
}
double firefly_str_to_float(i64 s) {
    const u8 *p;
    size_t n;
    double v;
    trimmed(s, &p, &n);
    return parse_f64(p, n, &v) ? v : 0.0;
}
