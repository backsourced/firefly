/* Correctly rounded (in all but astronomically rare cases) elementary functions.
 *
 * Native Firefly calls the platform libm (glibc on Linux), whose exp/log/pow/sin/cos/tan/
 * atan/asin/acos/hypot are correctly rounded in practice. zig's wasm libc is not (it differs
 * from glibc in 1-30% of results by one ulp, which shows up in printed shortest-repr
 * floats). These versions evaluate in double-double arithmetic (~104 bits) and round once,
 * so they agree with glibc wherever glibc is correctly rounded.
 *
 * That takes a microsecond or two per call. So each function first tries a fast version that uses
 * tables and is good to about 64 bits (the section "fast versions"). If the possible error of that
 * result cannot change how it rounds, it is the same number the slow version would give, and it is
 * returned; otherwise (about one call in a hundred or fewer) the slow version decides. So the fast
 * versions change the speed, never the result: tests/fmath.sh compares the two.
 *
 * Needs strict IEEE double evaluation: compile with -ffp-contract=off. */
#include <math.h>
#include <stdint.h>
#include <string.h>

typedef struct {
    double hi, lo;
} dd;

static inline dd two_sum(double a, double b) {
    double s = a + b, bb = s - a;
    return (dd){s, (a - (s - bb)) + (b - bb)};
}
static inline dd quick_two_sum(double a, double b) {
    double s = a + b;
    return (dd){s, b - (s - a)};
}
static inline void split(double a, double *h, double *l) {
    double t = 134217729.0 * a; /* 2^27 + 1 */
    *h = t - (t - a);
    *l = a - *h;
}
static inline dd two_prod(double a, double b) {
    double p = a * b, ah, al, bh, bl;
    split(a, &ah, &al);
    split(b, &bh, &bl);
    return (dd){p, ((ah * bh - p) + ah * bl + al * bh) + al * bl};
}
static inline dd dd_add(dd a, dd b) {
    dd s = two_sum(a.hi, b.hi), t = two_sum(a.lo, b.lo);
    s.lo += t.hi;
    s = quick_two_sum(s.hi, s.lo);
    s.lo += t.lo;
    return quick_two_sum(s.hi, s.lo);
}
static inline dd dd_neg(dd a) { return (dd){-a.hi, -a.lo}; }
static inline dd dd_sub(dd a, dd b) { return dd_add(a, dd_neg(b)); }
static inline dd dd_mul(dd a, dd b) {
    dd p = two_prod(a.hi, b.hi);
    p.lo += a.hi * b.lo + a.lo * b.hi;
    return quick_two_sum(p.hi, p.lo);
}
static inline dd dd_mul_d(dd a, double b) {
    dd p = two_prod(a.hi, b);
    p.lo += a.lo * b;
    return quick_two_sum(p.hi, p.lo);
}
static inline dd dd_add_d(dd a, double b) {
    dd s = two_sum(a.hi, b);
    s.lo += a.lo;
    return quick_two_sum(s.hi, s.lo);
}
static inline dd dd_div(dd a, dd b) {
    double q1 = a.hi / b.hi;
    dd r = dd_sub(a, dd_mul_d(b, q1));
    double q2 = r.hi / b.hi;
    r = dd_sub(r, dd_mul_d(b, q2));
    double q3 = r.hi / b.hi;
    dd q = quick_two_sum(q1, q2);
    return dd_add_d(q, q3);
}
static inline dd dd_sqrt(dd a) {
    if (a.hi <= 0) return (dd){sqrt(a.hi), 0};
    double x = sqrt(a.hi);
    dd xx = two_prod(x, x);
    dd r = dd_sub(a, xx);
    return quick_two_sum(x, r.hi / (2 * x));
}
static inline double dd_round(dd a) { return a.hi + a.lo; }

static const dd LN2 = {0.6931471805599453, 2.3190468138462996e-17};
static const double LN2_3[3] = {0.6931471805592082, 7.371002565161996e-13, 5.80298898359054e-25}; /* 40-bit parts */
static const dd PI = {3.141592653589793, 1.2246467991473532e-16};
static const dd PIO2 = {1.5707963267948966, 6.123233995736766e-17};
static const double PIO2_4[4] = {1.5707963267341256, 6.077100506303966e-11, 2.0222662487111665e-21, 8.478427660348229e-32};

/* ---------------------------------------------------------- fast versions */

static dd exp_dd(dd a, int *k2);
static dd log_dd(double x);
static void sincos_dd(dd r, int q, dd *s, dd *c);

