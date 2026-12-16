//! Runtime support called from JIT-compiled Firefly code.
//!
//! Array layout (all elements are 8 bytes):
//!   word 0   : length (i64)
//!   word 1.. : elements (i64 or f64 bits)
//! Arrays are heap-allocated and, in this first version, never freed.

use std::cell::{Cell, RefCell};
use std::io::{BufWriter, IsTerminal, Write};

#[derive(Clone, Copy)]
pub enum RtTy {
    I64,
    F64,
}

pub struct RtFn {
    pub name: &'static str,
    pub addr: *const u8,
    pub params: Vec<RtTy>,
    pub ret: Option<RtTy>,
}

// ------------------------------------------------------------------ output

thread_local! {
    static OUT: RefCell<BufWriter<std::io::Stdout>> =
        RefCell::new(BufWriter::with_capacity(1 << 16, std::io::stdout()));
    static TTY: bool = std::io::stdout().is_terminal();
    static RNG: Cell<u64> = const { Cell::new(0x9E37_79B9_7F4A_7C15) };
}

pub fn flush() {
    OUT.with(|o| {
        let _ = o.borrow_mut().flush();
    });
}

fn out(s: &str) {
    OUT.with(|o| {
        let _ = o.borrow_mut().write_all(s.as_bytes());
    });
}

fn rt_error(line: i64, msg: &str) -> ! {
    flush();
    eprintln!("runtime error (line {line}): {msg}");
    std::process::exit(1);
}

// ------------------------------------------------------------------- print

extern "C" fn firefly_print_int(v: i64) {
    out(&v.to_string());
}
extern "C" fn firefly_print_float(v: f64) {
    out(&format!("{v:?}"));
}
extern "C" fn firefly_print_bool(v: i64) {
    out(if v & 1 != 0 { "true" } else { "false" });
}
extern "C" fn firefly_print_str(ptr: i64, len: i64) {
    let s = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len as usize)) };
    out(s);
}
extern "C" fn firefly_print_fmt(v: f64, digits: i64) {
    let d = digits.clamp(0, 30) as usize;
    out(&format!("{v:.d$}"));
}
extern "C" fn firefly_print_sp() {
    out(" ");
}
extern "C" fn firefly_print_nl() {
    out("\n");
    if TTY.with(|t| *t) {
        flush();
    }
}

unsafe fn hdr(p: i64) -> (usize, *mut u64) {
    let ptr = p as *mut u64;
    unsafe { (*ptr as usize, ptr.add(1)) }
}

extern "C" fn firefly_print_arr_i(a: i64) {
    let (n, p) = unsafe { hdr(a) };
    let mut s = String::from("[");
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&(unsafe { *p.add(i) } as i64).to_string());
    }
    s.push(']');
    out(&s);
}
extern "C" fn firefly_print_arr_f(a: i64) {
    let (n, p) = unsafe { hdr(a) };
    let mut s = String::from("[");
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&format!("{:?}", f64::from_bits(unsafe { *p.add(i) })));
    }
    s.push(']');
    out(&s);
}

// ------------------------------------------------------------------ errors

extern "C" fn firefly_panic_bounds(idx: i64, len: i64, line: i64) {
    rt_error(line, &format!("index {idx} is out of bounds for array of length {len}"));
}
extern "C" fn firefly_panic_div(line: i64) {
    rt_error(line, "integer division by zero");
}
extern "C" fn firefly_panic_noreturn(line: i64) {
    rt_error(line, "function ended without returning a value");
}

// ------------------------------------------------------------------ arrays

fn alloc_words(n: usize) -> i64 {
    let mut v = vec![0u64; n + 1];
    v[0] = n as u64;
    Box::leak(v.into_boxed_slice()).as_mut_ptr() as i64
}

extern "C" fn firefly_alloc(n: i64, line: i64) -> i64 {
    if n < 0 {
        rt_error(line, &format!("cannot create an array of negative length {n}"));
    }
    if n > (1i64 << 36) {
        rt_error(line, &format!("array length {n} is too large"));
    }
    alloc_words(n as usize)
}

