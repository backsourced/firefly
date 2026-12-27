//! Printing, panics, math, random numbers, time, files, stdin, process.

use crate::text::{bytes, mk_str, mk_string, text};
use std::cell::RefCell;
use std::io::{BufRead, BufWriter, IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Instant;

// Output and the random state are shared by all Firefly threads, which run in parallel.
// Each thread collects its current output line in a thread-local buffer and hands complete
// lines to the shared writer, so lines printed by different threads never mix.
static OUT: LazyLock<Mutex<BufWriter<std::io::Stdout>>> =
    LazyLock::new(|| Mutex::new(BufWriter::with_capacity(1 << 16, std::io::stdout())));
static TTY: LazyLock<bool> = LazyLock::new(|| std::io::stdout().is_terminal());
static RNG: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
static START: OnceLock<Instant> = OnceLock::new();

thread_local! {
    static LINE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static LAST_ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Start the monotonic clock used by `firefly_now_ms` (idempotent).
pub fn init_clock() {
    START.get_or_init(Instant::now);
}

static ARGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn set_args(a: Vec<String>) {
    *ARGS.lock().unwrap_or_else(|e| e.into_inner()) = a;
}

/// Hand this thread's pending (partial) line to the shared writer.
pub fn flush_line() {
    let _ = LINE.try_with(|l| {
        let mut l = l.borrow_mut();
        if !l.is_empty() {
            let _ = OUT.lock().unwrap_or_else(|e| e.into_inner()).write_all(&l);
            l.clear();
        }
    });
}

pub fn flush() {
    flush_line();
    let _ = OUT.lock().unwrap_or_else(|e| e.into_inner()).flush();
}

fn out(b: &[u8]) {
    let _ = LINE.try_with(|l| {
        let mut l = l.borrow_mut();
        l.extend_from_slice(b);
        if l.len() >= 1 << 16 {
            let _ = OUT.lock().unwrap_or_else(|e| e.into_inner()).write_all(&l);
            l.clear();
        }
    });
}

/// Called by a thread about to report a fatal error. When several threads fail at once, the first
/// one reports and ends the process; the others wait here for that.
pub(crate) fn only_reporter() {
    static TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    thread_local!(static MINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if MINE.with(|m| m.replace(true)) {
        return;
    }
    if TAKEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}

/// Report a runtime error (file id is stripped from the encoded line) and exit.
pub fn rt_error(line: i64, msg: &str) -> ! {
    raise(line, msg, false)
}

/// The closure to call when the program ends (`at_exit`); std keeps it alive. 0: none.
static EXIT_HOOK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Run what the program registered with `at_exit`, once.
pub(crate) fn run_exit_hook() {
    let c = EXIT_HOOK.swap(0, std::sync::atomic::Ordering::SeqCst);
    if c != 0 {
        // SAFETY: a closure is [fnptr, captures...]; fnptr takes the closure as first argument
        let f: extern "C" fn(i64) = unsafe { std::mem::transmute(*(c as *const usize)) };
        f(c);
        flush();
    }
    #[cfg(not(target_arch = "wasm32"))]
    crate::sampler::finish();
    #[cfg(not(target_arch = "wasm32"))]
    crate::files::flush_all();
}

/// `rt_error`; `again`: it was caught before, so show where it first happened.
pub(crate) fn raise(line: i64, msg: &str, again: bool) -> ! {
    crate::recover::unwind(msg, line);
    only_reporter();
    flush();
    if line > 0 && (line >> 20) != 1 {
        eprintln!("runtime error (line {}): {msg}", line & 0xFFFFF);
    } else {
        eprintln!("runtime error: {msg}");
    }
    if again {
        crate::trace::print_uncaught();
    } else {
        crate::trace::print_current();
    }
    run_exit_hook();
    std::process::exit(1);
}

/// Windows says "permission denied" when a folder is opened as a file.
pub fn describe_at(path: &str, e: &std::io::Error) -> String {
    if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied && std::path::Path::new(path).is_dir() {
        return describe(&std::io::ErrorKind::IsADirectory.into());
    }
    describe(e)
}

/// `p`, if the program may read there (see allow.rs).
fn may_read(p: &str) -> std::io::Result<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::allow::read(p);
    #[cfg(target_arch = "wasm32")]
    Ok(p.into())
}

fn may_write(p: &str) -> std::io::Result<std::path::PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::allow::write(p);
    #[cfg(target_arch = "wasm32")]
    Ok(p.into())
}

/// What went wrong, without the number the system uses for it.
pub fn describe(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "no such file or folder".into(),
        std::io::ErrorKind::PermissionDenied => "permission denied".into(),
        std::io::ErrorKind::AlreadyExists => "it already exists".into(),
        std::io::ErrorKind::DirectoryNotEmpty => "the folder is not empty".into(),
        std::io::ErrorKind::IsADirectory => "it is a folder".into(),
        std::io::ErrorKind::NotADirectory => "it is not a folder".into(),
        std::io::ErrorKind::StorageFull => "the disk is full".into(),
        std::io::ErrorKind::ReadOnlyFilesystem => "the disk is read-only".into(),
        _ => {
            let s = e.to_string();
            match s.find(" (os error") {
                Some(i) => s[..i].to_string(),
                None => s,
            }
        }
    }
}