/* 1 if every number within `err` of v rounds to the same double, which goes to *out */
static inline int sure(dd v, double err, double *out) {
    double a = v.hi + (v.lo - err), b = v.hi + (v.lo + err);
    *out = a;
#ifdef FF_MATH_SLOW /* tests/fmath.sh: always use the slow versions */
    return 0;
#endif
    return a == b;
}

/* Tables, filled by the slow versions at the first use:
 * sin and cos of j/64, 2^(j/64), and for log the pair c ~ 1/m, -log(c) for m near j/128. */
static dd sin_t[53], cos_t[53], exp_t[64], log_t[92];
static double inv_t[92];
static int tables_ready;
#define LOG_FIRST 90
static __attribute__((noinline)) void make_tables(void) {
    for (int j = 0; j < 53; j++) sincos_dd((dd){j / 64.0, 0}, 0, &sin_t[j], &cos_t[j]);
    for (int j = 0; j < 64; j++) {
        int k;
        exp_t[j] = exp_dd(dd_mul_d(LN2, j / 64.0), &k);
        exp_t[j] = dd_mul_d(exp_t[j], k ? 2.0 : 1.0);
    }
    for (int j = 0; j < 92; j++) {
        inv_t[j] = nearbyint(256.0 * 128.0 / (j + LOG_FIRST)) / 256.0;
        log_t[j] = inv_t[j] == 1.0 ? (dd){0, 0} : dd_neg(log_dd(inv_t[j]));
    }
    tables_ready = 1;
}
#define TABLES() do { if (__builtin_expect(!tables_ready, 0)) make_tables(); } while (0)

/* sin(r) or cos(r) for |r| <= pi/4. r = t + z with t = j/64 and |z| <= 1/128, then
 * sin(t+z) = sin t cos z + cos t sin z. Relative error below TRIG_ERR. */
#define TRIG_ERR 0x1p-64
static inline dd trig_fast(dd r, int want_cos) {
    TABLES();
    int neg = r.hi < 0;
    if (neg) r = dd_neg(r);
    int j = (int)(r.hi * 64.0 + 0.5);
    dd z = quick_two_sum(r.hi - j / 64.0, r.lo);
    double z2 = z.hi * z.hi;
    /* sin z = z.hi + sl,  cos z = 1 + cl */
    double sl = z.lo + z.hi * z2 * (-1.0 / 6 + z2 * (1.0 / 120 + z2 * (-1.0 / 5040)));
    double cl = z2 * (-0.5 + z2 * (1.0 / 24 + z2 * (-1.0 / 720))) - z.hi * z.lo;
    dd S = sin_t[j], C = cos_t[j];
    if (want_cos) {
        dd p = two_prod(-S.hi, z.hi);
        dd t = quick_two_sum(C.hi, p.hi);
        return quick_two_sum(t.hi, t.lo + (p.lo + C.lo - S.lo * z.hi - S.hi * sl + C.hi * cl));
    }
    dd v;
    if (j == 0) {
        v = quick_two_sum(z.hi, sl);
    } else {
        dd p = two_prod(C.hi, z.hi);
        dd t = quick_two_sum(S.hi, p.hi);
        v = quick_two_sum(t.hi, t.lo + (p.lo + S.lo + C.lo * z.hi + C.hi * sl + S.hi * cl));
    }
    return neg ? dd_neg(v) : v;
}
/* sin(r + q pi/2); the cosine is the same with q + 1 */
static inline dd sin_quarter(dd r, int q) {
    dd v = trig_fast(r, q & 1);
    return q & 2 ? dd_neg(v) : v;
}

/* e^a = result * 2^k2, relative error below EXP_ERR */
#define EXP_ERR 0x1p-63
static dd exp_fast(dd a, int *k2) {
    TABLES();
    double kf = nearbyint(a.hi * (64.0 / 0.6931471805599453));
    /* r = a - kf ln2/64: kf has at most 17 bits, the first part of ln2 has 36 */
    static const double L1 = 0x1.62e42fefap-1 / 64, L2 = 0x1.cf79abc9e3b39p-40 / 64;
    dd r = two_sum(a.hi - kf * L1, -kf * L2);
    r = quick_two_sum(r.hi, r.lo + a.lo);
    int k = (int)kf, j = k & 63;
    *k2 = (k - j) / 64;
    double x = r.hi, x2 = x * x;
    double tail = r.lo + x2 * (0.5 + x * (1.0 / 6 + x * (1.0 / 24 + x * (1.0 / 120 + x * (1.0 / 720)))));
    dd T = exp_t[j], p = two_prod(T.hi, x);
    dd t = quick_two_sum(T.hi, p.hi);
    return quick_two_sum(t.hi, t.lo + (p.lo + T.lo + T.lo * x + T.hi * tail));
}

