//! Threads that run in parallel, a stop-the-world handshake for the collector, and the
//! synchronization primitives (mutex, condition variable, atomic cells) of the std library.
//!
//! * Every Firefly thread is an OS thread and runs truly in parallel with the others.
//! * Each registered thread is `Running`, `Safe` (inside a blocking operation: join, mutex or
//!   condition wait, sleep, `blocking(..)`; its stack pointer is recorded and it does not touch
//!   the heap) or `Stopped` (parked at a safepoint while the collector runs).
//! * A collection (see `gc.rs`) holds the heap lock, raises `firefly_safepoint_flag` and waits
//!   until no other thread is `Running`. Generated code polls the flag at every loop header
//!   and at returns that follow a call (see `return_poll` in codegen.rs); the runtime polls it
//!   while waiting for the heap lock. A polling thread
//!   spills its callee-saved registers into its frame, records its sp and waits. Threads never
//!   leave a safe region while a collection runs.
//! * Mutexes, condition variables and atomics live in small GC-allocated `int[]` cells (the GC
//!   never moves objects). Uncontended mutex operations are one atomic instruction; waiting
//!   goes through the global scheduler lock and a set of hashed OS condition variables.
//! * Deadlock: each thread records what it waits for (a mutex cell, a condition generation or a
//!   thread id). Whenever a thread blocks or finishes, if every live thread waits for something
//!   that cannot happen any more, the program stops with "deadlock: all threads are blocked".
//!   Threads that sleep or wait in `blocking(..)` are never considered blocked.
//! * When the main program returns (`run_program`) the world is stopped for good: other threads
//!   never run Firefly code again (an epoch counter makes them park).

use crate::sys::rt_error;
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Set once the program has started a second thread. Until then collections skip their
/// misuse checks (see `coll.rs`).
#[allow(non_upper_case_globals)]
#[no_mangle]
pub static firefly_multi: AtomicI64 = AtomicI64::new(0);

/// Has the program ever started a second thread?
#[inline(always)]
pub(crate) fn multi() -> bool {
    firefly_multi.load(std::sync::atomic::Ordering::Relaxed) != 0
}

/// Address of the flag (the JIT embeds it as a constant).
pub fn multi_flag_addr() -> usize {
    &firefly_multi as *const AtomicI64 as usize
}

const THREAD_STACK: usize = 256 << 20;

/// Non-zero while a collection (or the end of the program) wants every thread to stop.
/// Generated code reads it at loop headers and returns.
#[allow(non_upper_case_globals)]
#[no_mangle]
pub static firefly_safepoint_flag: AtomicI64 = AtomicI64::new(0);

/// Address of the safepoint flag (the JIT embeds it as a constant).
pub fn safepoint_flag_addr() -> usize {
    &firefly_safepoint_flag as *const AtomicI64 as usize
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Safe,
    Stopped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    No,
    /// address of a mutex word
    Mutex(usize),
    /// Queued in `waitq`; whoever wakes the thread sets this back to `No`.
    Queued,
    /// The same with a time limit.
    Timed,
    Join(i64),
    /// A carrier of light tasks (its number) with nothing to run.
    Idle(usize),
}

pub(crate) struct ThreadInfo {
    id: i64,
    /// Stack pointer recorded when the thread entered its current safe region / stopped.
    sp: usize,
    /// Highest stack address of the thread (0 = not started yet).
    hi: usize,
    /// Closure root (kept until the thread finishes).
    closure: usize,
    /// An exception on its way from where it was raised to a catch frame.
    exception: usize,
    /// The thread's allocation buffer (`gc::LocalBuf`, 0 = none yet).
    buf: usize,
    state: State,
    wait: Wait,
}

pub(crate) struct Sched {
    threads: Vec<ThreadInfo>,
    /// Shared by threads and light tasks.
    pub(crate) next_tid: i64,
    /// Light tasks (see task.rs).
    pub(crate) light: crate::task::Light,
    /// Who waits for a notification of a condition (key: address of its cell) or for a mutex
    /// (light tasks only) or for the end of a thread or task (`join_key`), oldest first.
    pub(crate) waitq: BTreeMap<usize, VecDeque<i64>>,
    epoch: u64,
    /// the world is (being) stopped
    gc_active: bool,
    /// generations of the legacy (mutex-less) condition handles
    legacy: Vec<u64>,
}

