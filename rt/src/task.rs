//! Light tasks: functions that run at the same time without an OS thread each, so a program can
//! have 100,000 of them waiting (`spawn_light` in the standard library).
//!
//! * A few OS threads, the *carriers* (one per CPU, started when first needed), run the tasks.
//!   They are ordinary Firefly threads for the collector. A task stays on its carrier for life:
//!   addresses of thread-local variables that compiled code keeps in registers stay right.
//! * A task runs directly on the stack of its carrier. When it has to wait (`sleep`, a mutex, a
//!   condition, a channel, `join`, a socket), its registers are saved on the stack, the part of the stack
//!   it uses is copied to a buffer and the carrier jumps back to its loop. To go on, the bytes
//!   are copied back to the same addresses. A waiting task so costs what it has on the stack
//!   (usually less than a kilobyte), a deep recursion in a task has the whole stack of a
//!   thread, and the guard page at the end of the stack protects tasks too.
//! * The jumps are those of recover.rs plus `firefly_on_stack`.
//! * The scheduler lock (thread.rs) protects everything here. A task that is woken while it is
//!   still saving its stack is no problem: only its carrier runs it, and that is busy saving.
//! * Any other blocking call (a file, a database) keeps the carrier, and a task that computes
//!   without waiting keeps it too: tasks are for waiting, threads for computing.

use crate::recover::imp;
use crate::thread::{lock, Guard};
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Condvar, OnceLock};
use std::time::{Duration, Instant};

const MAX_CARRIERS: usize = 64;
/// Idle carriers wait here.
static WORK: [Condvar; MAX_CARRIERS] = [const { Condvar::new() }; MAX_CARRIERS];
/// Set when a task became ready, for a carrier that looks for work a moment longer before it
/// sleeps: waking a sleeping OS thread takes far longer than passing a value on.
static NEWS: [AtomicBool; MAX_CARRIERS] = [const { AtomicBool::new(false) }; MAX_CARRIERS];
const LOOK: Duration = Duration::from_micros(15);

/// How many carriers this program uses.
static COUNT: OnceLock<usize> = OnceLock::new();
const SCRATCH: usize = 64 << 10;

pub(crate) struct Task {
    id: i64,
    carrier: usize,
    closure: i64,
    /// The stack of the task is `[sp, base)`; `sp` is 0 until it first waited.
    sp: usize,
    base: usize,
    /// Copy of the stack while the task waits (`used` words).
    saved: Vec<u64>,
    used: usize,
    waiting: bool,
    /// Counts the waits, to tell an old timer from the current one.
    waits: u64,
    timed_out: bool,
    done: bool,
    frames: Vec<usize>,
    message: (String, i64),
}

struct Carrier {
    ready: VecDeque<*mut Task>,
    /// (when, which wait, task id)
    timers: BinaryHeap<Reverse<(Instant, u64, i64)>>,
    idle: bool,
}

/// The part of the scheduler for light tasks.
pub(crate) struct Light {
    pub(crate) tasks: BTreeMap<i64, *mut Task>,
    carriers: Vec<Carrier>,
    next: usize,
    /// Waits that something outside the program ends (a timer of a thread, a socket).
    pub(crate) external: usize,
}

// SAFETY: the tasks are only used under the scheduler lock, or by the carrier they belong to.
unsafe impl Send for Light {}