/* 2^k for a normal result */
static inline double pow2(int k) {
    uint64_t b = (uint64_t)(k + 1023) << 52;
    double d;
    memcpy(&d, &b, 8);
    return d;
}

/* log(x) for a normal x > 0, relative error below LOG_ERR */
#define LOG_ERR 0x1p-66
static dd log_fast(double x) {
    TABLES();
    uint64_t b;
    memcpy(&b, &x, 8);
    int e = (int)(b >> 52) - 1023;
    b = (b & 0xfffffffffffffull) | 0x3ff0000000000000ull;
    double m;
    memcpy(&m, &b, 8);
    if (m >= 1.4140625) {
        m *= 0.5;
        e += 1;
    }
    int j = (int)(m * 128.0 + 0.5) - LOG_FIRST;
    /* m c = 1 + u */
    dd u = two_prod(m, inv_t[j]);
    u = quick_two_sum(u.hi - 1.0, u.lo);
    double x1 = u.hi;
    dd h = two_prod(x1, -0.5 * x1);
    double tail = u.lo - x1 * u.lo + h.lo +
                  x1 * x1 * x1 * (1.0 / 3 + x1 * (-0.25 + x1 * (0.2 + x1 * (-1.0 / 6 + x1 * (1.0 / 7 + x1 * (-0.125 + x1 * (1.0 / 9)))))));
    dd l = quick_two_sum(x1, h.hi);
    l = quick_two_sum(l.hi, l.lo + tail);
    if (e == 0 && inv_t[j] == 1.0) return l;
    /* e ln2 with the first part exact */
    static const double L1 = 0x1.62e42fefap-1, L2 = 0x1.cf79abc9e3b39p-40;
    dd r = two_sum(e * L1, log_t[j].hi);
    r.lo += e * L2 + log_t[j].lo;
    dd t = two_sum(r.hi, l.hi);
    return quick_two_sum(t.hi, t.lo + (r.lo + l.lo));
}

/* ------------------------------------------------------------------- exp */

/* e^a - 1 for |a| <= ~0.35, in double-double */
static dd expm1_small(dd a) {
    /* reduce by 2^-10, Taylor, then square back: (1+e)^2 - 1 = 2e + e^2 */
    dd r = {ldexp(a.hi, -10), ldexp(a.lo, -10)};
    dd term = r, sum = r;
    for (int n = 2; n <= 10; n++) {
        term = dd_div(dd_mul(term, r), (dd){(double)n, 0});
        sum = dd_add(sum, term);
    }
    for (int k = 0; k < 10; k++) sum = dd_add(dd_mul_d(sum, 2.0), dd_mul(sum, sum));
    return sum;
}

/* e^a as (dd mantissa, power of two) */
static dd exp_dd(dd a, int *k2) {
    double kf = nearbyint(a.hi / LN2.hi);
    /* r = a - k ln2 (k*part exact: |k| < 2^11, parts have 40 bits) */
    dd r = dd_add_d(a, -kf * LN2_3[0]);
    r = dd_add_d(r, -kf * LN2_3[1]);
    r = dd_add_d(r, -kf * LN2_3[2]);
    *k2 = (int)kf;
    return dd_add_d(expm1_small(r), 1.0);
}

double ff_m_exp(double x) {
    if (x != x) return x + x;
    if (x > 709.782712893384) return HUGE_VAL;
    if (x < -745.1332191019412) return 0.0;
    if (fabs(x) < 0x1p-54) return 1.0 + x;
    int k;
    double y;
    dd e = exp_fast((dd){x, 0}, &k);
    if (k >= -1021 && sure(e, EXP_ERR * 2, &y)) return k < 1024 ? y * pow2(k) : y * 2.0 * pow2(k - 1);
    e = exp_dd((dd){x, 0}, &k);
    if (k < -1021) {
        /* subnormal result: round once at the final scale */
        double s = ldexp(1.0, k + 1000);
        return dd_round(dd_mul_d(e, s)) * 0x1p-1000;
    }
    double h = dd_round(e);
    return ldexp(h, k);
}

/* ------------------------------------------------------------------- log */

