/* JSON support for std/json.ffx and the text helpers of the web libraries (a port of
 * rt/src/json.rs with identical output and error messages).
 * Tape: 0 null | 1 false | 2 true | 3 int, value | 4 float, bits | 5 string, index
 *       6 array, count, items... | 7 object, count, (key index, value)... */
#include "firefly_rt.h"
#include <stdio.h>
#include <stdlib.h>

#define MAX_DEPTH 2000

typedef struct {
    i64 *v;
    size_t n, cap;
} Tape;
static void tpush(Tape *t, i64 x) {
    if (t->n == t->cap) {
        t->cap = t->cap ? t->cap * 2 : 64;
        t->v = realloc(t->v, t->cap * sizeof(i64));
        if (!t->v) ff_rt_error(0, "out of memory");
    }
    t->v[t->n++] = x;
}

typedef struct {
    const u8 *s;
    size_t len, i;
    Tape tape;
    Buf *strs;
    size_t nstrs, capstrs;
    size_t depth;
    char err[256];
} Parser;

static void pos(Parser *p, size_t at, size_t *line, size_t *col) {
    if (at > p->len) at = p->len;
    *line = 1;
    *col = 1;
    for (size_t k = 0; k < at; k++) {
        u8 b = p->s[k];
        if (b == '\n') ++*line, *col = 1;
        else if ((b & 0xC0) != 0x80) ++*col;
    }
}
static int fail(Parser *p, size_t at, const char *msg) {
    size_t l, c;
    pos(p, at, &l, &c);
    snprintf(p->err, sizeof p->err, "%s at line %zu, column %zu", msg, l, c);
    return 0;
}
static void ws(Parser *p) {
    while (p->i < p->len && (p->s[p->i] == ' ' || p->s[p->i] == '\t' || p->s[p->i] == '\n' || p->s[p->i] == '\r')) p->i++;
}
static void found(Parser *p, char *out, size_t cap) {
    if (p->i >= p->len) {
        snprintf(out, cap, "end of input");
        return;
    }
    size_t n = p->len - p->i < 4 ? p->len - p->i : 4, k = 0;
    u32 c = (u32)ff_utf8_next(p->s + p->i, n, &k);
    char t[8];
    t[ff_utf8_put(c, t)] = 0;
    snprintf(out, cap, "'%s'", t);
}
static int failf(Parser *p, size_t at, const char *pre, const char *post) {
    char f[32], m[160];
    found(p, f, sizeof f);
    snprintf(m, sizeof m, "%s%s%s", pre, f, post);
    return fail(p, at, m);
}

static Buf *new_str(Parser *p) {
    if (p->nstrs == p->capstrs) {
        p->capstrs = p->capstrs ? p->capstrs * 2 : 16;
        p->strs = realloc(p->strs, p->capstrs * sizeof(Buf));
        if (!p->strs) ff_rt_error(0, "out of memory");
    }
    Buf *b = &p->strs[p->nstrs++];
    memset(b, 0, sizeof *b);
    return b;
}

static int hex4(Parser *p, u32 *out) {
    u32 v = 0;
    for (int k = 0; k < 4; k++) {
        if (p->i >= p->len) return fail(p, p->i, "unterminated string");
        u8 c = p->s[p->i];
        u32 d;
        if (c >= '0' && c <= '9') d = c - '0';
        else if (c >= 'a' && c <= 'f') d = c - 'a' + 10;
        else if (c >= 'A' && c <= 'F') d = c - 'A' + 10;
        else return fail(p, p->i, "invalid \\u escape: expected 4 hex digits");
        v = v * 16 + d;
        p->i++;
    }
    *out = v;
    return 1;
}

