//! Threads, built on a global interpreter lock (GIL).
//!
//! Exactly one Firefly thread runs at a time. The lock is only released at
//! blocking points (`join`, `cond_wait`, `sleep_ms`, `yield`), so the
//! non-thread-safe collector and runtime never see concurrent access.
//!
//! * The GIL is a FIFO ticket lock living inside one `Mutex<Sched>` (with two
//!   condvars: `TURN_CV` for waiting for a ticket, `WAIT_CV` for cond/join).
//! * Before releasing the GIL a thread spills the callee-saved registers into
//!   its own frame and records its stack pointer in the thread registry
//!   (`parked`). The collector, which only ever runs on the GIL holder, then
//!   scans the current stack from its live sp and every other registered
//!   thread's stack from its recorded sp to its stack top. The closure of a
//!   thread is a root until the thread has finished.
//! * Deadlock: each registered thread records what it waits for (cond
//!   generation or a thread id). Whenever a thread blocks or finishes, if every
//!   live thread waits on something that has not happened yet (sleepers and
//!   threads queued for the GIL are not blocked), the program is dead.
//! * When the main program returns (`run_program`), the process ends; other
//!   threads never get to run again (an epoch counter makes late threads park).

use crate::sys::rt_error;
use std::cell::Cell;
use std::sync::{Condvar, Mutex, MutexGuard};

const THREAD_STACK: usize = 256 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    No,
    Cond(usize, u64),
    Join(i64),
}

struct ThreadInfo {
    id: i64,
    /// Stack pointer recorded when the thread parked (0 = nothing to scan).
    sp: usize,
    /// Highest stack address of the thread (0 = not started yet).
    hi: usize,
    /// Closure root (kept until the thread finishes).
    closure: usize,
    wait: Wait,
}

struct Sched {
    next_ticket: u64,
    serving: u64,
    threads: Vec<ThreadInfo>,
    next_tid: i64,
    conds: Vec<u64>,
    epoch: u64,
}

impl Sched {
    fn me(&mut self, id: i64) -> Option<&mut ThreadInfo> {
        self.threads.iter_mut().find(|t| t.id == id)
    }
    fn exists(&self, id: i64) -> bool {
        self.threads.iter().any(|t| t.id == id)
    }
    /// True when every live thread waits for something that has not happened.
    fn deadlocked(&self) -> bool {
        !self.threads.is_empty()
            && self.threads.iter().all(|t| match t.wait {
                Wait::No => false,
                Wait::Cond(c, gen) => self.conds.get(c).is_none_or(|&g| g == gen),
                Wait::Join(j) => self.exists(j),
            })
    }
}

static SCHED: Mutex<Sched> = Mutex::new(Sched {
    next_ticket: 0,
    serving: 0,
    threads: Vec::new(),
    next_tid: 1,
    conds: Vec::new(),
    epoch: 0,
});
static TURN_CV: Condvar = Condvar::new();
static WAIT_CV: Condvar = Condvar::new();
/// Only one program (GIL domain) at a time; matters for tests that run several.
static PROGRAM: Mutex<()> = Mutex::new(());

thread_local! {
    static TID: Cell<i64> = const { Cell::new(0) };
    static EPOCH: Cell<u64> = const { Cell::new(0) };
}

type Guard = MutexGuard<'static, Sched>;

fn lock() -> Guard {
    SCHED.lock().unwrap_or_else(|e| e.into_inner())
}

fn cv_wait(cv: &Condvar, g: Guard) -> Guard {
    cv.wait(g).unwrap_or_else(|e| e.into_inner())
}

fn park_forever() -> ! {
    loop {
        std::thread::park();
    }
}

/// Take a ticket and wait until it is served (= we own the GIL).
fn acquire(mut g: Guard) -> Guard {
    let my = g.next_ticket;
    g.next_ticket += 1;
    while g.serving != my {
        g = cv_wait(&TURN_CV, g);
    }
    if g.epoch != EPOCH.with(|e| e.get()) {
        // the program this thread belonged to is over: pass the baton, never run
        release(&mut g);
        drop(g);
        park_forever();
    }
    g
}