/* log(x) in double-double for finite x > 0 */
static dd log_dd(double x) {
    int e;
    double m = frexp(x, &e); /* x = m 2^e, m in [0.5, 1) */
    if (m < 0.70710678118654752) {
        m *= 2;
        e -= 1;
    }
    /* log(m) for m in [0.707, 1.414): Newton on y0 = log(m) */
    double u = m - 1.0; /* exact (Sterbenz) */
    dd lm;
    if (fabs(u) < 1.0 / 64) {
        /* series log(1+u) = sum (-1)^(n+1) u^n / n */
        dd uu = {u, 0}, p = uu, s = uu;
        for (int n = 2; n <= 24; n++) {
            p = dd_mul_d(p, -u);
            s = dd_add(s, dd_div(p, (dd){(double)n, 0}));
        }
        lm = s;
    } else {
        double y0 = log(m);
        int k;
        dd ey = exp_dd((dd){-y0, 0}, &k);
        ey = (dd){ldexp(ey.hi, k), ldexp(ey.lo, k)};
        dd t = dd_add_d(dd_mul_d(ey, m), -1.0); /* m e^-y0 - 1 = e^(log m - y0) - 1 */
        /* log(1+t) ~ t - t^2/2 */
        dd corr = dd_sub(t, dd_mul_d(dd_mul(t, t), 0.5));
        lm = dd_add_d(corr, y0);
    }
    return dd_add(lm, dd_mul_d(LN2, (double)e));
}

double ff_m_log(double x) {
    if (x != x) return x + x;
    if (x < 0) return NAN;
    if (x == 0) return -HUGE_VAL;
    if (isinf(x)) return x;
    if (x == 1.0) return 0.0;
    if (x >= 0x1p-1022) {
        double y;
        dd l = log_fast(x);
        if (sure(l, fabs(l.hi) * LOG_ERR, &y)) return y;
    }
    return dd_round(log_dd(x));
}


/* ------------------------------------------------------------------- pow */

static int is_int(double y) { return y == nearbyint(y); }
static int is_odd_int(double y) {
    if (!is_int(y) || fabs(y) >= 0x1p53) return 0;
    double h = y * 0.5;
    return h != nearbyint(h);
}

double ff_m_pow(double x, double y) {
    if (y == 0) return 1.0;
    if (x == 1.0) return 1.0;
    if (x != x || y != y) return x + y;
    if (isinf(y)) {
        double ax = fabs(x);
        if (ax == 1.0) return 1.0;
        if ((ax > 1.0) == (y > 0)) return HUGE_VAL;
        return 0.0;
    }
    int neg = 0;
    if (x < 0 || (x == 0 && signbit(x))) {
        if (isinf(x) || x == 0) {
            int odd = is_odd_int(y);
            double r = (x == 0) ? (y > 0 ? 0.0 : HUGE_VAL) : (y > 0 ? HUGE_VAL : 0.0);
            return odd ? -r : r;
        }
        if (!is_int(y)) return NAN;
        neg = is_odd_int(y);
        x = -x;
    }
    if (x == 0) return y > 0 ? 0.0 : HUGE_VAL;
    if (isinf(x)) return y > 0 ? HUGE_VAL : 0.0;
    if (y == 1.0) return neg ? -x : x;
    double r;
    dd l;
    if (x >= 0x1p-1022) {
        l = dd_mul_d(log_fast(x), y);
        if (fabs(l.hi) < 700.0) {
            int k;
            dd e = exp_fast(l, &k);
            if (sure(e, 2 * EXP_ERR + 2 * LOG_ERR * fabs(l.hi), &r)) {
                r *= pow2(k);
                return neg ? -r : r;
            }
        }
    }
    l = dd_mul_d(log_dd(x), y);
    if (l.hi > 709.8) r = HUGE_VAL;
    else if (l.hi < -745.2) r = 0.0;
    else {
        int k;
        dd e = exp_dd(l, &k);
        if (k < -1021) r = dd_round(dd_mul_d(e, ldexp(1.0, k + 1000))) * 0x1p-1000;
        else r = ldexp(dd_round(e), k);
    }
    return neg ? -r : r;
}

/* ------------------------------------------------------------ sin / cos */