impl Sched {
    fn me(&mut self, id: i64) -> Option<&mut ThreadInfo> {
        self.threads.iter_mut().find(|t| t.id == id)
    }
    pub(crate) fn exists(&self, id: i64) -> bool {
        self.light.tasks.contains_key(&id) || self.threads.iter().any(|t| t.id == id)
    }
    /// Let the thread or light task `id` go on; false if it was not waiting any more.
    pub(crate) fn wake(&mut self, id: i64) -> bool {
        if self.light.wake(id) {
            return true;
        }
        match self.me(id) {
            Some(t) => {
                t.wait = Wait::No;
                thread_slot(id).notify_all();
                true
            }
            None => false,
        }
    }
    /// Wake the first of those queued under `key`, or all of them.
    pub(crate) fn wake_queued(&mut self, key: usize, all: bool) {
        while let Some(q) = self.waitq.get_mut(&key) {
            let id = q.pop_front();
            if q.is_empty() {
                self.waitq.remove(&key);
            }
            // (a task whose time ran out may still be queued)
            if id.is_some_and(|id| self.wake(id)) && !all {
                break;
            }
        }
    }
    /// `id` stops waiting under `key` without having been woken.
    pub(crate) fn unqueue(&mut self, key: usize, id: i64) {
        if let Some(q) = self.waitq.get_mut(&key) {
            q.retain(|&x| x != id);
            if q.is_empty() {
                self.waitq.remove(&key);
            }
        }
    }
    fn reset(&mut self) {
        self.epoch += 1;
        self.threads.clear();
        self.legacy.clear();
        self.waitq.clear();
        self.light.reset();
        self.next_tid = 1;
        self.gc_active = false;
        firefly_safepoint_flag.store(0, SeqCst);
    }
    fn set_wait(&mut self, w: Wait) {
        if let Some(t) = self.me(cur()) {
            t.wait = w;
        }
    }
    /// True when every live thread waits for something that has not happened.
    fn deadlocked(&self) -> bool {
        !self.threads.is_empty()
            && self.light.external == 0
            && self.threads.iter().all(|t| match t.wait {
                Wait::No | Wait::Timed => false,
                Wait::Mutex(a) => unsafe { &*(a as *const AtomicI64) }.load(SeqCst) != 0,
                Wait::Queued => true,
                Wait::Join(j) => self.exists(j),
                Wait::Idle(c) => self.light.nothing_to_do(c),
            })
    }
}

static SCHED: Mutex<Sched> = Mutex::new(Sched {
    threads: Vec::new(),
    next_tid: 1,
    light: crate::task::Light::new(),
    waitq: BTreeMap::new(),
    epoch: 0,
    gc_active: false,
    legacy: Vec::new(),
});
/// The collector waits here for running threads to stop.
static STW_CV: Condvar = Condvar::new();
/// Stopped threads (and threads leaving a safe region) wait here for the collection to end.
static RESUME_CV: Condvar = Condvar::new();
/// Legacy condition handles.
static LEGACY_CV: Condvar = Condvar::new();
/// Threads waiting for a mutex park on one of these, chosen by the cell address; those queued in
/// `waitq` on the one for their id.
const NPARK: usize = 64;
static PARK: [Condvar; NPARK] = [const { Condvar::new() }; NPARK];
/// Only one program at a time; matters for tests that run several.
static PROGRAM: Mutex<()> = Mutex::new(());

thread_local! {
    static TID: Cell<i64> = const { Cell::new(-1) };
    /// Program epoch of this thread (0 = not a Firefly thread).
    static EPOCH: Cell<u64> = const { Cell::new(0) };
    /// The thread is inside a safe region (see `before_unwind`).
    static IN_SAFE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) type Guard = MutexGuard<'static, Sched>;
/// The stopped world (scheduler lock held), from `stop_world`.
pub(crate) type World = Guard;

pub(crate) fn lock() -> Guard {
    SCHED.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn cv_wait(cv: &Condvar, g: Guard) -> Guard {
    cv.wait(g).unwrap_or_else(|e| e.into_inner())
}

fn park_slot(addr: usize) -> &'static Condvar {
    &PARK[(addr >> 4) % NPARK]
}