extern "C" fn firefly_copy(a: i64) -> i64 {
    let (n, p) = unsafe { hdr(a) };
    let out = alloc_words(n);
    unsafe {
        std::ptr::copy_nonoverlapping(p, (out as *mut u64).add(1), n);
    }
    out
}

#[inline(always)]
unsafe fn zip_f(a: i64, b: i64, line: i64, f: impl Fn(f64, f64) -> f64) -> i64 {
    unsafe {
        let (n, pa) = hdr(a);
        let (m, pb) = hdr(b);
        if n != m {
            rt_error(line, &format!("array length mismatch: {n} vs {m}"));
        }
        let out = alloc_words(n);
        let po = (out as *mut u64).add(1);
        for i in 0..n {
            *po.add(i) = f(f64::from_bits(*pa.add(i)), f64::from_bits(*pb.add(i))).to_bits();
        }
        out
    }
}
#[inline(always)]
unsafe fn zip_i(a: i64, b: i64, line: i64, f: impl Fn(i64, i64) -> i64) -> i64 {
    unsafe {
        let (n, pa) = hdr(a);
        let (m, pb) = hdr(b);
        if n != m {
            rt_error(line, &format!("array length mismatch: {n} vs {m}"));
        }
        let out = alloc_words(n);
        let po = (out as *mut u64).add(1);
        for i in 0..n {
            *po.add(i) = f(*pa.add(i) as i64, *pb.add(i) as i64) as u64;
        }
        out
    }
}
/// array (op) scalar when `swap` is false, scalar (op) array when true
#[inline(always)]
unsafe fn map_f(a: i64, s: f64, swap: bool, f: impl Fn(f64, f64) -> f64) -> i64 {
    unsafe {
        let (n, pa) = hdr(a);
        let out = alloc_words(n);
        let po = (out as *mut u64).add(1);
        for i in 0..n {
            let x = f64::from_bits(*pa.add(i));
            *po.add(i) = (if swap { f(s, x) } else { f(x, s) }).to_bits();
        }
        out
    }
}
#[inline(always)]
unsafe fn map_i(a: i64, s: i64, swap: bool, f: impl Fn(i64, i64) -> i64) -> i64 {
    unsafe {
        let (n, pa) = hdr(a);
        let out = alloc_words(n);
        let po = (out as *mut u64).add(1);
        for i in 0..n {
            let x = *pa.add(i) as i64;
            *po.add(i) = (if swap { f(s, x) } else { f(x, s) }) as u64;
        }
        out
    }
}

fn idiv(line: i64, x: i64, y: i64) -> i64 {
    if y == 0 {
        rt_error(line, "integer division by zero");
    }
    x.wrapping_div(y)
}

