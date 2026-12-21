//! Conservative mark-and-sweep garbage collector.
//!
//! Every heap object is registered in an ordered map (start address -> info).
//! Roots are the machine stack (from the collector's frame up to the program's
//! base) plus the callee-saved registers. Any word that points into (or just
//! past the end of) a registered object keeps it alive, and objects flagged as
//! containing pointers are scanned word by word. No stack maps or compiler
//! cooperation are needed, so it works for both JIT and ahead-of-time code.
//!
//! Threads run in parallel (see `thread.rs`). The heap is one global structure behind a lock;
//! a collection holds that lock and stops the world: every other thread is either parked at a
//! safepoint or inside a safe region, with its stack pointer recorded and its callee-saved
//! registers spilled onto its stack. The collector then scans all those stacks (from the
//! recorded sp to the stack top) and the closures of threads that have not finished yet.
//! Memory for a new object is obtained from the system allocator before the lock is taken,
//! so the critical section is only the bookkeeping.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::cell::{Cell, UnsafeCell};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::*};

struct Obj {
    size: usize,
    mark: bool,
    scan: bool,
}

struct Heap {
    objs: BTreeMap<usize, Obj>,
    since: usize,
    threshold: usize,
    live: usize,
    /// Addresses of static word slots (program globals) that hold heap pointers.
    roots: Vec<usize>,
}

const DEFAULT_MIN_THRESHOLD: usize = 16 << 20;

/// Minimum collection threshold in bytes. `FIREFLY_GC_THRESHOLD=<bytes>` lowers it (GC stress testing).
fn min_threshold() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CACHE: AtomicUsize = AtomicUsize::new(0);
    let c = CACHE.load(Ordering::Relaxed);
    if c != 0 {
        return c;
    }
    let v = std::env::var("FIREFLY_GC_THRESHOLD").ok().and_then(|s| s.parse::<usize>().ok()).filter(|&n| n > 0).unwrap_or(DEFAULT_MIN_THRESHOLD);
    CACHE.store(v, Ordering::Relaxed);
    v
}

/// The heap, guarded by a spin lock (`lock_heap`) whose waiters keep polling for safepoints.
/// Threads rarely take it: each Firefly thread registers its new objects in a thread-local
/// buffer (`LocalBuf`) and hands them to the heap in batches. A collection drains the buffers
/// of all (stopped) threads before marking.
struct HeapCell(UnsafeCell<Heap>);
unsafe impl Sync for HeapCell {}

static HEAP: HeapCell = HeapCell(UnsafeCell::new(Heap {
    objs: BTreeMap::new(),
    since: 0,
    threshold: 0, // 0 = not yet initialised (see `min_threshold`)
    live: 0,
    roots: Vec::new(),
}));
static LOCKED: AtomicBool = AtomicBool::new(false);