fn thread_slot(id: i64) -> &'static Condvar {
    &PARK[id as usize % NPARK]
}

/// The key under which those who `join` thread or task `id` are queued (cell addresses are even).
pub(crate) fn join_key(id: i64) -> usize {
    (id as usize) << 1 | 1
}

fn park_forever() -> ! {
    loop {
        std::thread::park();
    }
}

/// The id of this OS thread (not of the light task on it).
pub(crate) fn cur() -> i64 {
    TID.with(|t| t.get())
}

fn my_epoch() -> u64 {
    EPOCH.with(|e| e.get())
}

/// A Firefly thread of a program that already ended never runs again.
pub(crate) fn check_epoch(g: Guard) -> Guard {
    let e = my_epoch();
    if e != 0 && g.epoch != e {
        drop(g);
        park_forever();
    }
    g
}

pub(crate) fn deadlock_exit() -> ! {
    rt_error(0, "deadlock: all threads are blocked");
}

/// Run `f` with the callee-saved registers spilled into this frame; `f` gets the stack pointer
/// below them, which is what a thread records when it stops or enters a safe region.
#[inline(never)]
pub(crate) fn parked<R>(f: impl FnOnce(usize) -> R) -> R {
    let regs = crate::gc::dump_regs();
    std::hint::black_box(&regs);
    let sp = crate::gc::read_sp();
    let r = f(sp);
    std::hint::black_box(&regs);
    r
}

fn enter_safe(g: &mut Sched, sp: usize) {
    let me = cur();
    if let Some(t) = g.me(me) {
        t.sp = sp;
        t.state = State::Safe;
        IN_SAFE.with(|c| c.set(true));
        if g.gc_active {
            STW_CV.notify_all();
        }
    }
}

/// Wait until no collection is running, then mark the thread as running again.
fn leave_safe(mut g: Guard) -> Guard {
    while g.gc_active {
        g = cv_wait(&RESUME_CV, g);
    }
    let mut g = check_epoch(g);
    let me = cur();
    if let Some(t) = g.me(me) {
        t.state = State::Running;
    }
    IN_SAFE.with(|c| c.set(false));
    g
}

/// A caught runtime error (`recover.rs`) is about to jump back to its catch frame: if the
/// error was raised inside a safe region, leave it first so the thread runs as a mutator
/// again. (The runtime never raises a catchable error while holding the scheduler or heap
/// lock or in the middle of a safepoint.)
pub(crate) fn before_unwind() {
    if IN_SAFE.with(|c| c.get()) {
        drop(leave_safe(lock()));
    }
}

/// Run `f` in a safe region: other Firefly threads keep running and the GC may collect
/// meanwhile. Use this around any blocking operating-system call (sleeping, socket
/// accept/read, database calls, ...). `f` must not allocate on the Firefly heap or touch
/// Firefly objects that are not also reachable from this thread's stack.
pub fn blocking<R>(f: impl FnOnce() -> R) -> R {
    parked(|sp| {
        enter_safe(&mut lock(), sp);
        let r = f();
        drop(leave_safe(lock()));
        r
    })
}

/// Stop at a safepoint if a collection is pending (cold path of the poll in generated code).
#[cold]
#[inline(never)]
pub fn safepoint_slow() {
    parked(|sp| {
        let mut g = lock();
        if !g.gc_active {
            return;
        }
        let me = cur();
        match g.me(me) {
            Some(t) => {
                t.sp = sp;
                t.state = State::Stopped;
            }
            None => return,
        }
        STW_CV.notify_all();
        drop(leave_safe(g));
    })
}