/* x = k pi/2 + r, |r| <= pi/4; returns 0 when |x| is too large for this reduction */
static int reduce(double x, dd *r, int *q) {
    if (!(fabs(x) <= 1.6e6)) return 0; /* or not a number */
    double k = nearbyint(x / PIO2.hi);
    dd t = {x, 0};
    for (int i = 0; i < 4; i++) t = dd_add_d(t, -k * PIO2_4[i]);
    *r = t;
    *q = (int)((int64_t)k & 3);
    return 1;
}
/* The same for the fast versions, with less work; 0 when it would not be exact enough. */
static inline int reduce_fast(double x, dd *r, int *q) {
    if (!(fabs(x) <= 1.6e6)) return 0;
    double k = nearbyint(x * (1 / 1.5707963267948966));
    /* the products are exact: k has 20 bits, the parts 33 */
    dd t = two_sum(x - k * PIO2_4[0], -k * PIO2_4[1]);
    if (fabs(t.hi) < 0x1p-30) return 0;
    *r = quick_two_sum(t.hi, t.lo - k * PIO2_4[2] - k * PIO2_4[3]);
    *q = (int)((int64_t)k & 3);
    return 1;
}
static dd sin_poly(dd r) {
    dd r2 = dd_mul(r, r), term = r, s = r;
    for (int n = 1; n <= 14; n++) {
        term = dd_mul(term, r2);
        term = dd_div(term, (dd){-(double)((2 * n) * (2 * n + 1)), 0});
        s = dd_add(s, term);
    }
    return s;
}
static dd cos_poly(dd r) {
    dd r2 = dd_mul(r, r), term = {1, 0}, s = {1, 0};
    for (int n = 1; n <= 14; n++) {
        term = dd_mul(term, r2);
        term = dd_div(term, (dd){-(double)((2 * n - 1) * (2 * n)), 0});
        s = dd_add(s, term);
    }
    return s;
}
static void sincos_dd(dd r, int q, dd *s, dd *c) {
    dd sp = sin_poly(r), cp = cos_poly(r);
    switch (q) {
    case 0: *s = sp; *c = cp; break;
    case 1: *s = cp; *c = dd_neg(sp); break;
    case 2: *s = dd_neg(sp); *c = dd_neg(cp); break;
    default: *s = dd_neg(cp); *c = sp; break;
    }
}

double ff_m_sin(double x) {
    if (fabs(x) < 0x1p-26) return x;
    dd r, s, c;
    int q;
    double y;
    if (reduce_fast(x, &r, &q)) {
        s = sin_quarter(r, q);
        if (sure(s, fabs(s.hi) * TRIG_ERR, &y)) return y;
    }
    if (!reduce(x, &r, &q)) return sin(x);
    sincos_dd(r, q, &s, &c);
    return dd_round(s);
}
double ff_m_cos(double x) {
    if (fabs(x) < 0x1p-27) return 1.0;
    dd r, s, c;
    int q;
    double y;
    if (reduce_fast(x, &r, &q)) {
        c = sin_quarter(r, q + 1);
        if (sure(c, fabs(c.hi) * TRIG_ERR, &y)) return y;
    }
    if (!reduce(x, &r, &q)) return cos(x);
    sincos_dd(r, q, &s, &c);
    return dd_round(c);
}
double ff_m_tan(double x) {
    if (fabs(x) < 0x1p-27) return x;
    dd r, s, c;
    int q;
    double y;
    if (reduce_fast(x, &r, &q)) {
        dd t = dd_div(sin_quarter(r, q), sin_quarter(r, q + 1));
        if (sure(t, fabs(t.hi) * 3 * TRIG_ERR, &y)) return y;
    }
    if (!reduce(x, &r, &q)) return tan(x);
    sincos_dd(r, q, &s, &c);
    return dd_round(dd_div(s, c));
}

/* ---------------------------------------------------------- inverse trig */

/* atan(n / d) for d > 0, in double-double (Newton step from the libm value) */
#define ATAN_ERR 0x1p-63
static dd atan_q(dd n, dd d, int fast) {
    dd q = dd_div(n, d);
    double y0 = atan(q.hi);
    dd r, s, c;
    int k;
    if (!reduce(y0, &r, &k)) return (dd){y0, 0};
    if (fast) s = sin_quarter(r, k), c = sin_quarter(r, k + 1);
    else sincos_dd(r, k, &s, &c);
    /* f(y) = sin y - q cos y; y1 = y0 - f(y0) cos(y0) / (cos^2 + q sin cos) ~ y0 - f cos */
    dd f = dd_sub(s, dd_mul(q, c));
    dd fp = dd_add(c, dd_mul(q, s));
    return dd_sub((dd){y0, 0}, dd_div(f, fp));
}