pub(crate) struct HeapLock(&'static mut Heap);

impl Drop for HeapLock {
    fn drop(&mut self) {
        LOCKED.store(false, Release);
    }
}

/// Take the heap lock. While it is held by someone else this thread keeps polling for
/// safepoints, so a collector holding the lock can stop it.
pub(crate) fn lock_heap() -> HeapLock {
    let mut spins = 0u32;
    while LOCKED.swap(true, Acquire) {
        while LOCKED.load(Relaxed) {
            crate::thread::poll();
            spins += 1;
            if spins < 100 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
    }
    // SAFETY: the lock gives exclusive access
    HeapLock(unsafe { &mut *HEAP.0.get() })
}

/// Objects allocated by one thread that are not registered in the heap map yet.
pub(crate) struct LocalBuf {
    objs: Vec<(usize, usize, bool)>,
    bytes: usize,
}

const LOCAL_MAX_OBJS: usize = 256;
const LOCAL_MAX_BYTES: usize = 64 << 10;

thread_local! {
    static LOCAL: UnsafeCell<LocalBuf> = const { UnsafeCell::new(LocalBuf { objs: Vec::new(), bytes: 0 }) };
    /// Is this a registered Firefly thread (whose buffer the collector can reach)?
    static BUFFERED: Cell<bool> = const { Cell::new(false) };
}

/// Address of this thread's allocation buffer; enables buffering. The caller registers the
/// address with the thread registry (under the scheduler lock) so collections drain it.
pub(crate) fn local_buf_enable() -> usize {
    BUFFERED.with(|b| b.set(true));
    LOCAL.with(|l| l.get() as usize)
}

/// Hand this thread's buffered objects to the heap and stop buffering (thread end).
pub(crate) fn local_buf_disable() {
    flush_local();
    BUFFERED.with(|b| b.set(false));
}

/// Stop buffering without flushing (the buffer was drained by `drain_all`).
pub(crate) fn local_buf_off() {
    BUFFERED.with(|b| b.set(false));
}

/// Register the objects of a buffer (its owner is stopped, in a safe region or the caller).
fn drain(h: &mut Heap, buf: usize) {
    if buf == 0 {
        return;
    }
    // SAFETY: the owner does not touch its buffer meanwhile (see callers)
    let b = unsafe { &mut *(buf as *mut LocalBuf) };
    for &(addr, size, scan) in &b.objs {
        h.objs.insert(addr, Obj { size, mark: false, scan });
    }
    h.since += b.bytes;
    b.objs.clear();
    b.bytes = 0;
}

/// Drain the buffers of all threads (the world is stopped) at the end of a program.
pub(crate) fn drain_all(h: &mut HeapLock, bufs: &[usize]) {
    for &b in bufs {
        drain(h.0, b);
    }
}

fn flush_local() {
    let g = lock_heap();
    // taken after the lock: a collection while we waited may already have drained it
    let buf = LOCAL.with(|l| l.get() as usize);
    let h = &mut *g.0;
    drain(h, buf);
    if h.threshold == 0 {
        h.threshold = min_threshold();
    }
    if h.since >= h.threshold {
        collect_locked(h);
    }
}

thread_local! {
    /// Highest stack address of the current Firefly thread (0 = unknown).
    static STACK_HI: Cell<usize> = const { Cell::new(0) };
}

/// Record the stack top of the current thread (and of its registry entry).
pub fn set_stack_base(a: usize) {
    STACK_HI.with(|c| c.set(a));
    crate::thread::set_current_hi(a);
}

/// Highest stack address of the current thread (0 if unknown); bounds stack-trace walks.
pub(crate) fn stack_hi() -> usize {
    STACK_HI.try_with(|c| c.get()).unwrap_or(0)
}

/// Like `set_stack_base` but only for the thread-local fast copy (registry already has it).
pub(crate) fn set_stack_base_local(a: usize) {
    STACK_HI.with(|c| c.set(a));
}

/// Stack pointer of the caller's frame.
#[inline(always)]
pub(crate) fn read_sp() -> usize {
    let sp: usize;
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    sp
}

#[cfg(target_arch = "x86_64")]
#[inline(never)]
pub(crate) fn dump_regs() -> [usize; 8] {
    let mut r = [0usize; 8];
    unsafe {
        std::arch::asm!(
            "mov [rax], rbx",
            "mov [rax + 8], rbp",
            "mov [rax + 16], r12",
            "mov [rax + 24], r13",
            "mov [rax + 32], r14",
            "mov [rax + 40], r15",
            in("rax") r.as_mut_ptr(),
        );
    }
    r
}

#[cfg(target_arch = "aarch64")]
#[inline(never)]
pub(crate) fn dump_regs() -> [usize; 12] {
    let mut r = [0usize; 12];
    unsafe {
        std::arch::asm!(
            "stp x19, x20, [x9]",
            "stp x21, x22, [x9, #16]",
            "stp x23, x24, [x9, #32]",
            "stp x25, x26, [x9, #48]",
            "stp x27, x28, [x9, #64]",
            "stp x29, x30, [x9, #80]",
            in("x9") r.as_mut_ptr(),
        );
    }
    r
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("the Firefly garbage collector supports x86_64 and aarch64 only");

impl Heap {
    fn mark_word(&mut self, w: usize, work: &mut Vec<usize>) {
        if w < 0x10000 {
            return;
        }
        if let Some((&start, obj)) = self.objs.range_mut(..=w).next_back() {
            if w < start + obj.size && !obj.mark {
                obj.mark = true;
                if obj.scan {
                    work.push(start);
                }
            }
        }
    }

    fn collect(&mut self, sp: usize, base: usize, regs: &[usize], ranges: &[(usize, usize)], words: &[usize]) {
        let mut work: Vec<usize> = Vec::new();
        for &r in regs {
            self.mark_word(r, &mut work);
        }
        for &w in words {
            self.mark_word(w, &mut work);
        }
        // program globals
        for i in 0..self.roots.len() {
            let w = unsafe { *(self.roots[i] as *const usize) };
            self.mark_word(w, &mut work);
        }
        let mut a = sp;
        while a < base {
            let w = unsafe { *(a as *const usize) };
            self.mark_word(w, &mut work);
            a += 8;
        }
        // stacks of every other (parked) thread: recorded sp up to the stack top
        for &(lo, hi) in ranges {
            let mut a = lo & !7;
            let hi = hi & !7;
            while a < hi {
                let w = unsafe { *(a as *const usize) };
                self.mark_word(w, &mut work);
                a += 8;
            }
        }
        while let Some(start) = work.pop() {
            let size = self.objs[&start].size;
            let mut a = start;
            let end = start + size;
            while a < end {
                let w = unsafe { *(a as *const usize) };
                self.mark_word(w, &mut work);
                a += 8;
            }
        }
        let dead: Vec<usize> = self.objs.iter().filter(|(_, o)| !o.mark).map(|(&s, _)| s).collect();
        for s in dead {
            let o = self.objs.remove(&s).unwrap();
            unsafe { dealloc(s as *mut u8, Layout::from_size_align_unchecked(o.size, 16)) };
        }
        let mut live = 0;
        for o in self.objs.values_mut() {
            o.mark = false;
            live += o.size;
        }
        self.live = live;
        self.since = 0;
        self.threshold = live.max(min_threshold());
    }
}

/// Collect now (the caller holds the heap lock): stop the world, mark, sweep, resume.
#[inline(never)]
fn collect_locked(h: &mut Heap) {
    let base = STACK_HI.with(|c| c.get());
    if base == 0 {
        return; // not a Firefly thread / stack base unknown: never risk freeing live data
    }
    let world = crate::thread::stop_world();
    for b in crate::thread::local_bufs(&world) {
        drain(h, b);
    }
    let regs = dump_regs();
    let marker = 0usize;
    let sp = std::hint::black_box(&marker) as *const usize as usize;
    let (ranges, words) = crate::thread::gc_roots(&world);
    h.collect(sp & !7, base & !7, &regs, &ranges, &words);
    std::hint::black_box(&regs);
    crate::thread::resume_world(world);
}

pub fn collect_now() {
    let mut h = lock_heap();
    collect_locked(&mut h.0);
}

pub fn alloc(size: usize, scan: bool) -> usize {
    // +8 so a pointer one past the last element still points inside the object
    let total = (size + 8 + 15) & !15;
    let p = unsafe { alloc_zeroed(Layout::from_size_align_unchecked(total, 16)) };
    if p.is_null() {
        crate::sys::rt_error(0, "out of memory");
    }
    let addr = p as usize;
    if BUFFERED.with(|b| b.get()) {
        let full = LOCAL.with(|l| {
            // SAFETY: only this thread touches its buffer while it runs (a collector drains it
            // only while this thread is stopped, which cannot happen inside this closure)
            let b = unsafe { &mut *l.get() };
            b.objs.push((addr, total, scan));
            b.bytes += total;
            b.objs.len() >= LOCAL_MAX_OBJS || b.bytes >= LOCAL_MAX_BYTES.min(min_threshold())
        });
        if full {
            flush_local();
        }
        return addr;
    }
    let mut g = lock_heap();
    let h = &mut g.0;
    if h.threshold == 0 {
        h.threshold = min_threshold();
    }
    if h.since >= h.threshold {
        collect_locked(h);
    }
    h.objs.insert(addr, Obj { size: total, mark: false, scan });
    h.since += total;
    addr
}

pub fn heap_bytes() -> usize {
    let local = LOCAL.with(|l| unsafe { (*l.get()).bytes });
    let g = lock_heap();
    g.0.live + g.0.since + local
}

crate::rt_functions! { table_gc;
    fn firefly_alloc(size: i64, flags: i64) -> i64 {
        if !(0..=(1i64 << 40)).contains(&size) {
            crate::sys::rt_error(0, "invalid allocation size");
        }
        alloc(size as usize, flags & 1 != 0) as i64
    }
    fn firefly_gc_add_root(addr: i64) {
        lock_heap().0.roots.push(addr as usize);
    }
    fn firefly_gc_collect() {
        collect_now();
    }
    fn firefly_heap_bytes() -> i64 {
        heap_bytes() as i64
    }
    fn firefly_identity(v: i64) -> i64 {
        v
    }
    fn firefly_raw_alloc(bytes: i64, scan: i64) -> i64 {
        if !(0..=(1i64 << 40)).contains(&bytes) {
            crate::sys::rt_error(0, "invalid allocation size");
        }
        alloc(bytes as usize, scan != 0) as i64
    }
    fn firefly_load64(ptr: i64, off: i64) -> i64 {
        unsafe { *((ptr + off) as *const i64) }
    }
    fn firefly_store64(ptr: i64, off: i64, v: i64) {
        unsafe { *((ptr + off) as *mut i64) = v };
    }
    fn firefly_load8(ptr: i64, off: i64) -> i64 {
        unsafe { *((ptr + off) as *const u8) as i64 }
    }
    fn firefly_store8(ptr: i64, off: i64, v: i64) {
        unsafe { *((ptr + off) as *mut u8) = v as u8 };
    }
    fn firefly_loadf64(ptr: i64, off: i64) -> f64 {
        unsafe { *((ptr + off) as *const f64) }
    }
    fn firefly_storef64(ptr: i64, off: i64, v: f64) {
        unsafe { *((ptr + off) as *mut f64) = v };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn churn() {
        // keep one live list while allocating lots of garbage
        let keep = firefly_alloc(64, 1);
        unsafe { *(keep as *mut i64) = 12345 };
        for _ in 0..200_000 {
            let p = firefly_alloc(1024, 0);
            unsafe { *(p as *mut i64) = 1 };
        }
        assert_eq!(unsafe { *(keep as *const i64) }, 12345);
        assert!(heap_bytes() < 64 << 20, "heap grew to {}", heap_bytes());
    }

    #[test]
    fn collects_garbage_and_keeps_live_objects() {
        crate::run_program(churn);
    }
}