// `firefly_safepoint_preserve`: the slow path of a poll in Cranelift code, called with the
// "preserve all" convention so that the poll does not clobber any register at the call site
// (otherwise every live value must be moved to a callee-saved register around a call that
// practically never happens). Saves the caller-saved registers, calls `firefly_safepoint`.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    concat!(".globl ", crate::ff_c_name!("firefly_safepoint_preserve")),
    ".p2align 4",
    concat!(crate::ff_c_name!("firefly_safepoint_preserve"), ":"),
    "push rbp",
    "mov rbp, rsp",
    "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
    "push r8", "push r9", "push r10", "push r11",
    "sub rsp, 264",
    "movdqu [rsp], xmm0", "movdqu [rsp + 16], xmm1", "movdqu [rsp + 32], xmm2", "movdqu [rsp + 48], xmm3",
    "movdqu [rsp + 64], xmm4", "movdqu [rsp + 80], xmm5", "movdqu [rsp + 96], xmm6", "movdqu [rsp + 112], xmm7",
    "movdqu [rsp + 128], xmm8", "movdqu [rsp + 144], xmm9", "movdqu [rsp + 160], xmm10", "movdqu [rsp + 176], xmm11",
    "movdqu [rsp + 192], xmm12", "movdqu [rsp + 208], xmm13", "movdqu [rsp + 224], xmm14", "movdqu [rsp + 240], xmm15",
    crate::ff_call_c!(),
    "movdqu xmm0, [rsp]", "movdqu xmm1, [rsp + 16]", "movdqu xmm2, [rsp + 32]", "movdqu xmm3, [rsp + 48]",
    "movdqu xmm4, [rsp + 64]", "movdqu xmm5, [rsp + 80]", "movdqu xmm6, [rsp + 96]", "movdqu xmm7, [rsp + 112]",
    "movdqu xmm8, [rsp + 128]", "movdqu xmm9, [rsp + 144]", "movdqu xmm10, [rsp + 160]", "movdqu xmm11, [rsp + 176]",
    "movdqu xmm12, [rsp + 192]", "movdqu xmm13, [rsp + 208]", "movdqu xmm14, [rsp + 224]", "movdqu xmm15, [rsp + 240]",
    "add rsp, 264",
    "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
    "pop rbp",
    "ret",
    f = sym firefly_safepoint,
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    fn firefly_safepoint_preserve();
}