double ff_m_atan(double x) {
    if (x != x) return x + x;
    if (fabs(x) < 0x1p-27) return x;
    if (isinf(x)) return x > 0 ? PIO2.hi : -PIO2.hi;
    if (fabs(x) > 1e16) return x > 0 ? dd_round(dd_sub(PIO2, (dd){1 / x, 0})) : -dd_round(dd_sub(PIO2, (dd){-1 / x, 0}));
    double y;
    dd a = atan_q((dd){x, 0}, (dd){1, 0}, 1);
    if (sure(a, fabs(a.hi) * ATAN_ERR, &y)) return y;
    return dd_round(atan_q((dd){x, 0}, (dd){1, 0}, 0));
}

/* atan2 with double-double inputs (y, x) not both zero, finite */
static double atan2_dd(dd y, dd x) {
    int ys = y.hi < 0;
    dd ay = ys ? dd_neg(y) : y;
    double r = PIO2.hi;
    for (int fast = 1; fast >= 0 && x.hi != 0; fast--) {
        dd res = x.hi > 0 ? atan_q(ay, x, fast) : dd_sub(PI, atan_q(ay, dd_neg(x), fast));
        if (sure(res, fabs(res.hi) * ATAN_ERR, &r)) break;
        r = dd_round(res);
    }
    return ys ? -r : r;
}

double ff_m_atan2(double y, double x) {
    if (x != x || y != y) return x + y;
    if (y == 0) {
        if (x > 0 || (x == 0 && !signbit(x))) return y; /* +-0 */
        return signbit(y) ? -PI.hi : PI.hi;
    }
    if (isinf(x) || isinf(y)) return atan2(y, x);
    if (x == 0) return y > 0 ? PIO2.hi : -PIO2.hi;
    /* keep y/x representable: scale both by the same power of two */
    int ey, ex;
    frexp(y, &ey);
    frexp(x, &ex);
    if (ey - ex > 1060) return y > 0 ? PIO2.hi : -PIO2.hi;
    if (ex - ey > 1060 && x > 0) return y / x;
    int sc = -((ey + ex) / 2);
    return atan2_dd((dd){ldexp(y, sc), 0}, (dd){ldexp(x, sc), 0});
}

double ff_m_asin(double x) {
    if (x != x) return x + x;
    if (fabs(x) > 1) return NAN;
    if (fabs(x) < 0x1p-26) return x;
    if (fabs(x) == 1) return x > 0 ? PIO2.hi : -PIO2.hi;
    dd one_m = dd_sub((dd){1, 0}, two_prod(x, x)); /* 1 - x^2 exactly enough */
    return atan2_dd((dd){x, 0}, dd_sqrt(one_m));
}
double ff_m_acos(double x) {
    if (x != x) return x + x;
    if (fabs(x) > 1) return NAN;
    if (x == 1) return 0.0;
    if (x == -1) return PI.hi;
    dd one_m = dd_sub((dd){1, 0}, two_prod(x, x));
    return atan2_dd(dd_sqrt(one_m), (dd){x, 0});
}

/* --------------------------------------------------------------- others */

/* ------------------------------------------------------------------------
 * The functions below are not correctly rounded in glibc either; to give the same results
 * they follow glibc's algorithms (fdlibm-derived, using glibc's near-correctly-rounded
 * exp / log, for which the versions above stand in). */

static inline uint32_t hi_word(double x) {
    uint64_t b;
    memcpy(&b, &x, 8);
    return (uint32_t)(b >> 32);
}
static inline uint32_t lo_word(double x) {
    uint64_t b;
    memcpy(&b, &x, 8);
    return (uint32_t)b;
}
static inline double with_hi(double x, uint32_t h) {
    uint64_t b;
    memcpy(&b, &x, 8);
    b = (b & 0xffffffffull) | ((uint64_t)h << 32);
    memcpy(&x, &b, 8);
    return x;
}

double ff_m_cbrt(double x) {
    static const double factor[5] = {1.0 / 1.5874010519681994748, 1.0 / 1.2599210498948731648, 1.0, 1.2599210498948731648,
                                     1.5874010519681994748};
    double xm, ym, u, t2;
    int xe;
    xm = frexp(fabs(x), &xe);
    if (xe == 0 && (x == 0 || x != x || isinf(x))) return x + x;
    if (isinf(x) || x != x) return x + x;
    u = (0.354895765043919860 +
         ((1.50819193781584896 +
           ((-2.11499494167371287 + ((2.44693122563534430 + ((-1.83469277483613086 + (0.784932344976639262 - 0.145263899385486377 * xm) * xm) * xm)) * xm)) *
            xm)) *
          xm));
    t2 = u * u * u;
    ym = u * (t2 + 2.0 * xm) / (2.0 * t2 + xm) * factor[2 + xe % 3];
    return ldexp(x > 0.0 ? ym : -ym, xe / 3);
}