static int string(Parser *p, Buf *out) {
    size_t start = p->i;
    p->i++;
    for (;;) {
        size_t run = p->i;
        while (p->i < p->len && p->s[p->i] != '"' && p->s[p->i] != '\\' && p->s[p->i] >= 0x20) p->i++;
        buf_put(out, p->s + run, p->i - run);
        if (p->i >= p->len) return fail(p, start, "unterminated string starting");
        u8 c = p->s[p->i];
        if (c == '"') {
            p->i++;
            /* invalid UTF-8 becomes U+FFFD */
            size_t k = 0, bad = 0;
            while (k < out->n) {
                size_t j = k;
                u32 cp = (u32)ff_utf8_next((const u8 *)out->p, out->n, &j);
                if (cp == 0xFFFD && !(j - k == 3 && (u8)out->p[k] == 0xEF)) bad = 1;
                k = j;
            }
            if (bad) {
                Buf o = {0};
                char t[8];
                k = 0;
                while (k < out->n) {
                    size_t j = k;
                    u32 cp = (u32)ff_utf8_next((const u8 *)out->p, out->n, &j);
                    if (cp == 0xFFFD) buf_put(&o, t, ff_utf8_put(cp, t));
                    else buf_put(&o, out->p + k, j - k);
                    k = j;
                }
                buf_free(out);
                *out = o;
            }
            return 1;
        }
        if (c == '\\') {
            p->i++;
            if (p->i >= p->len) return fail(p, start, "unterminated string starting");
            u8 e = p->s[p->i++];
            char ch;
            switch (e) {
            case '"': ch = '"'; break;
            case '\\': ch = '\\'; break;
            case '/': ch = '/'; break;
            case 'b': ch = 8; break;
            case 'f': ch = 12; break;
            case 'n': ch = '\n'; break;
            case 'r': ch = '\r'; break;
            case 't': ch = '\t'; break;
            case 'u': {
                u32 cp;
                if (!hex4(p, &cp)) return 0;
                if (cp >= 0xD800 && cp < 0xDC00) {
                    if (p->i + 1 < p->len && p->s[p->i] == '\\' && p->s[p->i + 1] == 'u') {
                        p->i += 2;
                        u32 lo;
                        if (!hex4(p, &lo)) return 0;
                        cp = (lo >= 0xDC00 && lo < 0xE000) ? 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00) : 0xFFFD;
                    } else
                        cp = 0xFFFD;
                } else if (cp >= 0xDC00 && cp < 0xE000)
                    cp = 0xFFFD;
                char t[8];
                buf_put(out, t, ff_utf8_put(cp, t));
                continue;
            }
            default: {
                char m[64];
                snprintf(m, sizeof m, "invalid escape '\\%c' in string", (char)e);
                return fail(p, p->i - 2, m);
            }
            }
            buf_put(out, &ch, 1);
            continue;
        }
        return fail(p, p->i, "control character in string (must be escaped)");
    }
}

static int is_digit(Parser *p, size_t i) { return i < p->len && p->s[i] >= '0' && p->s[i] <= '9'; }

static int number(Parser *p) {
    size_t st = p->i, i = p->i;
    if (i < p->len && p->s[i] == '-') i++;
    if (i < p->len && p->s[i] == '0') i++;
    else if (is_digit(p, i))
        while (is_digit(p, i)) i++;
    else
        return fail(p, i, "invalid number");
    int flt = 0;
    if (i < p->len && p->s[i] == '.') {
        flt = 1;
        i++;
        if (!is_digit(p, i)) return fail(p, i, "invalid number: expected a digit after '.'");
        while (is_digit(p, i)) i++;
    }
    if (i < p->len && (p->s[i] == 'e' || p->s[i] == 'E')) {
        flt = 1;
        i++;
        if (i < p->len && (p->s[i] == '+' || p->s[i] == '-')) i++;
        if (!is_digit(p, i)) return fail(p, i, "invalid number: expected a digit in the exponent");
        while (is_digit(p, i)) i++;
    }
    p->i = i;
    char *txt = ff_malloc(i - st + 1);
    memcpy(txt, p->s + st, i - st);
    txt[i - st] = 0;
    if (!flt) {
        /* i64 parse with overflow check */
        int neg = txt[0] == '-';
        u64 acc = 0, lim = neg ? (u64)1 << 63 : ((u64)1 << 63) - 1;
        int ok = 1;
        for (char *q = txt + neg; *q; q++) {
            u64 d = (u64)(*q - '0');
            if (acc > (lim - d) / 10) {
                ok = 0;
                break;
            }
            acc = acc * 10 + d;
        }
        if (ok) {
            tpush(&p->tape, 3);
            tpush(&p->tape, neg ? (i64)(0 - acc) : (i64)acc);
            free(txt);
            return 1;
        }
    }
    double f = strtod(txt, 0);
    free(txt);
    i64 bits;
    memcpy(&bits, &f, 8);
    tpush(&p->tape, 4);
    tpush(&p->tape, bits);
    return 1;
}