pub(crate) fn set_err(s: String) {
    LAST_ERR.with(|e| *e.borrow_mut() = s);
}

/// Does the class object `obj` conform to class / interface id `id`? (vtable word 0 points to `[n, ids...]`)
fn class_has_id(obj: i64, id: i64) -> bool {
    if obj == 0 {
        return false;
    }
    unsafe {
        let vt = *(obj as *const i64);
        if vt == 0 {
            return false;
        }
        let ids = *(vt as *const i64) as *const i64;
        let n = *ids;
        (0..n).any(|k| *ids.add(1 + k as usize) == id)
    }
}

/// `code`: the operator (+ - * / **), the bits of the type (0: int) from bit 4, unsigned at bit 12.
pub fn overflow_text(a: i64, b: i64, code: i64) -> String {
    let (op, bits, unsigned) = ((code & 15) as usize, code >> 4 & 255, code >> 12 & 1 == 1);
    let show = |v: i64| if unsigned { (v as u64).to_string() } else if v < 0 { format!("({v})") } else { v.to_string() };
    let ty = match (bits, unsigned) {
        (0, _) => "int".to_string(),
        (b, true) => format!("u{b}"),
        (b, false) => format!("i{b}"),
    };
    let sum = if op == 1 && a == 0 { format!("-{}", show(b)) } else { format!("{} {} {}", show(a).trim_matches(|c| c == '(' || c == ')'), ["+", "-", "*", "/", "**"][op.min(4)], show(b)) };
    let hint = if op < 3 { format!(" (`{}%` wraps around instead)", ["+", "-", "*"][op]) } else { String::new() };
    format!("integer overflow: {sum} does not fit in {ty}{hint}")
}