/// Symbol and address of the register-preserving safepoint stub (x86-64 only).
pub fn safepoint_stub() -> Option<(&'static str, usize)> {
    #[cfg(target_arch = "x86_64")]
    {
        Some(("firefly_safepoint_preserve", firefly_safepoint_preserve as *const () as usize))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

/// Poll for a pending collection (used by runtime loops that wait without blocking).
#[inline(always)]
pub fn poll() {
    if firefly_safepoint_flag.load(Relaxed) != 0 {
        safepoint_slow();
    }
}

// ---------------------------------------------------------------- GC support

/// Stop every other thread (the caller holds the heap lock). Returns the scheduler guard,
/// which stays locked until `resume_world`.
pub(crate) fn stop_world() -> Guard {
    let me = cur();
    let mut g = lock();
    g.gc_active = true;
    firefly_safepoint_flag.store(1, SeqCst);
    while g.threads.iter().any(|t| t.id != me && t.state == State::Running) {
        g = cv_wait(&STW_CV, g);
    }
    g
}

pub(crate) fn resume_world(mut g: Guard) {
    g.gc_active = false;
    firefly_safepoint_flag.store(0, SeqCst);
    RESUME_CV.notify_all();
}

/// Allocation buffers of all threads (the world is stopped).
pub(crate) fn local_bufs(g: &Sched) -> Vec<usize> {
    g.threads.iter().map(|t| t.buf).filter(|&b| b != 0).collect()
}

/// Stack ranges of all other (stopped) threads and the words that are roots on their own.
pub(crate) fn gc_roots(g: &Sched) -> (Vec<(usize, usize)>, Vec<usize>) {
    let me = cur();
    let mut ranges = Vec::new();
    let mut words = Vec::new();
    for t in &g.threads {
        words.extend([t.closure, t.exception].into_iter().filter(|&w| w != 0));
        if t.id != me && t.sp != 0 && t.hi > t.sp {
            ranges.push((t.sp, t.hi));
        }
    }
    g.light.gc_roots(&mut ranges, &mut words);
    (ranges, words)
}

/// A carrier of light tasks has nothing to run: wait until `ready` says otherwise.
pub(crate) fn carrier_idle(g: Guard, carrier: usize, cv: &Condvar) {
    parked(move |sp| {
        let mut g = g;
        enter_safe(&mut g, sp);
        g.set_wait(Wait::Idle(carrier));
        g.light.set_idle(carrier, true);
        while g.light.nothing_to_run(carrier) {
            if g.deadlocked() {
                deadlock_exit();
            }
            g = match g.light.next_timer(carrier) {
                Some(d) => cv.wait_timeout(g, d).unwrap_or_else(|e| e.into_inner()).0,
                None => cv_wait(cv, g),
            };
            g = check_epoch(g);
        }
        g.light.set_idle(carrier, false);
        g.set_wait(Wait::No);
        drop(leave_safe(g));
    })
}

/// Keep `e` as this thread's exception in flight; returns the one before.
pub(crate) fn set_exception(e: usize) -> usize {
    let id = cur();
    match lock().me(id) {
        Some(t) => std::mem::replace(&mut t.exception, e),
        None => 0,
    }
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
        // Stop the world for good: take the heap lock (no collection in progress), stop
        // everybody, then forget the threads. They park when they wake up (epoch check).
        let mut heap = crate::gc::lock_heap();
        let me = cur();
        let mut g = lock();
        g.gc_active = true;
        firefly_safepoint_flag.store(1, SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while g.threads.iter().any(|t| t.id != me && t.state == State::Running) {
            let now = std::time::Instant::now();
            if now >= deadline {
                break; // a thread stuck in foreign code: give up waiting for it
            }
            g = STW_CV.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
        // register what the threads allocated (it stays valid memory until the next collection)
        let bufs = local_bufs(&g);
        crate::gc::drain_all(&mut heap, &bufs);
        g.reset();
        RESUME_CV.notify_all();
        crate::task::notify_carriers();
        LEGACY_CV.notify_all();
        for c in &PARK {
            c.notify_all();
        }
        drop(g);
        drop(heap);
        crate::gc::local_buf_off();
        TID.with(|t| t.set(-1));
        EPOCH.with(|e| e.set(0));
    }
}

/// Run `entry` as the main Firefly thread (id 0).
pub(crate) fn run_main(entry: extern "C" fn()) {
    let _only = PROGRAM.lock().unwrap_or_else(|e| e.into_inner());
    let marker = 0usize;
    let base = std::hint::black_box(&marker) as *const usize as usize + 64;
    {
        let mut g = lock();
        g.reset();
        let buf = crate::gc::local_buf_enable();
        g.threads.push(ThreadInfo { id: 0, sp: 0, hi: base, closure: 0, exception: 0, buf, state: State::Running, wait: Wait::No });
        TID.with(|t| t.set(0));
        EPOCH.with(|e| e.set(g.epoch));
    }
    crate::gc::set_stack_base(base);
    crate::sys::init_clock();
    let _end = ProgramEnd;
    let _fault = crate::fault::protect(base, crate::MAIN_STACK);
    crate::sampler::start();
    entry();
    crate::sys::run_exit_hook();
    crate::sys::flush();
    crate::prof::report();
    crate::sampler::finish();
    crate::gc::exit_report();
}

// ---------------------------------------------------------------- spawned threads

/// Start the OS thread for the registered thread `id`.
fn start_os_thread(id: i64, epoch: u64, body: impl FnOnce() + Send + 'static) {
    let r = std::thread::Builder::new().stack_size(THREAD_STACK).spawn(move || thread_main(id, epoch, body));
    if r.is_err() {
        lock().threads.retain(|t| t.id != id);
        rt_error(0, "could not start a thread");
    }
}

/// Register a thread; it counts as `Safe` until it runs.
fn register(g: &mut Sched, closure: usize) -> i64 {
    let id = g.next_tid;
    g.next_tid += 1;
    g.threads.push(ThreadInfo { id, sp: 0, hi: 0, closure, exception: 0, buf: 0, state: State::Safe, wait: Wait::No });
    id
}

/// Start a thread that runs light tasks (see task.rs).
pub(crate) fn start_carrier(carrier: usize) {
    let (id, epoch) = {
        let mut g = lock();
        (register(&mut g, 0), g.epoch)
    };
    start_os_thread(id, epoch, move || crate::task::carrier_loop(carrier));
}

fn thread_main(id: i64, epoch: u64, body: impl FnOnce()) {
    TID.with(|t| t.set(id));
    EPOCH.with(|e| e.set(epoch));
    let marker = 0usize;
    let hi = std::hint::black_box(&marker) as *const usize as usize + 64;
    crate::gc::set_stack_base_local(hi);
    let _fault = crate::fault::protect(hi, THREAD_STACK);
    {
        let mut g = check_epoch(lock());
        let buf = crate::gc::local_buf_enable();
        if let Some(t) = g.me(id) {
            t.hi = hi;
            t.buf = buf;
        }
        drop(leave_safe(g));
    }
    body();
    crate::sys::flush_line();
    crate::gc::local_buf_disable();
    let mut g = check_epoch(lock());
    g.threads.retain(|t| t.id != id);
    g.wake_queued(join_key(id), true);
    if g.gc_active {
        STW_CV.notify_all();
    }
    if g.deadlocked() {
        deadlock_exit();
    }
}

// ---------------------------------------------------------------- sync cells

/// Word `i` of the `int[]` cell `a` (array layout: [len][elements...]).
#[inline(always)]
fn word(a: i64, i: usize, what: &str) -> &'static AtomicI64 {
    if a == 0 || unsafe { *(a as *const i64) } <= i as i64 {
        rt_error(0, &format!("invalid {what}"));
    }
    unsafe { &*((a as usize + 8 + 8 * i) as *const AtomicI64) }
}

/// Wait (in a safe region, with the scheduler lock held) until the mutex word is ours.
fn park_on_mutex(mut g: Guard, w: &AtomicI64) -> Guard {
    let addr = w as *const AtomicI64 as usize;
    g.set_wait(Wait::Mutex(addr));
    loop {
        if w.swap(2, Acquire) == 0 {
            break;
        }
        if g.deadlocked() {
            deadlock_exit();
        }
        g = check_epoch(cv_wait(park_slot(addr), g));
    }
    g.set_wait(Wait::No);
    g
}

fn release_mutex(w: &AtomicI64, g: Option<&mut Guard>) {
    match w.swap(0, Release) {
        // never raise an error while holding the scheduler lock (it could be caught)
        0 if g.is_none() => rt_error(0, "unlock of a mutex that is not locked"),
        0 => {}
        1 => {}
        // Everybody who takes a contended mutex marks it as contended again, so waking one
        // light task is enough: it wakes the next one when it unlocks.
        _ => {
            let addr = w as *const AtomicI64 as usize;
            match g {
                Some(g) => {
                    park_slot(addr).notify_all();
                    g.wake_queued(addr, false);
                }
                None => {
                    let mut g = lock();
                    park_slot(addr).notify_all();
                    g.wake_queued(addr, false);
                }
            }
        }
    }
}

/// Run a closure without parameters and result.
pub(crate) fn call_closure(closure: i64) {
    // SAFETY: a closure is [fnptr, captures...]; fnptr takes the closure as first argument.
    let f: extern "C" fn(i64) = unsafe { std::mem::transmute(*(closure as *const usize)) };
    f(closure);
}

/// Take mutex `w` on behalf of a light task that found it locked.
fn task_mutex_lock(w: &AtomicI64) {
    loop {
        let mut g = lock();
        if w.swap(2, Acquire) == 0 {
            return;
        }
        let me = crate::task::current();
        g.waitq.entry(w as *const AtomicI64 as usize).or_default().push_back(me);
        crate::task::suspend(g, None);
    }
}

/// Atomically unlock `m`, wait for a notification of `c` (`ms` >= 0: at most that long), lock
/// `m` again. False when the time ran out.
fn condvar_wait(c: i64, m: i64, ms: i64) -> bool {
    let cw = word(c, 0, "condition variable");
    let waiters = word(c, 1, "condition variable");
    let mw = word(m, 0, "mutex");
    let key = cw as *const AtomicI64 as usize;
    // checked before taking the scheduler lock: a runtime error may be caught (`__catch`)
    if mw.load(Relaxed) == 0 {
        rt_error(0, "waiting on a condition requires its mutex to be locked");
    }
    let limit = (ms >= 0).then(|| std::time::Instant::now() + Duration::from_millis(ms as u64));
    let task = crate::task::current();
    if task != 0 {
        let mut g = lock();
        waiters.fetch_add(1, SeqCst);
        g.waitq.entry(key).or_default().push_back(task);
        release_mutex(mw, Some(&mut g));
        let woken = crate::task::suspend(g, limit);
        if !woken {
            lock().unqueue(key, task);
        }
        waiters.fetch_sub(1, SeqCst);
        if mw.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
            task_mutex_lock(mw);
        }
        return woken;
    }
    parked(|sp| {
        let mut g = lock();
        enter_safe(&mut g, sp);
        let me = cur();
        waiters.fetch_add(1, SeqCst);
        g.waitq.entry(key).or_default().push_back(me);
        release_mutex(mw, Some(&mut g));
        let wait = if limit.is_some() { Wait::Timed } else { Wait::Queued };
        g.set_wait(wait);
        let mut woken = true;
        while g.me(me).is_some_and(|t| t.wait == wait) {
            g = match limit {
                None => {
                    if g.deadlocked() {
                        deadlock_exit();
                    }
                    cv_wait(thread_slot(me), g)
                }
                Some(end) => {
                    let now = std::time::Instant::now();
                    if now >= end {
                        g.unqueue(key, me);
                        woken = false;
                        break;
                    }
                    thread_slot(me).wait_timeout(g, end - now).unwrap_or_else(|e| e.into_inner()).0
                }
            };
            g = check_epoch(g);
        }
        waiters.fetch_sub(1, SeqCst);
        g.set_wait(Wait::No);
        if mw.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
            g = park_on_mutex(g, mw);
        }
        drop(leave_safe(g));
        woken
    })
}