impl Light {
    pub(crate) const fn new() -> Light {
        Light { tasks: BTreeMap::new(), carriers: Vec::new(), next: 0, external: 0 }
    }
    /// The program ended. Its tasks are leaked: a carrier may still be running one.
    pub(crate) fn reset(&mut self) {
        *self = Light::new();
    }
    /// Make task `id` ready; false when there is no such task or it does not wait.
    pub(crate) fn wake(&mut self, id: i64) -> bool {
        let Some(&t) = self.tasks.get(&id) else { return false };
        let task = unsafe { &mut *t };
        if !task.waiting {
            return false;
        }
        task.waiting = false;
        task.waits += 1;
        let c = &mut self.carriers[task.carrier];
        c.ready.push_back(t);
        NEWS[task.carrier].store(true, Release);
        if c.idle {
            WORK[task.carrier].notify_one();
        }
        true
    }
    pub(crate) fn set_idle(&mut self, carrier: usize, idle: bool) {
        self.carriers[carrier].idle = idle;
    }
    /// Nothing is ready and no timer has run out.
    pub(crate) fn nothing_to_run(&mut self, carrier: usize) -> bool {
        self.fire(carrier);
        self.carriers[carrier].ready.is_empty()
    }
    /// Nothing is ready, and nothing will be unless another thread does something.
    pub(crate) fn nothing_to_do(&self, carrier: usize) -> bool {
        let c = &self.carriers[carrier];
        c.ready.is_empty() && c.timers.is_empty()
    }
    pub(crate) fn next_timer(&self, carrier: usize) -> Option<Duration> {
        let Reverse((when, ..)) = self.carriers[carrier].timers.peek()?;
        Some(when.saturating_duration_since(Instant::now()))
    }
    /// Wake the tasks whose time has come; drop timers of waits that are over.
    fn fire(&mut self, carrier: usize) {
        if self.carriers[carrier].timers.is_empty() {
            return;
        }
        let now = Instant::now();
        while let Some(&Reverse((when, wait, id))) = self.carriers[carrier].timers.peek() {
            let current = match self.tasks.get(&id) {
                Some(&t) => unsafe { (*t).waiting && (*t).waits == wait }.then_some(t),
                None => None,
            };
            if current.is_some() && when > now {
                break;
            }
            self.carriers[carrier].timers.pop();
            if let Some(t) = current {
                unsafe { (*t).timed_out = true };
                self.wake(id);
            }
        }
    }
    /// The saved stacks of waiting tasks (the world is stopped).
    pub(crate) fn gc_roots(&self, ranges: &mut Vec<(usize, usize)>, words: &mut Vec<usize>) {
        for &t in self.tasks.values() {
            let t = unsafe { &*t };
            words.push(t.closure as usize);
            if t.used > 0 {
                let lo = t.saved.as_ptr() as usize;
                ranges.push((lo, lo + t.used * 8));
            }
        }
    }
}

thread_local! {
    /// The task this carrier is running.
    static TASK: Cell<*mut Task> = const { Cell::new(std::ptr::null_mut()) };
    static SCRATCH_TOP: Cell<usize> = const { Cell::new(0) };
}

/// Id of the light task that is running on this thread, 0 when there is none.
#[inline]
pub(crate) fn current() -> i64 {
    let t = TASK.with(|t| t.get());
    if t.is_null() {
        0
    } else {
        unsafe { (*t).id }
    }
}

pub(crate) fn notify_carriers() {
    for c in &WORK {
        c.notify_all();
    }
}

/// Wait until somebody wakes this task or `limit` has passed (then the result is false). The
/// caller has queued the task somewhere, under the scheduler lock it passes on.
pub(crate) fn suspend(mut g: Guard, limit: Option<Instant>) -> bool {
    let p = TASK.with(|t| t.get());
    let t = unsafe { &mut *p };
    t.waiting = true;
    t.timed_out = false;
    if let Some(when) = limit {
        let entry = Reverse((when, t.waits, t.id));
        g.light.carriers[t.carrier].timers.push(entry);
    }
    drop(g);
    leave(p);
    !unsafe { (*p).timed_out }
}

/// Let the other tasks of this carrier run first.
pub(crate) fn yield_now() {
    let p = TASK.with(|t| t.get());
    let mut g = lock();
    let c = unsafe { (*p).carrier };
    if g.light.nothing_to_run(c) {
        return;
    }
    g.light.carriers[c].ready.push_back(p);
    drop(g);
    leave(p);
}

/// Save the stack of the running task and go back to the loop of its carrier.
#[inline(never)]
fn leave(p: *mut Task) {
    // SAFETY: returns (with 1) when `enter` has put the stack back
    unsafe { imp::firefly_catch_enter(save, p as usize, std::ptr::addr_of_mut!((*p).sp)) };
}

extern "C" fn save(arg: usize) {
    let t = unsafe { &mut *(arg as *mut Task) };
    let n = (t.base - t.sp) / 8;
    if n > t.saved.capacity() || t.saved.capacity() > 4 * n + 256 {
        t.saved = Vec::with_capacity(n);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(t.sp as *const u64, t.saved.as_mut_ptr(), n);
        t.used = n;
        imp::firefly_catch_resume(t.base)
    }
}

/// Runs on the scratch stack: the target of the copy is the stack of the carrier.
unsafe extern "C" fn restore(arg: usize) -> ! {
    let t = &mut *(arg as *mut Task);
    std::ptr::copy_nonoverlapping(t.saved.as_ptr(), t.sp as *mut u64, t.used);
    t.used = 0;
    imp::firefly_catch_resume(t.sp)
}

/// First function on the stack of a task (right below `base`).
extern "C" fn enter(arg: usize) {
    let p = arg as *mut Task;
    unsafe {
        if (*p).sp != 0 {
            firefly_on_stack(SCRATCH_TOP.with(|s| s.get()), restore, arg);
        }
        crate::thread::call_closure((*p).closure);
        (*p).done = true;
    }
}

