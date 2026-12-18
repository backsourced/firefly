//! Printing, panics, math, random numbers, time, files, stdin, process.

use crate::text::{bytes, mk_str, mk_string, text};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufWriter, IsTerminal, Write};
use std::sync::Mutex;

thread_local! {
    static OUT: RefCell<BufWriter<std::io::Stdout>> =
        RefCell::new(BufWriter::with_capacity(1 << 16, std::io::stdout()));
    static TTY: bool = std::io::stdout().is_terminal();
    static RNG: Cell<u64> = const { Cell::new(0x9E37_79B9_7F4A_7C15) };
    static LAST_ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

static ARGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn set_args(a: Vec<String>) {
    *ARGS.lock().unwrap() = a;
}

pub fn flush() {
    OUT.with(|o| {
        let _ = o.borrow_mut().flush();
    });
}

fn out(b: &[u8]) {
    OUT.with(|o| {
        let _ = o.borrow_mut().write_all(b);
    });
}

/// Report a runtime error (file id is stripped from the encoded line) and exit.
pub fn rt_error(line: i64, msg: &str) -> ! {
    flush();
    if line > 0 && (line >> 20) != 1 {
        eprintln!("runtime error (line {}): {msg}", line & 0xFFFFF);
    } else {
        eprintln!("runtime error: {msg}");
    }
    std::process::exit(1);
}


fn set_err(s: String) {
    LAST_ERR.with(|e| *e.borrow_mut() = s);
}

crate::rt_functions! { table_sys;
    fn firefly_print_int(v: i64) {
        out(v.to_string().as_bytes());
    }
    fn firefly_print_float(v: f64) {
        out(format!("{v:?}").as_bytes());
    }
    fn firefly_print_bool(v: i64) {
        out(if v & 1 != 0 { b"true" } else { b"false" });
    }
    fn firefly_print_str(s: i64) {
        out(bytes(s));
    }
    fn firefly_print_sp() {
        out(b" ");
    }
    fn firefly_print_nl() {
        out(b"\n");
        if TTY.with(|t| *t) {
            flush();
        }
    }
    fn firefly_flush() {
        flush();
    }
    fn firefly_panic(msg: i64, line: i64) {
        flush();
        eprintln!("panic (line {}): {}", line & 0xFFFFF, text(msg));
        std::process::exit(1);
    }
    fn firefly_panic_bounds(idx: i64, len: i64, line: i64) {
        rt_error(line, &format!("index {idx} is out of bounds for length {len}"));
    }
    fn firefly_panic_div(line: i64) {
        rt_error(line, "integer division by zero");
    }
    fn firefly_panic_noreturn(line: i64) {
        rt_error(line, "function ended without returning a value");
    }
    fn firefly_panic_match(line: i64) {
        rt_error(line, "no match arm matched the value");
    }
    fn firefly_exit(code: i64) {
        flush();
        std::process::exit(code as i32);
    }
    fn firefly_ipow(base: i64, exp: i64, line: i64) -> i64 {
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
    fn firefly_sin(x: f64) -> f64 { x.sin() }
    fn firefly_cos(x: f64) -> f64 { x.cos() }
    fn firefly_tan(x: f64) -> f64 { x.tan() }
    fn firefly_asin(x: f64) -> f64 { x.asin() }
    fn firefly_acos(x: f64) -> f64 { x.acos() }
    fn firefly_atan(x: f64) -> f64 { x.atan() }
    fn firefly_sinh(x: f64) -> f64 { x.sinh() }
    fn firefly_cosh(x: f64) -> f64 { x.cosh() }
    fn firefly_tanh(x: f64) -> f64 { x.tanh() }
    fn firefly_exp(x: f64) -> f64 { x.exp() }
    fn firefly_ln(x: f64) -> f64 { x.ln() }
    fn firefly_log10(x: f64) -> f64 { x.log10() }
    fn firefly_round(x: f64) -> f64 { x.round() }
    fn firefly_cbrt(x: f64) -> f64 { x.cbrt() }
    fn firefly_pow(a: f64, b: f64) -> f64 { a.powf(b) }
    fn firefly_atan2(a: f64, b: f64) -> f64 { a.atan2(b) }
    fn firefly_hypot(a: f64, b: f64) -> f64 { a.hypot(b) }
    fn firefly_fmod(a: f64, b: f64) -> f64 { a % b }
    fn firefly_rand() -> f64 {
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
    fn firefly_seed(n: i64) {
        RNG.with(|r| r.set((n as u64) ^ 0x9E37_79B9_7F4A_7C15 | 1));
    }
    fn firefly_clock() -> f64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
    }
    fn firefly_args() -> i64 {
        let l = crate::coll::firefly_list_new(1);
        let args = ARGS.lock().unwrap().clone();
        for a in args {
            let s = mk_string(&a);
            crate::coll::firefly_list_push(l, s);
        }
        l
    }
    // returns 0 at end of input
    fn firefly_read_line() -> i64 {
        flush();
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => 0,
            Ok(_) => {
                while line.ends_with('\n') || line.ends_with('\r') {
                    line.pop();
                }
                mk_string(&line)
            }
        }
    }
    // returns 0 on error (see firefly_last_error)
    fn firefly_read_file(path: i64) -> i64 {
        match std::fs::read(&*text(path)) {
            Ok(b) => mk_str(&b),
            Err(e) => {
                set_err(e.to_string());
                0
            }
        }
    }
    fn firefly_write_file(path: i64, content: i64, append: i64) -> i64 {
        let res = if append != 0 {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&*text(path))
                .and_then(|mut f| f.write_all(bytes(content)))
        } else {
            std::fs::write(&*text(path), bytes(content))
        };
        match res {
            Ok(()) => 1,
            Err(e) => {
                set_err(e.to_string());
                0
            }
        }
    }
    fn firefly_file_exists(path: i64) -> i64 {
        std::path::Path::new(&*text(path)).exists() as i64
    }
    fn firefly_last_error() -> i64 {
        LAST_ERR.with(|e| mk_string(&e.borrow()))
    }
}