crate::rt_functions! { table_sys;
    fn firefly_is_instance(obj: i64, id: i64) -> i64 {
        class_has_id(obj, id) as i64
    }
    fn firefly_class_cast(obj: i64, id: i64, line: i64) -> i64 {
        if obj != 0 && !class_has_id(obj, id) {
            rt_error(line, "invalid class cast: the object is not an instance of the requested type");
        }
        obj
    }
    fn firefly_print_int(v: i64) {
        out(v.to_string().as_bytes());
    }
    fn firefly_print_uint(v: i64) {
        out((v as u64).to_string().as_bytes());
    }
    fn firefly_print_char(v: i64) {
        let c = char::from_u32(v as u32).unwrap_or('\u{FFFD}');
        let mut b = [0u8; 4];
        out(c.encode_utf8(&mut b).as_bytes());
    }
    fn firefly_print_f32(v: f64) {
        out(format!("{:?}", v as f32).as_bytes());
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
        let _ = LINE.try_with(|l| {
            let mut l = l.borrow_mut();
            l.push(b'\n');
            let mut o = OUT.lock().unwrap_or_else(|e| e.into_inner());
            let _ = o.write_all(&l);
            if *TTY {
                let _ = o.flush();
            }
            l.clear();
        });
    }
    fn firefly_flush() {
        flush();
    }
    fn firefly_panic(msg: i64, line: i64) {
        crate::recover::unwind(&text(msg), line);
        only_reporter();
        flush();
        eprintln!("panic (line {}): {}", line & 0xFFFFF, text(msg));
        crate::trace::print_current();
        run_exit_hook();
        std::process::exit(1);
    }
    fn firefly_panic_bounds(idx: i64, len: i64, line: i64) {
        rt_error(line, &format!("index {idx} is out of bounds for length {len}"));
    }
    fn firefly_panic_div(line: i64) {
        rt_error(line, "integer division by zero");
    }
    fn firefly_panic_overflow(a: i64, b: i64, code: i64, line: i64) {
        rt_error(line, &overflow_text(a, b, code));
    }
    fn firefly_panic_noreturn(line: i64) {
        rt_error(line, "function ended without returning a value");
    }
    fn firefly_panic_match(line: i64) {
        rt_error(line, "no match arm matched the value");
    }
    fn firefly_set_exit_hook(f: i64) {
        EXIT_HOOK.store(f, std::sync::atomic::Ordering::SeqCst);
    }
    fn firefly_exit(code: i64) {
        run_exit_hook();
        flush();
        crate::prof::report();
        crate::sampler::finish();
        std::process::exit(code as i32);
    }
    fn firefly_ipow(base: i64, exp: i64, line: i64) -> i64 {
        if exp < 0 {
            rt_error(line, "negative exponent in integer power (use float operands)");
        }
        let too_big = || -> i64 { rt_error(line, &overflow_text(base, exp, 4)) };
        let (mut b, mut e, mut r) = (base, exp as u64, 1i64);
        while e > 0 {
            if e & 1 == 1 {
                r = r.checked_mul(b).unwrap_or_else(|| too_big());
            }
            e >>= 1;
            if e > 0 {
                b = b.checked_mul(b).unwrap_or_else(|| too_big());
            }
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
        let step = |mut x: u64| {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            x
        };
        let mut old = RNG.load(Ordering::Relaxed);
        while let Err(now) = RNG.compare_exchange_weak(old, step(old), Ordering::Relaxed, Ordering::Relaxed) {
            old = now;
        }
        let x = step(old);
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (v >> 11) as f64 / (1u64 << 53) as f64
    }
    fn firefly_seed(n: i64) {
        RNG.store((n as u64) ^ 0x9E37_79B9_7F4A_7C15 | 1, Ordering::Relaxed);
    }
    fn firefly_clock() -> f64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
    }
    fn firefly_args_count() -> i64 {
        ARGS.lock().unwrap_or_else(|e| e.into_inner()).len() as i64
    }
    // argument i (0-based, program arguments only); "" (null) when out of range
    fn firefly_arg(i: i64) -> i64 {
        // copy first: never allocate (a possible safepoint) while holding a runtime lock
        let a = usize::try_from(i).ok().and_then(|i| ARGS.lock().unwrap_or_else(|e| e.into_inner()).get(i).cloned());
        match a {
            Some(s) => mk_string(&s),
            None => 0,
        }
    }
    // milliseconds since the program started (monotonic)
    fn firefly_now_ms() -> i64 {
        START.get_or_init(Instant::now).elapsed().as_millis() as i64
    }
    fn firefly_unix_time_ms() -> i64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
    }
    // Has the program been asked to end (Ctrl-C, SIGTERM)? From the first call on, such a request
    // no longer ends it at once; a second one does.
    fn firefly_stop_requested() -> i64 {
        stop::watch();
        stop::ASKED.load(std::sync::atomic::Ordering::SeqCst) as i64
    }
    fn firefly_cpu_count() -> i64 {
        std::thread::available_parallelism().map(|n| n.get() as i64).unwrap_or(1)
    }
    // value of an environment variable, or "" (null) when unset
    fn firefly_env_var(name: i64) -> i64 {
        let n = text(name);
        if n.is_empty() || n.contains(['=', '\0']) {
            return 0;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(e) = crate::allow::env(&n) {
            rt_error(0, &e);
        }
        match std::env::var_os(&*n) {
            Some(v) => mk_string(&v.to_string_lossy()),
            None => 0,
        }
    }
    fn firefly_args() -> i64 {
        let l = crate::coll::firefly_list_new(1);
        let args = ARGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
        let r = crate::thread::blocking(|| std::io::stdin().lock().read_line(&mut line));
        match r {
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
        match may_read(&text(path)).and_then(std::fs::read) {
            Ok(b) => mk_str(&b),
            Err(e) => {
                set_err(describe_at(&text(path), &e));
                0
            }
        }
    }
    fn firefly_write_file(path: i64, content: i64, append: i64) -> i64 {
        let res = may_write(&text(path)).and_then(|p| {
            if append != 0 {
                std::fs::OpenOptions::new().create(true).append(true).open(p).and_then(|mut f| f.write_all(bytes(content)))
            } else {
                std::fs::write(p, bytes(content))
            }
        });
        match res {
            Ok(()) => 1,
            Err(e) => {
                set_err(describe_at(&text(path), &e));
                0
            }
        }
    }
    fn firefly_file_exists(path: i64) -> i64 {
        match may_read(&text(path)) {
            Ok(p) => p.exists() as i64,
            // ("no" could be wrong, and the program would go on with it)
            Err(e) => rt_error(0, &format!("cannot look for '{}': {}", text(path), describe(&e))),
        }
    }
    fn firefly_cpu_arch() -> i64 {
        mk_string(match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        })
    }
    fn firefly_os_name() -> i64 {
        mk_string(std::env::consts::OS)
    }
    fn firefly_last_error() -> i64 {
        LAST_ERR.with(|e| mk_string(&e.borrow()))
    }
}