// op codes: 0 add, 1 sub, 2 mul, 3 div
extern "C" fn firefly_arr_aa_f(op: i64, a: i64, b: i64, line: i64) -> i64 {
    unsafe {
        match op {
            0 => zip_f(a, b, line, |x, y| x + y),
            1 => zip_f(a, b, line, |x, y| x - y),
            2 => zip_f(a, b, line, |x, y| x * y),
            _ => zip_f(a, b, line, |x, y| x / y),
        }
    }
}
extern "C" fn firefly_arr_aa_i(op: i64, a: i64, b: i64, line: i64) -> i64 {
    unsafe {
        match op {
            0 => zip_i(a, b, line, |x, y| x.wrapping_add(y)),
            1 => zip_i(a, b, line, |x, y| x.wrapping_sub(y)),
            2 => zip_i(a, b, line, |x, y| x.wrapping_mul(y)),
            _ => zip_i(a, b, line, |x, y| idiv(line, x, y)),
        }
    }
}
extern "C" fn firefly_arr_as_f(op: i64, a: i64, s: f64, _line: i64) -> i64 {
    unsafe {
        match op {
            0 => map_f(a, s, false, |x, y| x + y),
            1 => map_f(a, s, false, |x, y| x - y),
            2 => map_f(a, s, false, |x, y| x * y),
            _ => map_f(a, s, false, |x, y| x / y),
        }
    }
}
extern "C" fn firefly_arr_sa_f(op: i64, s: f64, a: i64, _line: i64) -> i64 {
    unsafe {
        match op {
            0 => map_f(a, s, true, |x, y| x + y),
            1 => map_f(a, s, true, |x, y| x - y),
            2 => map_f(a, s, true, |x, y| x * y),
            _ => map_f(a, s, true, |x, y| x / y),
        }
    }
}
extern "C" fn firefly_arr_as_i(op: i64, a: i64, s: i64, line: i64) -> i64 {
    unsafe {
        match op {
            0 => map_i(a, s, false, |x, y| x.wrapping_add(y)),
            1 => map_i(a, s, false, |x, y| x.wrapping_sub(y)),
            2 => map_i(a, s, false, |x, y| x.wrapping_mul(y)),
            _ => map_i(a, s, false, |x, y| idiv(line, x, y)),
        }
    }
}
extern "C" fn firefly_arr_sa_i(op: i64, s: i64, a: i64, line: i64) -> i64 {
    unsafe {
        match op {
            0 => map_i(a, s, true, |x, y| x.wrapping_add(y)),
            1 => map_i(a, s, true, |x, y| x.wrapping_sub(y)),
            2 => map_i(a, s, true, |x, y| x.wrapping_mul(y)),
            _ => map_i(a, s, true, |x, y| idiv(line, x, y)),
        }
    }
}

extern "C" fn firefly_sum_f(a: i64) -> f64 {
    let (n, p) = unsafe { hdr(a) };
    let mut s = 0.0;
    for i in 0..n {
        s += f64::from_bits(unsafe { *p.add(i) });
    }
    s
}
extern "C" fn firefly_sum_i(a: i64) -> i64 {
    let (n, p) = unsafe { hdr(a) };
    let mut s = 0i64;
    for i in 0..n {
        s = s.wrapping_add(unsafe { *p.add(i) } as i64);
    }
    s
}
extern "C" fn firefly_dot_f(a: i64, b: i64, line: i64) -> f64 {
    let (n, pa) = unsafe { hdr(a) };
    let (m, pb) = unsafe { hdr(b) };
    if n != m {
        rt_error(line, &format!("array length mismatch: {n} vs {m}"));
    }
    let mut s = 0.0;
    for i in 0..n {
        s += f64::from_bits(unsafe { *pa.add(i) }) * f64::from_bits(unsafe { *pb.add(i) });
    }
    s
}
extern "C" fn firefly_dot_i(a: i64, b: i64, line: i64) -> i64 {
    let (n, pa) = unsafe { hdr(a) };
    let (m, pb) = unsafe { hdr(b) };
    if n != m {
        rt_error(line, &format!("array length mismatch: {n} vs {m}"));
    }
    let mut s = 0i64;
    for i in 0..n {
        s = s.wrapping_add((unsafe { *pa.add(i) } as i64).wrapping_mul(unsafe { *pb.add(i) } as i64));
    }
    s
}

// -------------------------------------------------------------------- math

extern "C" fn firefly_ipow(base: i64, exp: i64, line: i64) -> i64 {
    if exp < 0 {
        rt_error(line, "negative exponent in integer power (use float operands)");
    }
    let (mut b, mut e, mut r) = (base, exp as u64, 1i64);
    while e > 0 {
        if e & 1 == 1 {
            r = r.wrapping_mul(b);
        }
        b = b.wrapping_mul(b);
        e >>= 1;
    }
    r
}