double ff_m_log10(double x) {
    static const double two54 = 1.80143985094819840000e+16, ivln10 = 4.34294481903251816668e-01,
                        log10_2hi = 3.01029995663611771306e-01, log10_2lo = 3.69423907715893078616e-13;
    double y, z;
    int32_t i, k, hx;
    uint32_t lx;
    hx = (int32_t)hi_word(x);
    lx = lo_word(x);
    k = 0;
    if (hx < 0x00100000) {
        if (((hx & 0x7fffffff) | lx) == 0) return -two54 / fabs(x);
        if (hx < 0) return (x - x) / (x - x);
        k -= 54;
        x *= two54;
        hx = (int32_t)hi_word(x);
    }
    if (hx >= 0x7ff00000) return x + x;
    k += (hx >> 20) - 1023;
    i = (int32_t)(((uint32_t)k & 0x80000000u) >> 31);
    hx = (hx & 0x000fffff) | ((0x3ff - i) << 20);
    y = (double)(k + i);
    x = with_hi(x, (uint32_t)hx);
    z = y * log10_2lo + ivln10 * ff_m_log(x);
    return z + y * log10_2hi;
}

static double expm1_fdlibm(double x) {
    static const double one = 1.0, huge = 1.0e+300, tiny = 1.0e-300, o_threshold = 7.09782712893383973096e+02,
                        ln2_hi = 6.93147180369123816490e-01, ln2_lo = 1.90821492927058770002e-10,
                        invln2 = 1.44269504088896338700e+00, Q1 = -3.33333333333331316428e-02,
                        Q2 = 1.58730158725481460165e-03, Q3 = -7.93650757867487942473e-05,
                        Q4 = 4.00821782732936239552e-06, Q5 = -2.01099218183624371326e-07;
    double y, hi, lo, c = 0, t, e, hxs, hfx, r1;
    int32_t k;
    uint32_t hx = hi_word(x);
    uint32_t xsb = hx & 0x80000000u;
    y = xsb == 0 ? x : -x;
    hx &= 0x7fffffff;
    if (hx >= 0x4043687A) {
        if (hx >= 0x40862E42) {
            if (hx >= 0x7ff00000) {
                if (((hx & 0xfffff) | lo_word(x)) != 0) return x + x;
                return xsb == 0 ? x : -1.0;
            }
            if (x > o_threshold) return huge * huge;
        }
        if (xsb != 0) {
            if (x + tiny < 0.0) return tiny - one;
        }
    }
    if (hx > 0x3fd62e42) {
        if (hx < 0x3FF0A2B2) {
            if (xsb == 0) {
                hi = x - ln2_hi;
                lo = ln2_lo;
                k = 1;
            } else {
                hi = x + ln2_hi;
                lo = -ln2_lo;
                k = -1;
            }
        } else {
            k = (int32_t)(invln2 * x + ((xsb == 0) ? 0.5 : -0.5));
            t = k;
            hi = x - t * ln2_hi;
            lo = t * ln2_lo;
        }
        x = hi - lo;
        c = (hi - x) - lo;
    } else if (hx < 0x3c900000) {
        return x;
    } else
        k = 0;
    hfx = 0.5 * x;
    hxs = x * hfx;
    r1 = one + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
    t = 3.0 - r1 * hfx;
    e = hxs * ((r1 - t) / (6.0 - x * t));
    if (k == 0) return x - (x * e - hxs);
    e = (x * (e - c) - c);
    e -= hxs;
    if (k == -1) return 0.5 * (x - e) - 0.5;
    if (k == 1) {
        if (x < -0.25) return -2.0 * (e - (x + 0.5));
        return one + 2.0 * (x - e);
    }
    if (k <= -2 || k > 56) {
        y = one - (e - x);
        y = with_hi(y, hi_word(y) + ((uint32_t)k << 20));
        return y - one;
    }
    t = one;
    if (k < 20) {
        t = with_hi(t, 0x3ff00000u - (0x200000u >> k));
        y = t - (e - x);
        y = with_hi(y, hi_word(y) + ((uint32_t)k << 20));
    } else {
        t = with_hi(t, (uint32_t)((0x3ff - k) << 20));
        y = x - (e + t);
        y += one;
        y = with_hi(y, hi_word(y) + ((uint32_t)k << 20));
    }
    return y;
}

