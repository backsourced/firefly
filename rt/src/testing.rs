//! What `firefly test` and `firefly bench` need in the running program: marks between the output
//! of the tests, the place an error came from, a fine clock, and counters for `--coverage`.

use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

/// How often each counted line ran.
static COUNTS: OnceLock<Box<[AtomicU32]>> = OnceLock::new();

fn save_counts() {
    let (Some(counts), Some(path)) = (COUNTS.get(), std::env::var_os("FIREFLY_COVERAGE")) else { return };
    let mut text = String::new();
    for c in counts.iter() {
        text.push_str(&c.load(Ordering::Relaxed).to_string());
        text.push('\n');
    }
    // written next to it first: a test may be stopped at any moment
    let tmp = std::path::PathBuf::from(&path).with_extension("new");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

crate::rt_functions! { table_testing;
    // A line for the test runner on both outputs, so that it can tell what each test printed.
    fn firefly_test_mark(s: i64) {
        let line = format!("\x01firefly {}\n", crate::text::text(s));
        crate::sys::flush();
        let _ = std::io::stderr().write_all(line.as_bytes());
        let mut o = std::io::stdout();
        let _ = o.write_all(line.as_bytes()).and_then(|_| o.flush());
        save_counts();
    }
    // The call stack of the error caught last, one `name (file:line)` per line.
    fn firefly_trace_text() -> i64 {
        crate::text::mk_string(&crate::trace::take_text())
    }
    // Nanoseconds since some moment before the program's first call.
    fn firefly_now_ns() -> i64 {
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as i64
    }
    // The optimizer must assume that this uses the value.
    fn firefly_keep(x: i64) {
        std::hint::black_box(x);
    }
    fn firefly_cov_start(n: i64) {
        COUNTS.get_or_init(|| (0..n.max(0)).map(|_| AtomicU32::new(0)).collect());
    }
    fn firefly_cov_hit(i: i64) {
        if let Some(c) = COUNTS.get().and_then(|c| c.get(i as usize)) {
            // (a count that is a little off is fine, one that wraps to 0 is not)
            let n = c.load(Ordering::Relaxed);
            c.store(n.saturating_add(1), Ordering::Relaxed);
        }
    }
    fn firefly_cov_save() {
        save_counts();
    }
}