macro_rules! f1 {
    ($name:ident, $m:ident) => {
        extern "C" fn $name(x: f64) -> f64 {
            x.$m()
        }
    };
}
f1!(firefly_sin, sin);
f1!(firefly_cos, cos);
f1!(firefly_tan, tan);
f1!(firefly_asin, asin);
f1!(firefly_acos, acos);
f1!(firefly_atan, atan);
f1!(firefly_exp, exp);
f1!(firefly_ln, ln);
f1!(firefly_log10, log10);
f1!(firefly_round, round);
extern "C" fn firefly_pow(a: f64, b: f64) -> f64 {
    a.powf(b)
}
extern "C" fn firefly_atan2(a: f64, b: f64) -> f64 {
    a.atan2(b)
}
extern "C" fn firefly_fmod(a: f64, b: f64) -> f64 {
    a % b
}

// ------------------------------------------------------------- rand / time

extern "C" fn firefly_rand() -> f64 {
    RNG.with(|r| {
        let mut x = r.get();
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        r.set(x);
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (v >> 11) as f64 / (1u64 << 53) as f64
    })
}
extern "C" fn firefly_seed(n: i64) {
    RNG.with(|r| r.set((n as u64) ^ 0x9E37_79B9_7F4A_7C15 | 1));
}
extern "C" fn firefly_clock() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ------------------------------------------------------------------- table

pub fn table() -> Vec<RtFn> {
    use RtTy::{F64, I64};
    macro_rules! f {
        ($name:ident, [$($p:expr),*], $ret:expr) => {
            RtFn { name: stringify!($name), addr: $name as *const u8, params: vec![$($p),*], ret: $ret }
        };
    }
    vec![
        f!(firefly_print_int, [I64], None),
        f!(firefly_print_float, [F64], None),
        f!(firefly_print_bool, [I64], None),
        f!(firefly_print_str, [I64, I64], None),
        f!(firefly_print_fmt, [F64, I64], None),
        f!(firefly_print_sp, [], None),
        f!(firefly_print_nl, [], None),
        f!(firefly_print_arr_i, [I64], None),
        f!(firefly_print_arr_f, [I64], None),
        f!(firefly_panic_bounds, [I64, I64, I64], None),
        f!(firefly_panic_div, [I64], None),
        f!(firefly_panic_noreturn, [I64], None),
        f!(firefly_alloc, [I64, I64], Some(I64)),
        f!(firefly_copy, [I64], Some(I64)),
        f!(firefly_arr_aa_f, [I64, I64, I64, I64], Some(I64)),
        f!(firefly_arr_aa_i, [I64, I64, I64, I64], Some(I64)),
        f!(firefly_arr_as_f, [I64, I64, F64, I64], Some(I64)),
        f!(firefly_arr_sa_f, [I64, F64, I64, I64], Some(I64)),
        f!(firefly_arr_as_i, [I64, I64, I64, I64], Some(I64)),
        f!(firefly_arr_sa_i, [I64, I64, I64, I64], Some(I64)),
        f!(firefly_sum_f, [I64], Some(F64)),
        f!(firefly_sum_i, [I64], Some(I64)),
        f!(firefly_dot_f, [I64, I64, I64], Some(F64)),
        f!(firefly_dot_i, [I64, I64, I64], Some(I64)),
        f!(firefly_ipow, [I64, I64, I64], Some(I64)),
        f!(firefly_sin, [F64], Some(F64)),
        f!(firefly_cos, [F64], Some(F64)),
        f!(firefly_tan, [F64], Some(F64)),
        f!(firefly_asin, [F64], Some(F64)),
        f!(firefly_acos, [F64], Some(F64)),
        f!(firefly_atan, [F64], Some(F64)),
        f!(firefly_exp, [F64], Some(F64)),
        f!(firefly_ln, [F64], Some(F64)),
        f!(firefly_log10, [F64], Some(F64)),
        f!(firefly_round, [F64], Some(F64)),
        f!(firefly_pow, [F64, F64], Some(F64)),
        f!(firefly_atan2, [F64, F64], Some(F64)),
        f!(firefly_fmod, [F64, F64], Some(F64)),
        f!(firefly_rand, [], Some(F64)),
        f!(firefly_seed, [I64], None),
        f!(firefly_clock, [], Some(F64)),
    ]
}