static int value(Parser *p);

static int enter(Parser *p) {
    if (++p->depth > MAX_DEPTH) return fail(p, p->i, "document nested too deeply");
    return 1;
}
static int lit(Parser *p, const char *w, i64 code) {
    size_t n = strlen(w);
    if (p->len - p->i >= n && memcmp(p->s + p->i, w, n) == 0) {
        p->i += n;
        tpush(&p->tape, code);
        return 1;
    }
    return failf(p, p->i, "unexpected ", ", expected a value");
}

static int value(Parser *p) {
    ws(p);
    if (p->i >= p->len) return fail(p, p->i, "unexpected end of input, expected a value");
    u8 c = p->s[p->i];
    switch (c) {
    case 'n': return lit(p, "null", 0);
    case 't': return lit(p, "true", 2);
    case 'f': return lit(p, "false", 1);
    case '"': {
        Buf *b = new_str(p);
        size_t idx = p->nstrs - 1;
        if (!string(p, b)) return 0;
        tpush(&p->tape, 5);
        tpush(&p->tape, (i64)idx);
        return 1;
    }
    case '[': {
        if (!enter(p)) return 0;
        p->i++;
        tpush(&p->tape, 6);
        size_t at = p->tape.n;
        tpush(&p->tape, 0);
        i64 n = 0;
        ws(p);
        if (p->i < p->len && p->s[p->i] == ']') p->i++;
        else
            for (;;) {
                if (!value(p)) return 0;
                n++;
                ws(p);
                if (p->i < p->len && p->s[p->i] == ',') p->i++;
                else if (p->i < p->len && p->s[p->i] == ']') {
                    p->i++;
                    break;
                } else
                    return failf(p, p->i, "expected ',' or ']' in array, found ", "");
            }
        p->tape.v[at] = n;
        p->depth--;
        return 1;
    }
    case '{': {
        if (!enter(p)) return 0;
        p->i++;
        tpush(&p->tape, 7);
        size_t at = p->tape.n;
        tpush(&p->tape, 0);
        i64 n = 0;
        ws(p);
        if (p->i < p->len && p->s[p->i] == '}') p->i++;
        else
            for (;;) {
                ws(p);
                if (p->i >= p->len || p->s[p->i] != '"') return failf(p, p->i, "expected a string key in object, found ", "");
                Buf *b = new_str(p);
                size_t idx = p->nstrs - 1;
                if (!string(p, b)) return 0;
                tpush(&p->tape, (i64)idx);
                ws(p);
                if (p->i >= p->len || p->s[p->i] != ':') return failf(p, p->i, "expected ':' after object key, found ", "");
                p->i++;
                if (!value(p)) return 0;
                n++;
                ws(p);
                if (p->i < p->len && p->s[p->i] == ',') p->i++;
                else if (p->i < p->len && p->s[p->i] == '}') {
                    p->i++;
                    break;
                } else
                    return failf(p, p->i, "expected ',' or '}' in object, found ", "");
            }
        p->tape.v[at] = n;
        p->depth--;
        return 1;
    }
    default:
        if (c == '-' || (c >= '0' && c <= '9')) return number(p);
        return failf(p, p->i, "unexpected ", ", expected a value");
    }
}