/// Wake one waiter of condition `c`, or all.
fn condvar_notify(c: i64, all: bool) {
    if word(c, 1, "condition variable").load(SeqCst) > 0 {
        let key = word(c, 0, "condition variable") as *const AtomicI64 as usize;
        lock().wake_queued(key, all);
    }
}

crate::rt_functions! { table_thread;
    fn firefly_thread_spawn(closure: i64) -> i64 {
        if closure == 0 {
            rt_error(0, "cannot start a thread from a null closure");
        }
        crate::gc::leave_shared_windows();
        firefly_multi.store(1, SeqCst);
        let (id, epoch) = {
            let mut g = lock();
            (register(&mut g, closure as usize), g.epoch)
        };
        start_os_thread(id, epoch, move || call_closure(closure));
        id
    }
    fn firefly_thread_join(id: i64) {
        let task = crate::task::current();
        if id == if task != 0 { task } else { cur() } {
            rt_error(0, "a thread cannot join itself");
        }
        if task != 0 {
            loop {
                let mut g = lock();
                if !g.exists(id) {
                    return;
                }
                g.waitq.entry(join_key(id)).or_default().push_back(task);
                crate::task::suspend(g, None);
            }
        }
        if !lock().exists(id) {
            return;
        }
        parked(|sp| {
            let mut g = lock();
            enter_safe(&mut g, sp);
            let me = cur();
            if g.exists(id) {
                g.waitq.entry(join_key(id)).or_default().push_back(me);
                g.set_wait(Wait::Join(id));
            }
            while g.exists(id) {
                if g.deadlocked() {
                    deadlock_exit();
                }
                g = check_epoch(cv_wait(thread_slot(me), g));
            }
            g.set_wait(Wait::No);
            drop(leave_safe(g));
        });
    }
    // 1 once the thread has finished (or never existed)
    fn firefly_thread_done(id: i64) -> i64 {
        (!lock().exists(id)) as i64
    }
    fn firefly_thread_yield() {
        poll();
        if crate::task::current() != 0 {
            return crate::task::yield_now();
        }
        std::thread::yield_now();
    }
    fn firefly_thread_sleep_ms(ms: i64) {
        let time = Duration::from_millis(ms.max(0) as u64);
        if crate::task::current() != 0 {
            crate::task::suspend(lock(), Some(std::time::Instant::now() + time));
            return;
        }
        blocking(|| std::thread::sleep(time));
    }
    fn firefly_thread_current() -> i64 {
        match crate::task::current() {
            0 => cur(),
            task => task,
        }
    }
    fn firefly_safepoint() {
        poll();
    }
    // a zeroed int[] of n words for a mutex (1), condition (2) or atomic (1)
    fn firefly_sync_new(n: i64) -> i64 {
        crate::coll::firefly_arr_new(n.max(1), 0, 0)
    }
    fn firefly_mutex_lock(m: i64) {
        let w = word(m, 0, "mutex");
        if w.compare_exchange(0, 1, Acquire, Relaxed).is_ok() {
            return;
        }
        for _ in 0..200 {
            std::hint::spin_loop();
            if w.load(Relaxed) == 0 && w.compare_exchange(0, 1, Acquire, Relaxed).is_ok() {
                return;
            }
        }
        if crate::task::current() != 0 {
            return task_mutex_lock(w);
        }
        parked(|sp| {
            let mut g = lock();
            enter_safe(&mut g, sp);
            let g = park_on_mutex(g, w);
            drop(leave_safe(g));
        });
    }
    fn firefly_mutex_try_lock(m: i64) -> i64 {
        word(m, 0, "mutex").compare_exchange(0, 1, Acquire, Relaxed).is_ok() as i64
    }
    fn firefly_mutex_unlock(m: i64) {
        release_mutex(word(m, 0, "mutex"), None);
    }
    // atomically unlock `m`, wait for a notification of `c`, lock `m` again
    fn firefly_condvar_wait(c: i64, m: i64) {
        condvar_wait(c, m, -1);
    }
    // the same for at most `ms` milliseconds: 0 when the time ran out
    fn firefly_condvar_wait_ms(c: i64, m: i64, ms: i64) -> i64 {
        condvar_wait(c, m, ms.max(0)) as i64
    }
    fn firefly_condvar_notify(c: i64) {
        condvar_notify(c, true);
    }
    fn firefly_condvar_notify_one(c: i64) {
        condvar_notify(c, false);
    }
    fn firefly_atomic_load(a: i64) -> i64 {
        word(a, 0, "atomic").load(SeqCst)
    }
    fn firefly_atomic_store(a: i64, v: i64) {
        word(a, 0, "atomic").store(v, SeqCst)
    }
    // returns the new value
    fn firefly_atomic_add(a: i64, d: i64) -> i64 {
        word(a, 0, "atomic").fetch_add(d, SeqCst).wrapping_add(d)
    }
    // returns the old value
    fn firefly_atomic_swap(a: i64, v: i64) -> i64 {
        word(a, 0, "atomic").swap(v, SeqCst)
    }
    fn firefly_atomic_cas(a: i64, expected: i64, v: i64) -> i64 {
        word(a, 0, "atomic").compare_exchange(expected, v, SeqCst, SeqCst).is_ok() as i64
    }
    // Legacy condition handles (no mutex): waits are bounded (10 ms) because the caller's
    // check-then-wait is not atomic under parallel execution; callers re-check in a loop.
    fn firefly_cond_new() -> i64 {
        let mut g = lock();
        g.legacy.push(0);
        g.legacy.len() as i64
    }
    fn firefly_cond_wait(c: i64) {
        let idx = (c - 1) as usize;
        if c < 1 || idx >= lock().legacy.len() {
            rt_error(0, "invalid condition variable");
        }
        parked(|sp| {
            let mut g = lock();
            enter_safe(&mut g, sp);
            let gen = g.legacy[idx];
            let deadline = std::time::Instant::now() + Duration::from_millis(10);
            while g.legacy.get(idx) == Some(&gen) {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                g = check_epoch(LEGACY_CV.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner()).0);
            }
            drop(leave_safe(g));
        });
    }
    fn firefly_cond_notify_all(c: i64) {
        let mut g = lock();
        if c >= 1 {
            if let Some(x) = g.legacy.get_mut((c - 1) as usize) {
                *x += 1;
                LEGACY_CV.notify_all();
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// Firefly threads currently running Firefly code (not blocked, sleeping or stopped); the HTTP
/// server grows its worker pool only while this is below the number of CPUs.
pub fn running_count() -> usize {
    lock().threads.iter().filter(|t| t.state == State::Running).count()
}
