//! Garbage-collector statistics: every slice of collector work that delays a mutator thread
//! (a stop-the-world pause, an incremental marking or sweeping slice, a `gc_step`) is recorded
//! in a fixed-size histogram (1 µs buckets up to 8 ms, then 1 ms buckets up to 10 s), so
//! percentiles cost no allocation and are exact to 1 µs below 8 ms.
//!
//! `FIREFLY_GC_STATS=1` prints a summary to stderr when the program ends; `gc_stats()` returns
//! the same numbers to the program.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

const FINE: usize = 8192; // 1 µs buckets: [0, 8.192 ms)
const COARSE: usize = 10_000; // 1 ms buckets: [8 ms, 10 s)

pub(crate) struct Hist {
    fine: Vec<u32>,
    coarse: Vec<u32>,
    count: u64,
    total_ns: u64,
    max_ns: u64,
}

impl Hist {
    const fn new() -> Hist {
        Hist { fine: Vec::new(), coarse: Vec::new(), count: 0, total_ns: 0, max_ns: 0 }
    }
    fn add(&mut self, ns: u64) {
        if self.fine.is_empty() {
            self.fine = vec![0; FINE];
            self.coarse = vec![0; COARSE];
        }
        let us = (ns / 1000) as usize;
        if us < FINE {
            self.fine[us] += 1;
        } else {
            self.coarse[(us / 1000).min(COARSE - 1)] += 1;
        }
        self.count += 1;
        self.total_ns += ns;
        self.max_ns = self.max_ns.max(ns);
    }
    /// Upper bound of the bucket holding the `p`-quantile, in ns (exact max for p = 1).
    fn quantile(&self, p: f64) -> u64 {
        if self.count == 0 {
            return 0;
        }
        let want = ((p * self.count as f64).ceil() as u64).clamp(1, self.count);
        let mut seen = 0u64;
        for (i, &c) in self.fine.iter().enumerate() {
            seen += c as u64;
            if seen >= want {
                return ((i as u64 + 1) * 1000).min(self.max_ns);
            }
        }
        for (i, &c) in self.coarse.iter().enumerate() {
            seen += c as u64;
            if seen >= want {
                return ((i as u64 + 1) * 1_000_000).min(self.max_ns);
            }
        }
        self.max_ns
    }
}

pub(crate) struct Stats {
    /// every slice of collector work on a mutator thread (wall-clock)
    pub slices: Hist,
    /// the same slices in thread CPU time (excludes preemption by other processes)
    pub slices_cpu: Hist,
    /// `gc_step` work (requested by the program in idle time; not a pause)
    pub step_ns: u64,
    pub steps: u64,
    /// stop-the-world pauses only (all threads stopped)
    pub stw: Hist,
    pub cycles: u64,
    pub full: u64,
}

static STATS: Mutex<Stats> = Mutex::new(Stats { slices: Hist::new(), slices_cpu: Hist::new(), step_ns: 0, steps: 0, stw: Hist::new(), cycles: 0, full: 0 });
/// bytes marked live by the last completed cycle
pub(crate) static LAST_LIVE: AtomicU64 = AtomicU64::new(0);