fn release(s: &mut Sched) {
    s.serving += 1;
    if s.next_ticket > s.serving {
        TURN_CV.notify_all();
    }
}

fn cur() -> i64 {
    TID.with(|t| t.get())
}

fn deadlock_exit() -> ! {
    rt_error(0, "deadlock: all threads are blocked");
}

/// Run `f` as a GIL-release point: registers are spilled into this frame and the
/// stack pointer is passed to `f`, which must record it before releasing the GIL.
#[inline(never)]
fn parked<R>(f: impl FnOnce(usize) -> R) -> R {
    let regs = crate::gc::dump_regs();
    std::hint::black_box(&regs);
    let sp = crate::gc::read_sp();
    let r = f(sp);
    std::hint::black_box(&regs);
    r
}

/// Block while `pred(sched)` holds. The caller already released the GIL.
fn wait_while(mut g: Guard, epoch: u64, pred: impl Fn(&Sched) -> bool) -> Guard {
    while pred(&g) {
        g = cv_wait(&WAIT_CV, g);
    }
    if g.epoch != epoch {
        drop(g);
        park_forever();
    }
    g
}

// ---------------------------------------------------------------- GC support

/// Stack ranges of all other threads and the words that are roots on their own.
pub(crate) fn gc_roots() -> (Vec<(usize, usize)>, Vec<usize>) {
    let me = cur();
    let g = lock();
    let mut ranges = Vec::new();
    let mut words = Vec::new();
    for t in &g.threads {
        if t.closure != 0 {
            words.push(t.closure);
        }
        if t.id != me && t.sp != 0 && t.hi > t.sp {
            ranges.push((t.sp, t.hi));
        }
    }
    (ranges, words)
}

pub(crate) fn set_current_hi(hi: usize) {
    let id = cur();
    let mut g = lock();
    if let Some(t) = g.me(id) {
        t.hi = hi;
    }
}

// ---------------------------------------------------------------- program

struct ProgramEnd;
impl Drop for ProgramEnd {
    fn drop(&mut self) {
        let mut g = lock();
        g.epoch += 1; // threads of this program may never run again
        g.threads.clear();
        g.conds.clear();
        g.next_tid = 1;
        release(&mut g);
        WAIT_CV.notify_all();
    }
}

/// Run `entry` as the main Firefly thread (id 0) holding the GIL.
pub(crate) fn run_main(entry: extern "C" fn()) {
    let _only = PROGRAM.lock().unwrap_or_else(|e| e.into_inner());
    let marker = 0usize;
    let base = std::hint::black_box(&marker) as *const usize as usize + 64;
    {
        let mut g = lock();
        g.epoch += 1;
        g.threads.clear();
        g.conds.clear();
        g.next_tid = 1;
        g.threads.push(ThreadInfo { id: 0, sp: 0, hi: base, closure: 0, wait: Wait::No });
        TID.with(|t| t.set(0));
        EPOCH.with(|e| e.set(g.epoch));
        let g = acquire(g);
        drop(g);
    }
    crate::gc::set_stack_base(base);
    crate::sys::init_clock();
    let _end = ProgramEnd;
    entry();
    crate::sys::flush();
}

// ---------------------------------------------------------------- spawned threads

fn thread_main(id: i64, closure: usize, epoch: u64) {
    TID.with(|t| t.set(id));
    EPOCH.with(|e| e.set(epoch));
    let marker = 0usize;
    let hi = std::hint::black_box(&marker) as *const usize as usize + 64;
    crate::gc::set_stack_base_local(hi);
    let mut g = lock();
    if g.epoch != epoch {
        return;
    }
    if let Some(t) = g.me(id) {
        t.hi = hi;
    }
    drop(acquire(g));
    // SAFETY: a closure is [fnptr, captures...]; fnptr takes the closure as first argument.
    let f: extern "C" fn(i64) = unsafe { std::mem::transmute(*(closure as *const usize)) };
    f(closure as i64);
    let mut g = lock();
    g.threads.retain(|t| t.id != id);
    WAIT_CV.notify_all();
    release(&mut g);
    if g.deadlocked() {
        deadlock_exit();
    }
}