static char json_err[256];
static size_t json_err_len;

i64 firefly_json_parse(i64 src, i64 strs_out) {
    ff_gc_poll();
    i64 tape_list = ff_list_new(0);
    Parser p;
    memset(&p, 0, sizeof p);
    p.s = ff_bytes(src, &p.len);
    if (p.len >= 3 && p.s[0] == 0xEF && p.s[1] == 0xBB && p.s[2] == 0xBF) p.i = 3;
    int ok = value(&p);
    if (ok) {
        ws(&p);
        if (p.i < p.len) ok = failf(&p, p.i, "unexpected ", " after the JSON value");
    }
    if (ok) {
        for (size_t k = 0; k < p.nstrs; k++) ff_list_push(strs_out, ff_mk_str(p.strs[k].p ? p.strs[k].p : "", p.strs[k].n));
        for (size_t k = 0; k < p.tape.n; k++) ff_list_push(tape_list, p.tape.v[k]);
    } else {
        json_err_len = strlen(p.err);
        memcpy(json_err, p.err, json_err_len);
    }
    for (size_t k = 0; k < p.nstrs; k++) buf_free(&p.strs[k]);
    free(p.strs);
    free(p.tape.v);
    return tape_list;
}
/* the Firefly code in std/json.ffx builds and writes the values here */
i64 firefly_json_native(void) { return 0; }
i64 firefly_json_tree(i64 src) {
    (void)src;
    return 0;
}
i64 firefly_json_text(i64 j, i64 indent) {
    (void)j;
    (void)indent;
    return 0;
}
i64 firefly_json_error(void) {
    ff_gc_poll();
    return ff_mk_str(json_err, json_err_len);
}

static void quote_into(Buf *out, const u8 *s, size_t n) {
    /* lossy UTF-8 first */
    Buf fixed = {0};
    size_t k = 0;
    int bad = 0;
    while (k < n) {
        size_t j = k;
        u32 cp = (u32)ff_utf8_next(s, n, &j);
        if (cp == 0xFFFD && !(j - k == 3 && s[k] == 0xEF)) bad = 1;
        k = j;
    }
    if (bad) {
        char t[8];
        k = 0;
        while (k < n) {
            size_t j = k;
            u32 cp = (u32)ff_utf8_next(s, n, &j);
            if (cp == 0xFFFD) buf_put(&fixed, t, ff_utf8_put(cp, t));
            else buf_put(&fixed, s + k, j - k);
            k = j;
        }
        s = (const u8 *)fixed.p;
        n = fixed.n;
    }
    buf_put(out, "\"", 1);
    for (size_t i = 0; i < n; i++) {
        u8 b = s[i];
        const char *e = 0;
        char u[8];
        switch (b) {
        case '"': e = "\\\""; break;
        case '\\': e = "\\\\"; break;
        case '\n': e = "\\n"; break;
        case '\r': e = "\\r"; break;
        case '\t': e = "\\t"; break;
        case 8: e = "\\b"; break;
        case 12: e = "\\f"; break;
        default:
            if (b < 0x20 || b == 0x7F) {
                snprintf(u, sizeof u, "\\u%04x", b);
                e = u;
            } else if (b == 0xE2 && i + 2 < n && s[i + 1] == 0x80 && (s[i + 2] == 0xA8 || s[i + 2] == 0xA9)) {
                buf_puts(out, s[i + 2] == 0xA8 ? "\\u2028" : "\\u2029");
                i += 2;
                continue;
            }
        }
        if (e) buf_puts(out, e);
        else buf_put(out, &b, 1);
    }
    buf_put(out, "\"", 1);
    buf_free(&fixed);
}

static i64 mk_buf(Buf *b) {
    i64 r = ff_mk_str(b->p ? b->p : "", b->n);
    buf_free(b);
    return r;
}

