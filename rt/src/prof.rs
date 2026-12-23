//! `firefly profile`: per-function timing for C-backend builds compiled with
//! `-finstrument-functions`. The C compiler calls `__cyg_profile_func_enter/exit` around every
//! Firefly function (the runtime itself is not instrumented). Each thread keeps a stack of
//! active calls; at exit the summed self time, inclusive time (counted once per outermost
//! activation, so recursion is not double-counted) and call counts are printed, sorted by
//! self time, with Firefly names from the table the generated C passes to `firefly_prof_init`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static TABLE: AtomicUsize = AtomicUsize::new(0);
static TABLE_N: AtomicUsize = AtomicUsize::new(0);
static START: Mutex<Option<Instant>> = Mutex::new(None);
static GLOBAL: Mutex<Option<HashMap<usize, Stat>>> = Mutex::new(None);

#[derive(Default, Clone, Copy)]
struct Stat {
    calls: u64,
    total_ns: u64,
    self_ns: u64,
}

struct Frame {
    f: usize,
    start: Instant,
    child_ns: u64,
}

struct Local {
    stack: Vec<Frame>,
    depth: HashMap<usize, u32>,
    stats: HashMap<usize, Stat>,
}

impl Drop for Local {
    fn drop(&mut self) {
        merge(&mut self.stats);
    }
}

thread_local! {
    static LOCAL: RefCell<Local> = RefCell::new(Local { stack: Vec::new(), depth: HashMap::new(), stats: HashMap::new() });
}

fn merge(stats: &mut HashMap<usize, Stat>) {
    if stats.is_empty() {
        return;
    }
    let mut g = GLOBAL.lock().unwrap();
    let g = g.get_or_insert_with(HashMap::new);
    for (f, s) in stats.drain() {
        let e = g.entry(f).or_default();
        e.calls += s.calls;
        e.total_ns += s.total_ns;
        e.self_ns += s.self_ns;
    }
}

#[no_mangle]
pub extern "C" fn __cyg_profile_func_enter(f: *const (), _site: *const ()) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let _ = LOCAL.try_with(|l| {
        let mut l = l.borrow_mut();
        *l.depth.entry(f as usize).or_insert(0) += 1;
        l.stack.push(Frame { f: f as usize, start: Instant::now(), child_ns: 0 });
    });
}

#[no_mangle]
pub extern "C" fn __cyg_profile_func_exit(f: *const (), _site: *const ()) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let _ = LOCAL.try_with(|l| {
        let mut l = l.borrow_mut();
        // unwind to the matching frame (an exception may have skipped exits)
        while let Some(fr) = l.stack.pop() {
            let ns = fr.start.elapsed().as_nanos() as u64;
            let d = l.depth.entry(fr.f).or_insert(1);
            *d = d.saturating_sub(1);
            let outermost = *d == 0;
            let s = l.stats.entry(fr.f).or_default();
            s.calls += 1;
            s.self_ns += ns.saturating_sub(fr.child_ns);
            if outermost {
                s.total_ns += ns;
            }
            if let Some(parent) = l.stack.last_mut() {
                parent.child_ns += ns;
            }
            if fr.f == f as usize {
                break;
            }
        }
    });
}

/// Name of a function address, from the table in the generated C.
fn name_of(f: usize) -> String {
    let (t, n) = (TABLE.load(Ordering::Relaxed), TABLE_N.load(Ordering::Relaxed));
    for i in 0..n {
        // struct { void *f; const char *name; }
        let (fp, np) = unsafe { (*((t + i * 16) as *const usize), *((t + i * 16 + 8) as *const *const std::os::raw::c_char)) };
        if fp == f && !np.is_null() {
            return unsafe { std::ffi::CStr::from_ptr(np) }.to_string_lossy().into_owned();
        }
    }
    format!("<0x{f:x}>")
}

/// Print the report (once): called when the program ends.
pub fn report() {
    if !ON.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = LOCAL.try_with(|l| merge(&mut l.borrow_mut().stats));
    let wall = START.lock().unwrap().map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
    let g = GLOBAL.lock().unwrap().take().unwrap_or_default();
    let mut rows: Vec<(String, Stat)> = g.into_iter().map(|(f, s)| (name_of(f), s)).filter(|(n, _)| !n.starts_with("<0x")).collect();
    rows.sort_by(|a, b| b.1.self_ns.cmp(&a.1.self_ns));
    let all_self: u64 = rows.iter().map(|r| r.1.self_ns).sum::<u64>().max(1);
    let mut out = String::new();
    out.push_str(&format!("\nFirefly profile: {:.3} s wall time; time per function (self = in the function itself)\n", wall));
    out.push_str(&format!("{:>10} {:>7} {:>11} {:>12}  {}\n", "self ms", "self %", "total ms", "calls", "function"));
    let shown: Vec<&(String, Stat)> = rows.iter().take(30).filter(|r| r.1.self_ns * 1000 >= all_self || r.1.total_ns * 100 >= all_self).collect();
    let hidden = rows.len() - shown.len();
    for (name, s) in shown {
        out.push_str(&format!(
            "{:>10.2} {:>6.1}% {:>11.2} {:>12}  {}\n",
            s.self_ns as f64 / 1e6,
            100.0 * s.self_ns as f64 / all_self as f64,
            s.total_ns as f64 / 1e6,
            s.calls,
            name
        ));
    }
    if hidden > 0 {
        out.push_str(&format!("  ({hidden} more functions under 0.1% each)\n"));
    }
    out.push_str("(an instrumented build: each call is timed, which adds a little to every call, so tiny functions called\n millions of times look slower than they are; compare functions with each other, not with plain runs)\n");
    if let Ok(p) = std::env::var("FIREFLY_PROFILE_EXACT_OUT") {
        let _ = std::fs::write(p, &out);
    } else {
        eprint!("{out}");
    }
}

crate::rt_functions! { table_prof;
    fn firefly_prof_init(table: i64, n: i64) {
        TABLE.store(table as usize, Ordering::SeqCst);
        TABLE_N.store(n as usize, Ordering::SeqCst);
        *START.lock().unwrap() = Some(Instant::now());
        ON.store(true, Ordering::SeqCst);
    }
}