double ff_m_sinh(double x) {
    double t, w, h;
    int32_t ix, jx;
    uint32_t lx;
    jx = (int32_t)hi_word(x);
    ix = jx & 0x7fffffff;
    if (ix >= 0x7ff00000) return x + x;
    h = 0.5;
    if (jx < 0) h = -h;
    if (ix < 0x40360000) {
        if (ix < 0x3e300000) return x;
        t = expm1_fdlibm(fabs(x));
        if (ix < 0x3ff00000) return h * (2.0 * t - t * t / (t + 1.0));
        return h * (t + t / (t + 1.0));
    }
    if (ix < 0x40862e42) return h * ff_m_exp(fabs(x));
    lx = lo_word(x);
    if (ix < 0x408633ce || ((ix == 0x408633ce) && (lx <= 0x8fb9f87du))) {
        w = ff_m_exp(0.5 * fabs(x));
        t = h * w;
        return t * w;
    }
    return x * 1.0e307;
}

double ff_m_cosh(double x) {
    double t, w;
    int32_t ix;
    uint32_t lx;
    ix = (int32_t)(hi_word(x) & 0x7fffffff);
    if (ix < 0x40360000) {
        if (ix < 0x3fd62e43) {
            if (ix < 0x3c800000) return 1.0;
            t = expm1_fdlibm(fabs(x));
            w = 1.0 + t;
            return 1.0 + (t * t) / (w + w);
        }
        t = ff_m_exp(fabs(x));
        return 0.5 * t + 0.5 / t;
    }
    if (ix < 0x40862e42) return 0.5 * ff_m_exp(fabs(x));
    lx = lo_word(x);
    if (ix < 0x408633ce || ((ix == 0x408633ce) && (lx <= 0x8fb9f87du))) {
        w = ff_m_exp(0.5 * fabs(x));
        t = 0.5 * w;
        return t * w;
    }
    if (ix >= 0x7ff00000) return x * x;
    return HUGE_VAL;
}

double ff_m_tanh(double x) {
    double t, z;
    int32_t jx, ix;
    uint32_t lx;
    jx = (int32_t)hi_word(x);
    lx = lo_word(x);
    ix = jx & 0x7fffffff;
    if (ix >= 0x7ff00000) return jx >= 0 ? 1.0 / x + 1.0 : 1.0 / x - 1.0;
    if (ix < 0x40360000) {
        if ((ix | (int32_t)lx) == 0) return x;
        if (ix < 0x3c800000) return x * (1.0 + x);
        if (ix >= 0x3ff00000) {
            t = expm1_fdlibm(2.0 * fabs(x));
            z = 1.0 - 2.0 / (t + 2.0);
        } else {
            t = expm1_fdlibm(-2.0 * fabs(x));
            z = -t / (t + 2.0);
        }
    } else
        z = 1.0 - 1.0e-300;
    return jx >= 0 ? z : -z;
}

static double hypot_kernel(double ax, double ay) {
    double t1, t2;
    double h = sqrt(ax * ax + ay * ay);
    if (h <= 2.0 * ay) {
        double delta = h - ay;
        t1 = ax * (2.0 * delta - ax);
        t2 = (delta - 2.0 * (ax - ay)) * delta;
    } else {
        double delta = h - ax;
        t1 = 2.0 * delta * (ax - 2.0 * ay);
        t2 = (4.0 * delta - ay) * ay + delta * delta;
    }
    h -= (t1 + t2) / (2.0 * h);
    return h;
}

double ff_m_hypot(double x, double y) {
    if (!isfinite(x) || !isfinite(y)) {
        if (isinf(x) || isinf(y)) return INFINITY;
        return x + y;
    }
    x = fabs(x);
    y = fabs(y);
    double ax = x < y ? y : x;
    double ay = x < y ? x : y;
    if (ax > 0x1p+511) {
        if (ay <= ax * 0x1p-54) return ax + ay;
        return hypot_kernel(ax * 0x1p-600, ay * 0x1p-600) / 0x1p-600;
    }
    if (ay < 0x1p-511) {
        if (ax >= ay / 0x1p-54) return ax + ay;
        return hypot_kernel(ax / 0x1p-600, ay / 0x1p-600) * 0x1p-600;
    }
    if (ay <= ax * 0x1p-54) return ax + ay;
    return hypot_kernel(ax, ay);
}