fn stats() -> std::sync::MutexGuard<'static, Stats> {
    STATS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Record one slice of collector work on a mutator thread (`stw == false`: the whole time the
/// thread spent in the collector, including any stop-the-world part) or one stop-the-world
/// pause (`stw == true`, recorded separately: the time all threads were stopped).
pub(crate) fn record(ns: u64, stw: bool) {
    let mut s = stats();
    if stw {
        s.stw.add(ns);
    } else {
        s.slices.add(ns);
    }
}

/// A slice of collector work on a mutator thread: wall-clock and thread CPU time.
pub(crate) fn record_slice(ns: u64, cpu_ns: u64) {
    let mut s = stats();
    s.slices.add(ns);
    s.slices_cpu.add(cpu_ns);
}

/// `gc_step` work done in the program's idle time.
pub(crate) fn record_step(ns: u64) {
    let mut s = stats();
    s.step_ns += ns;
    s.steps += 1;
}

pub(crate) fn cycle_done(full: bool) {
    let mut s = stats();
    s.cycles += 1;
    if full {
        s.full += 1;
    }
}

pub(crate) fn reset() {
    let mut s = stats();
    s.slices = Hist::new();
    s.slices_cpu = Hist::new();
    s.stw = Hist::new();
    s.step_ns = 0;
    s.steps = 0;
    s.cycles = 0;
    s.full = 0;
}

/// [cycles, slices, total_ns, max_ns, p50_ns, p99_ns, p999_ns, stw_pauses, stw_max_ns, full_collections,
///  step_ns, cpu_max_ns, cpu_p99_ns]
pub(crate) fn snapshot() -> [i64; 13] {
    let s = stats();
    [
        s.cycles as i64,
        s.slices.count as i64,
        s.slices.total_ns as i64,
        s.slices.max_ns as i64,
        s.slices.quantile(0.5) as i64,
        s.slices.quantile(0.99) as i64,
        s.slices.quantile(0.999) as i64,
        s.stw.count as i64,
        s.stw.max_ns as i64,
        s.full as i64,
        s.step_ns as i64,
        s.slices_cpu.max_ns as i64,
        s.slices_cpu.quantile(0.99) as i64,
    ]
}

pub(crate) fn enabled() -> bool {
    std::env::var_os("FIREFLY_GC_STATS").is_some_and(|v| v != "0" && !v.is_empty())
}

/// The `FIREFLY_GC_STATS=1` summary line(s), printed to stderr at the end of a program.
pub(crate) fn print_summary(mode: &str, heap: usize) {
    let a = snapshot();
    let ms = |ns: i64| ns as f64 / 1e6;
    eprintln!(
        "[gc] mode {mode}: {} cycles ({} full), {} pauses: p50 {:.3} ms, p99 {:.3} ms, p99.9 {:.3} ms, max {:.3} ms, total {:.1} ms (cpu time: p99 {:.3} ms, max {:.3} ms); stop-the-world: {} (max {:.3} ms); gc_step work {:.1} ms; live after last cycle {:.1} MB, heap {:.1} MB",
        a[0],
        a[9],
        a[1],
        ms(a[4]),
        ms(a[5]),
        ms(a[6]),
        ms(a[3]),
        ms(a[2]),
        ms(a[12]),
        ms(a[11]),
        a[7],
        ms(a[8]),
        ms(a[10]),
        LAST_LIVE.load(Relaxed) as f64 / 1048576.0,
        heap as f64 / 1048576.0
    );
}

/// CPU time of the calling thread in ns (diagnostics: separates collector work from preemption).
#[cfg(not(windows))]
pub(crate) fn thread_cpu_ns() -> u64 {
    #[repr(C)]
    struct Ts {
        s: i64,
        ns: i64,
    }
    extern "C" {
        fn clock_gettime(clk: i32, ts: *mut Ts) -> i32;
    }
    let mut t = Ts { s: 0, ns: 0 };
    // CLOCK_THREAD_CPUTIME_ID: 3 on Linux, 16 on macOS
    let id = if cfg!(target_os = "macos") { 16 } else { 3 };
    unsafe { clock_gettime(id, &mut t) };
    t.s as u64 * 1_000_000_000 + t.ns as u64
}

#[cfg(windows)]
pub(crate) fn thread_cpu_ns() -> u64 {
    extern "system" {
        fn GetCurrentThread() -> isize;
        fn GetThreadTimes(thread: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    // FILETIMEs: two 32-bit halves, low first, in units of 100 ns
    let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
    unsafe { GetThreadTimes(GetCurrentThread(), &mut created, &mut exited, &mut kernel, &mut user) };
    (kernel + user) * 100
}