crate::rt_functions! { table_thread;
    fn firefly_thread_spawn(closure: i64) -> i64 {
        if closure == 0 {
            rt_error(0, "cannot start a thread from a null closure");
        }
        let (id, epoch) = {
            let mut g = lock();
            let id = g.next_tid;
            g.next_tid += 1;
            g.threads.push(ThreadInfo { id, sp: 0, hi: 0, closure: closure as usize, wait: Wait::No });
            (id, g.epoch)
        };
        let c = closure as usize;
        let r = std::thread::Builder::new()
            .stack_size(THREAD_STACK)
            .spawn(move || thread_main(id, c, epoch));
        if r.is_err() {
            lock().threads.retain(|t| t.id != id);
            rt_error(0, "could not start a thread");
        }
        id
    }
    fn firefly_thread_join(id: i64) {
        if id == cur() {
            rt_error(0, "a thread cannot join itself");
        }
        if !lock().exists(id) {
            return;
        }
        let me = cur();
        let epoch = EPOCH.with(|e| e.get());
        parked(|sp| {
            let mut g = lock();
            if !g.exists(id) {
                return;
            }
            if let Some(t) = g.me(me) {
                t.sp = sp;
                t.wait = Wait::Join(id);
            }
            release(&mut g);
            if g.deadlocked() {
                deadlock_exit();
            }
            let g = wait_while(g, epoch, |s| s.exists(id));
            let mut g = acquire(g);
            if let Some(t) = g.me(me) {
                t.wait = Wait::No;
            }
        });
    }
    fn firefly_thread_yield() {
        let me = cur();
        parked(|sp| {
            let mut g = lock();
            if g.next_ticket == g.serving + 1 {
                return; // nobody else wants the GIL
            }
            if let Some(t) = g.me(me) {
                t.sp = sp;
            }
            release(&mut g);
            drop(acquire(g));
        });
    }
    fn firefly_thread_sleep_ms(ms: i64) {
        let me = cur();
        parked(|sp| {
            let mut g = lock();
            if let Some(t) = g.me(me) {
                t.sp = sp;
            }
            release(&mut g);
            drop(g);
            std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64));
            drop(acquire(lock()));
        });
    }
    fn firefly_thread_current() -> i64 {
        cur()
    }
    fn firefly_cond_new() -> i64 {
        let mut g = lock();
        g.conds.push(0);
        g.conds.len() as i64
    }
    fn firefly_cond_wait(c: i64) {
        let me = cur();
        let epoch = EPOCH.with(|e| e.get());
        let idx = (c - 1) as usize;
        if c < 1 || idx >= lock().conds.len() {
            rt_error(0, "invalid condition variable");
        }
        parked(|sp| {
            let mut g = lock();
            let gen = g.conds[idx];
            if let Some(t) = g.me(me) {
                t.sp = sp;
                t.wait = Wait::Cond(idx, gen);
            }
            release(&mut g);
            if g.deadlocked() {
                deadlock_exit();
            }
            let g = wait_while(g, epoch, |s| s.conds.get(idx).is_some_and(|&x| x == gen));
            let mut g = acquire(g);
            if let Some(t) = g.me(me) {
                t.wait = Wait::No;
            }
        });
    }
    fn firefly_cond_notify_all(c: i64) {
        let mut g = lock();
        if c >= 1 {
            if let Some(x) = g.conds.get_mut((c - 1) as usize) {
                *x += 1;
                WAIT_CV.notify_all();
            }
        }
    }
}

#[cfg(test)]
mod tests;