/// Run `p` until it waits or ends. Always called from the same place, so that the stack of
/// each task begins at the same address every time.
#[inline(never)]
fn run(p: *mut Task) {
    unsafe {
        let before = (*p).base;
        TASK.with(|t| t.set(p));
        crate::recover::swap_state(&mut (*p).frames, &mut (*p).message);
        imp::firefly_catch_enter(enter, p as usize, std::ptr::addr_of_mut!((*p).base));
        crate::recover::swap_state(&mut (*p).frames, &mut (*p).message);
        TASK.with(|t| t.set(std::ptr::null_mut()));
        if before != 0 && before != (*p).base {
            eprintln!("internal error: the stack of a light task moved");
            std::process::abort();
        }
    }
}

pub(crate) fn carrier_loop(carrier: usize) {
    let mut scratch = vec![0u128; SCRATCH / 16];
    SCRATCH_TOP.with(|s| s.set(scratch.as_mut_ptr() as usize + SCRATCH));
    loop {
        let mut looked = false;
        let p = loop {
            let mut g = crate::thread::check_epoch(lock());
            if !g.light.nothing_to_run(carrier) {
                break g.light.carriers[carrier].ready.pop_front().unwrap();
            }
            if !looked {
                looked = true;
                NEWS[carrier].store(false, Relaxed);
                drop(g);
                let start = Instant::now();
                while !NEWS[carrier].load(Acquire) && start.elapsed() < LOOK {
                    crate::thread::poll();
                    std::hint::spin_loop();
                }
                continue;
            }
            looked = false;
            crate::thread::carrier_idle(g, carrier, &WORK[carrier]);
        };
        run(p);
        if unsafe { (*p).done } {
            crate::sys::flush_line();
            let mut g = crate::thread::check_epoch(lock());
            let id = unsafe { (*p).id };
            g.light.tasks.remove(&id);
            g.wake_queued(crate::thread::join_key(id), true);
            drop(g);
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

extern "C" {
    /// Continue in `f(arg)` on another stack (`top`: its end, 16-byte aligned).
    fn firefly_on_stack(top: usize, f: unsafe extern "C" fn(usize) -> !, arg: usize) -> !;
}

#[cfg(all(target_arch = "x86_64", not(windows)))]
std::arch::global_asm!(
    ".text",
    concat!(".globl ", crate::ff_c_name!("firefly_on_stack")),
    concat!(crate::ff_c_name!("firefly_on_stack"), ":"),
    "mov rsp, rdi",
    "mov rdi, rdx",
    "call rsi",
    "ud2",
);

#[cfg(all(target_arch = "x86_64", windows))]
std::arch::global_asm!(
    ".text",
    ".globl firefly_on_stack",
    "firefly_on_stack:",
    "mov rsp, rcx",
    "mov rcx, r8",
    "sub rsp, 32",
    "call rdx",
    "ud2",
);

#[cfg(all(target_arch = "aarch64", not(windows)))]
std::arch::global_asm!(
    ".text",
    ".p2align 2",
    concat!(".globl ", crate::ff_c_name!("firefly_on_stack")),
    concat!(crate::ff_c_name!("firefly_on_stack"), ":"),
    "mov sp, x0",
    "mov x0, x2",
    "br x1",
);

#[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", not(windows)))))]
#[no_mangle]
unsafe extern "C" fn firefly_on_stack(_top: usize, _f: unsafe extern "C" fn(usize) -> !, _arg: usize) -> ! {
    unreachable!()
}

crate::rt_functions! { table_task;
    // start a light task; its id works like that of a thread
    fn firefly_task_spawn(closure: i64) -> i64 {
        if closure == 0 {
            crate::sys::rt_error(0, "cannot start a light task from a null closure");
        }
        if !imp::SUPPORTED {
            return crate::thread::firefly_thread_spawn(closure);
        }
        crate::gc::leave_shared_windows();
        crate::thread::firefly_multi.store(1, SeqCst);
        let mut g = lock();
        let count = *COUNT.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_CARRIERS));
        let carrier = g.light.next % count;
        g.light.next += 1;
        let start = carrier >= g.light.carriers.len();
        if start {
            g.light.carriers.push(Carrier { ready: VecDeque::new(), timers: BinaryHeap::new(), idle: false });
        }
        let id = g.next_tid;
        g.next_tid += 1;
        let task = Box::into_raw(Box::new(Task {
            id,
            carrier,
            closure,
            sp: 0,
            base: 0,
            saved: Vec::new(),
            used: 0,
            waiting: true,
            waits: 0,
            timed_out: false,
            done: false,
            frames: Vec::new(),
            message: (String::new(), 0),
        }));
        g.light.tasks.insert(id, task);
        g.light.wake(id);
        drop(g);
        if start {
            crate::thread::start_carrier(carrier);
        }
        id
    }
    // is this code running in a light task?
    fn firefly_in_task() -> i64 {
        (current() != 0) as i64
    }
}