i64 firefly_json_quote(i64 s) {
    ff_gc_poll();
    size_t n;
    const u8 *p = ff_bytes(s, &n);
    Buf o = {0};
    quote_into(&o, p, n);
    return mk_buf(&o);
}
i64 firefly_json_fmt_float(double v) {
    ff_gc_poll();
    char t[64];
    if (v != v || v == 1.0 / 0.0 || v == -1.0 / 0.0) return ff_mk_str("null", 4);
    return ff_mk_str(t, ff_fmt_debug(v, 0, t));
}
double firefly_f32_from_bits(i64 v) {
    uint32_t u = (uint32_t)v;
    float f;
    memcpy(&f, &u, 4);
    return f;
}
i64 firefly_f32_to_bits(double v) {
    float f = (float)v;
    uint32_t u;
    memcpy(&u, &f, 4);
    return u;
}
double firefly_f64_from_bits(i64 v) {
    double d;
    memcpy(&d, &v, 8);
    return d;
}
i64 firefly_f64_to_bits(double v) {
    i64 x;
    memcpy(&x, &v, 8);
    return x;
}
i64 firefly_str_concat_all(i64 l) {
    ff_gc_poll();
    i64 n = l ? *(i64 *)P(l) : 0;
    i64 data = l ? *(i64 *)P(l + 16) : 0;
    u64 total = 0;
    size_t m;
    for (i64 i = 0; i < n; i++) {
        ff_bytes(((i64 *)P(data))[i], &m);
        total += m;
    }
    char *o = ff_alloc(8 + total, 0);
    *(i64 *)o = (i64)total;
    size_t at = 8;
    for (i64 i = 0; i < n; i++) {
        const u8 *b = ff_bytes(((i64 *)P(data))[i], &m);
        memcpy(o + at, b, m);
        at += m;
    }
    return W(o);
}
i64 firefly_html_escape(i64 s) {
    size_t n;
    const u8 *b = ff_bytes(s, &n);
    size_t i;
    for (i = 0; i < n; i++)
        if (b[i] == '&' || b[i] == '<' || b[i] == '>' || b[i] == '"' || b[i] == '\'') break;
    if (i == n) return s;
    ff_gc_poll();
    Buf o = {0};
    b = ff_bytes(s, &n);
    for (i = 0; i < n; i++) {
        switch (b[i]) {
        case '&': buf_puts(&o, "&amp;"); break;
        case '<': buf_puts(&o, "&lt;"); break;
        case '>': buf_puts(&o, "&gt;"); break;
        case '"': buf_puts(&o, "&quot;"); break;
        case '\'': buf_puts(&o, "&#39;"); break;
        default: buf_put(&o, b + i, 1);
        }
    }
    return mk_buf(&o);
}
static int hexv(u8 c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}
i64 firefly_url_decode(i64 s, i64 plus) {
    ff_gc_poll();
    size_t n;
    const u8 *b = ff_bytes(s, &n);
    Buf o = {0};
    for (size_t i = 0; i < n; i++) {
        u8 c = b[i];
        if (c == '+' && plus) c = ' ';
        else if (c == '%' && i + 2 < n && hexv(b[i + 1]) >= 0 && hexv(b[i + 2]) >= 0) {
            c = (u8)(hexv(b[i + 1]) * 16 + hexv(b[i + 2]));
            i += 2;
        }
        buf_put(&o, &c, 1);
    }
    return mk_buf(&o);
}
i64 firefly_url_encode(i64 s) {
    ff_gc_poll();
    size_t n;
    const u8 *b = ff_bytes(s, &n);
    Buf o = {0};
    for (size_t i = 0; i < n; i++) {
        u8 c = b[i];
        if ((c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '-' || c == '_' || c == '.' || c == '~')
            buf_put(&o, &c, 1);
        else {
            char t[4];
            snprintf(t, sizeof t, "%%%02X", c);
            buf_put(&o, t, 3);
        }
    }
    return mk_buf(&o);
}
void firefly_eprint(i64 s) {
    size_t n;
    const u8 *b = ff_bytes(s, &n);
    ff_err(b, n);
    ff_err("\n", 1);
}