/// Requests to end the program, for `stop_requested()`.
mod stop {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::Once;

    pub static ASKED: AtomicBool = AtomicBool::new(false);
    static WATCHING: Once = Once::new();

    #[cfg(unix)]
    extern "C" fn asked(sig: i32) {
        if ASKED.swap(true, SeqCst) {
            // the second time: as if nobody had been watching
            unsafe {
                libc::signal(sig, libc::SIG_DFL);
                libc::raise(sig);
            }
        }
    }

    #[cfg(unix)]
    pub fn watch() {
        WATCHING.call_once(|| unsafe {
            for sig in [libc::SIGINT, libc::SIGTERM] {
                // (a shell starts background programs with SIGINT ignored: leave that alone)
                let mut old: libc::sigaction = std::mem::zeroed();
                libc::sigaction(sig, std::ptr::null(), &mut old);
                if old.sa_sigaction == libc::SIG_IGN {
                    continue;
                }
                let mut new: libc::sigaction = std::mem::zeroed();
                new.sa_sigaction = asked as extern "C" fn(i32) as usize;
                new.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut new.sa_mask);
                libc::sigaction(sig, &new, std::ptr::null_mut());
            }
        });
    }

    #[cfg(windows)]
    pub fn watch() {
        extern "system" fn asked(_kind: u32) -> i32 {
            // 0: go on to the usual handler, which ends the program
            !ASKED.swap(true, SeqCst) as i32
        }
        extern "system" {
            fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
        }
        WATCHING.call_once(|| unsafe {
            SetConsoleCtrlHandler(asked, 1);
        });
    }

    #[cfg(not(any(unix, windows)))]
    pub fn watch() {
        WATCHING.call_once(|| {});
    }
}
