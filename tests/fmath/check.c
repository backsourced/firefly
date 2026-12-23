/* Compares the fast maths functions of rt-c/fmath.c with the slow, correctly rounded versions
 * (the same file built with FF_MATH_SLOW, its functions renamed to old_*): every result must be the
 * same to the last bit. Run by tests/fmath.sh as `check SEED SECONDS_PER_FUNCTION`. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define DECL1(n) double ff_m_##n(double), old_##n(double);
#define DECL2(n) double ff_m_##n(double, double), old_##n(double, double);
DECL1(sin) DECL1(cos) DECL1(tan) DECL1(asin) DECL1(acos) DECL1(atan) DECL1(exp) DECL1(log)
DECL2(pow) DECL2(atan2)

typedef double (*F1)(double);
#define T1(n) {#n, ff_m_##n, old_##n}
static const struct {
    const char *name;
    F1 fast, slow;
} f1[] = {T1(sin), T1(cos), T1(tan), T1(asin), T1(acos), T1(atan), T1(exp), T1(log)};

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static uint64_t state;
static uint64_t rnd(void) {
    state ^= state << 13;
    state ^= state >> 7;
    return state ^= state << 17;
}
static double unit(void) { return (rnd() >> 11) * 0x1p-53; }
static double any_bits(void) { /* also infinities, NaN and subnormals */
    uint64_t b = rnd();
    double d;
    memcpy(&d, &b, 8);
    return d;
}
static double sign(double d) { return rnd() & 1 ? d : -d; }
static double scale(double lo, double hi) { return sign(exp2(lo + (hi - lo) * unit())); }
static int same(double a, double b) { return (a != a && b != b) || memcmp(&a, &b, 8) == 0; }

static double input1(int f) {
    int is_exp = f == 6, is_log = f == 7, is_arc = f == 3 || f == 4;
    switch (rnd() % 5) {
    case 0: return any_bits();
    case 1: return scale(-30, 20);
    case 2: return (unit() - 0.5) * (is_exp ? 1500 : 20);
    case 3: return (unit() - 0.5) * 2;
    default:
        if (is_log) return 1 + scale(-40, -1);
        if (is_arc) return sign(1 - fabs(scale(-50, 0)));
        return round(unit() * 2000) / (rnd() & 1 ? 64 : 100);
    }
}
static void input2(double *x, double *y) {
    switch (rnd() % 5) {
    case 0: *x = any_bits(), *y = any_bits(); break;
    case 1: *x = scale(-60, 60), *y = scale(-60, 60); break;
    case 2: *x = unit() * 100, *y = (unit() - 0.5) * 100; break;
    case 3: *x = round(unit() * 100), *y = round(unit() * 40) - 20; break;
    default: *x = 1 + scale(-40, -2), *y = scale(0, 30);
    }
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    state = 0x1234567 + 7919 * strtoull(argv[1], 0, 10);
    for (int i = 0; i < 20; i++) rnd();
    int fail = 0;
    for (int f = 0; f < 10; f++) {
        const char *name = f < 8 ? f1[f].name : f == 8 ? "pow" : "atan2";
        long n = 0, bad = 0;
        for (double end = now() + atof(argv[2]); now() < end;)
            for (int i = 0; i < 2000; i++, n++) {
                double x, y = 0, a, b;
                if (f < 8) {
                    x = input1(f);
                    a = f1[f].fast(x), b = f1[f].slow(x);
                } else {
                    input2(&x, &y);
                    a = f == 8 ? ff_m_pow(x, y) : ff_m_atan2(y, x);
                    b = f == 8 ? old_pow(x, y) : old_atan2(y, x);
                }
                if (!same(a, b) && !bad++) printf("%s(%a, %a) = %a instead of %a\n", name, x, y, a, b);
            }
        printf("%s %s: %ld of %ld results differ\n", bad ? "FAIL" : "ok  ", name, bad, n);
        fail |= bad != 0;
    }
    return fail;
}
