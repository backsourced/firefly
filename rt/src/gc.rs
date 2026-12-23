//! Conservative, non-moving, incremental mark-and-sweep garbage collector.
//!
//! **Heap.** Small objects (up to 16 KiB) live in 64 KiB blocks, one size class per block
//! (36 classes, 4 per doubling); larger objects get their own 64 KiB-aligned span. A two-level
//! page table maps every 64 KiB page to its block descriptor, so "is this word a pointer into a
//! live object?" is O(1) and interior pointers (and one-past-the-end pointers: every object has
//! 8 spare bytes) keep objects alive. Each block keeps one flag byte (allocated, scan) and one
//! mark byte per object; a mark byte holds the *epoch* of the cycle that last marked it, so
//! marks never have to be cleared.
//!
//! **Allocation.** Every Firefly thread owns one block per size class (a thread-local
//! allocation buffer): allocating is a free-list pop without locks. A thread takes the heap
//! lock only to get a new block (every 64 KiB at most), and that slow path is also where the
//! collector does its incremental work, paced by allocation.
//!
//! **Roots.** The machine stacks of all threads (scanned conservatively from their recorded
//! stack pointers), callee-saved registers, registered globals and thread closures.
//!
//! **Incremental marking (default).** A cycle starts with a short stop-the-world pause that
//! only scans the roots (stacks, registers, globals) and turns on the write barrier. Marking
//! then proceeds in small slices on allocating threads (and in `gc_step`) while the program
//! runs. Correctness comes from a snapshot-at-the-beginning (Yuasa) write barrier: before a
//! pointer slot in a heap object or a global is overwritten while marking, the old value is
//! logged (`firefly_gc_wb`, into a thread-local buffer), and objects allocated during marking
//! are born marked. So every object reachable at the snapshot is marked, and stacks never have
//! to be rescanned. Marking ends with a second short pause that collects the barrier buffers
//! of all threads (and finishes the remaining gray objects within the pause target).
//!
//! **Lazy sweeping.** Dead objects are freed block by block afterwards: when a thread needs a
//! block of some size class it sweeps unswept blocks of that class first, and every slow path
//! sweeps a few more, so no pause ever sweeps the whole heap.
//!
//! `gc_set_mode("stw")` (or `FIREFLY_GC_MODE=stw`) marks the whole heap in one pause instead.
//! Stress testing: `FIREFLY_GC_THRESHOLD=<bytes>` (small values also send every allocation
//! through the collector's slow path), `FIREFLY_GC_SLICE_BYTES=<n>` (tiny marking slices, so
//! marking stays active for long periods), `FIREFLY_GC_POISON=1` (overwrite freed objects).

use crate::gcstats;
use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::cell::{Cell, UnsafeCell};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU64, AtomicU8, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

const BLOCK: usize = 1 << 16;
const MAX_SMALL: usize = 16384;
const CHUNK_BLOCKS: usize = 16;
const F_ALLOC: u8 = 1;
const F_SCAN: u8 = 2;
/// Largest piece of one object scanned at once (big pointer arrays are scanned in pieces).
const SCAN_PIECE: usize = 16 << 10;
/// Programs get addresses up to here: 47 bits, and 48 on ARM64 (Linux really hands out the upper half).
const ADDR_BITS: usize = if cfg!(target_arch = "aarch64") { 48 } else { 47 };
const ADDR_LIMIT: usize = 1 << ADDR_BITS;
const DIR_LEN: usize = 1 << (ADDR_BITS - 32);

const fn size_classes() -> ([u32; 64], usize) {
    let mut t = [0u32; 64];
    let mut n = 0;
    let mut s = 16usize;
    while s <= MAX_SMALL {
        t[n] = s as u32;
        n += 1;
        if s < 128 {
            s += 16;
        } else {
            let mut p = 1;
            while p * 2 <= s {
                p *= 2;
            }
            s += p / 4;
        }
    }
    (t, n)
}
const CLASSES: ([u32; 64], usize) = size_classes();
const NCLS: usize = CLASSES.1;

const fn class_table() -> [u8; MAX_SMALL / 16 + 1] {
    let mut t = [0u8; MAX_SMALL / 16 + 1];
    let mut c = 0;
    let mut g = 0;
    while g <= MAX_SMALL / 16 {
        while (CLASSES.0[c] as usize) < g * 16 {
            c += 1;
        }
        t[g] = c as u8;
        g += 1;
    }
    t
}
static CLASS_OF: [u8; MAX_SMALL / 16 + 1] = class_table();

// ------------------------------------------------------------------ blocks and page table

struct Block {
    /// 1 = small-object block, 2 = large object
    kind: u8,
    cls: u8,
    objsize: usize,
    nobj: usize,
    /// ceil(2^32 / objsize): `off / objsize == (off * mul) >> 32` for off < 64 KiB
    mul: u64,
    start: usize,
    /// large: object size in bytes; small: BLOCK
    size: usize,
    /// large: the allocation that holds the object (it starts at the next 64 KiB boundary)
    raw: usize,
    /// free list (index + 1 of the first free object, 0 = none); touched only by the owning
    /// thread or, for unowned blocks, under the heap lock
    free: u32,
    nfree: u32,
    flags: Box<[AtomicU8]>,
    marks: Box<[AtomicU8]>,
}

type Leaf = [AtomicPtr<Block>; 1 << 16];
static DIR: [AtomicPtr<Leaf>; DIR_LEN] = [const { AtomicPtr::new(null_mut()) }; DIR_LEN];

#[inline(always)]
fn page_get(addr: usize) -> *mut Block {
    let pn = addr >> 16;
    let d = DIR[(pn >> 16) & (DIR_LEN - 1)].load(Acquire);
    if d.is_null() {
        return null_mut();
    }
    unsafe { (*d)[pn & 0xffff].load(Relaxed) }
}

/// Only called with the heap lock held.
fn page_set(addr: usize, b: *mut Block) {
    let pn = addr >> 16;
    let slot = &DIR[(pn >> 16) & (DIR_LEN - 1)];
    let mut d = slot.load(Acquire);
    if d.is_null() {
        if b.is_null() {
            return;
        }
        d = unsafe { alloc_zeroed(Layout::new::<Leaf>()) } as *mut Leaf;
        if d.is_null() {
            fatal_oom();
        }
        slot.store(d, Release);
    }
    unsafe { (*d)[pn & 0xffff].store(b, Release) };
}

fn fatal_oom() -> ! {
    crate::sys::flush();
    eprintln!("runtime error: out of memory");
    std::process::exit(1);
}

fn atomic_bytes(n: usize, v: u8) -> Box<[AtomicU8]> {
    (0..n).map(|_| AtomicU8::new(v)).collect()
}

// ------------------------------------------------------------------ global state

/// Non-zero while incremental marking is active: generated code calls `firefly_gc_wb` before
/// overwriting a pointer slot in a heap object or a global (snapshot-at-the-beginning barrier).
#[allow(non_upper_case_globals)]
#[no_mangle]
pub static firefly_gc_marking: AtomicI64 = AtomicI64::new(0);

/// Address of the barrier flag (the JIT embeds it as a constant).
pub fn marking_flag_addr() -> usize {
    &firefly_gc_marking as *const AtomicI64 as usize
}

/// Counts the sweeps started. An address remembered under the same count still belongs to the
/// same object, if that object was reachable when it was remembered.
pub(crate) static SWEEPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Mark epoch of the current (or last) cycle; new objects are born with it.
static EPOCH: AtomicU8 = AtomicU8::new(1);
static INCREMENTAL: AtomicBool = AtomicBool::new(true);
static MODE_INIT: AtomicBool = AtomicBool::new(false);
static PAUSE_TARGET_NS: AtomicU64 = AtomicU64::new(1_000_000);

fn incremental() -> bool {
    if !MODE_INIT.load(Relaxed) {
        if let Ok(m) = std::env::var("FIREFLY_GC_MODE") {
            INCREMENTAL.store(m != "stw", Relaxed);
        }
        MODE_INIT.store(true, Relaxed);
    }
    INCREMENTAL.load(Relaxed)
}

fn env_usize(name: &str, cache: &AtomicUsize, dflt: usize) -> usize {
    let c = cache.load(Relaxed);
    if c != 0 {
        return c - 1;
    }
    let v = std::env::var(name).ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(dflt);
    cache.store(v + 1, Relaxed);
    v
}

const DEFAULT_MIN_THRESHOLD: usize = 16 << 20;

/// Minimum collection threshold in bytes. `FIREFLY_GC_THRESHOLD=<bytes>` lowers it (GC stress testing).
fn min_threshold() -> usize {
    static C: AtomicUsize = AtomicUsize::new(0);
    env_usize("FIREFLY_GC_THRESHOLD", &C, DEFAULT_MIN_THRESHOLD).max(1)
}

/// Stress mode (threshold below 1 MiB): every allocation goes through the slow path.
fn stress() -> bool {
    min_threshold() < (1 << 20)
}

/// Incremental mode starts marking once `trigger_frac * live` bytes were allocated since the
/// last cycle (`FIREFLY_GC_TRIGGER=<percent>`, default 50) and paces marking to finish by `live`.
fn trigger_frac() -> f64 {
    static C: AtomicUsize = AtomicUsize::new(0);
    (env_usize("FIREFLY_GC_TRIGGER", &C, 50).clamp(10, 95)) as f64 / 100.0
}

/// `FIREFLY_GC_SLICE_BYTES`: fixed (tiny) amount of marking per slice, for barrier testing.
fn fixed_slice() -> usize {
    static C: AtomicUsize = AtomicUsize::new(0);
    env_usize("FIREFLY_GC_SLICE_BYTES", &C, 0)
}

/// `FIREFLY_GC_NO_BARRIER=1` disables the write barrier (only to check that the barrier
/// tests detect it; the collector is then incorrect).
fn no_barrier() -> bool {
    static C: AtomicUsize = AtomicUsize::new(0);
    env_usize("FIREFLY_GC_NO_BARRIER", &C, 0) != 0
}

fn poison() -> bool {
    static C: AtomicUsize = AtomicUsize::new(0);
    env_usize("FIREFLY_GC_POISON", &C, 0) != 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Marking,
    Sweeping,
}

/// Per-thread allocation state: one owned block per size class and the barrier buffer.
pub(crate) struct LocalBuf {
    cur: [*mut Block; NCLS],
    satb: Vec<usize>,
    /// bytes allocated from `cur` blocks not yet added to the heap's `alloc_total`
    bytes: usize,
}

impl LocalBuf {
    const fn new() -> LocalBuf {
        LocalBuf { cur: [null_mut(); NCLS], satb: Vec::new(), bytes: 0 }
    }
}

struct Heap {
    phase: Phase,
    /// swept small blocks with free objects, per class (not owned by a thread)
    avail: [Vec<*mut Block>; NCLS],
    /// small blocks waiting to be swept (Sweeping phase), per class
    unswept: [Vec<*mut Block>; NCLS],
    /// small blocks without free objects (or given back by threads), swept next cycle
    full: Vec<*mut Block>,
    larges: Vec<*mut Block>,
    large_unswept: Vec<*mut Block>,
    spare: Vec<usize>,
    /// gray objects: (address, bytes still to scan)
    gray: Vec<(usize, usize)>,
    /// barrier entries handed over by threads that cannot keep a buffer
    satb_in: Vec<usize>,
    /// Addresses of static word slots (program globals) that hold heap pointers.
    roots: Vec<usize>,
    /// allocation state of threads that are not Firefly threads
    shared: LocalBuf,
    sweep_epoch: u8,
    /// bytes allocated (object sizes; monotonic; threads report theirs at slow paths)
    alloc_total: usize,
    /// alloc_total when the last marking ended
    cycle_alloc0: usize,
    /// alloc_total when the current marking started
    mark_alloc0: usize,
    /// bytes to scan per byte allocated during marking
    ratio: f64,
    /// bytes allocated during marking after which marking is finished without a time limit
    hard_limit: usize,
    /// live estimate after the last cycle
    live: usize,
    /// bytes marked in the current cycle
    marked: usize,
    /// bytes scanned in the current cycle (marking progress, for pacing)
    scanned: usize,
    /// bytes in small blocks and large objects in use (approximate footprint)
    footprint: usize,
}

const fn heap_new() -> Heap {
    Heap {
        phase: Phase::Idle,
        avail: [const { Vec::new() }; NCLS],
        unswept: [const { Vec::new() }; NCLS],
        full: Vec::new(),
        larges: Vec::new(),
        large_unswept: Vec::new(),
        spare: Vec::new(),
        gray: Vec::new(),
        satb_in: Vec::new(),
        roots: Vec::new(),
        shared: LocalBuf::new(),
        sweep_epoch: 0,
        alloc_total: 0,
        cycle_alloc0: 0,
        mark_alloc0: 0,
        ratio: 1.0,
        hard_limit: usize::MAX,
        live: 0,
        marked: 0,
        scanned: 0,
        footprint: 0,
    }
}

/// The heap, guarded by a spin lock (`lock_heap`) whose waiters keep polling for safepoints.
struct HeapCell(UnsafeCell<Heap>);
unsafe impl Sync for HeapCell {}

static HEAP: HeapCell = HeapCell(UnsafeCell::new(heap_new()));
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

fn try_lock_heap() -> Option<HeapLock> {
    if LOCKED.swap(true, Acquire) {
        return None;
    }
    Some(HeapLock(unsafe { &mut *HEAP.0.get() }))
}

thread_local! {
    static LOCAL: UnsafeCell<LocalBuf> = const { UnsafeCell::new(LocalBuf::new()) };
    /// Is this a registered Firefly thread (whose buffer the collector can reach)?
    static BUFFERED: Cell<bool> = const { Cell::new(false) };
}

/// Address of this thread's allocation buffer; enables buffering. The caller registers the
/// address with the thread registry (under the scheduler lock) so collections reach it.
pub(crate) fn local_buf_enable() -> usize {
    BUFFERED.with(|b| b.set(true));
    LOCAL.with(|l| l.get() as usize)
}

/// Give this thread's blocks and barrier buffer back to the heap and stop buffering (thread end).
pub(crate) fn local_buf_disable() {
    let g = lock_heap();
    let buf = LOCAL.with(|l| l.get());
    g.0.release_buf(buf);
    BUFFERED.with(|b| b.set(false));
}

/// Stop buffering without flushing (the buffer was released by `drain_all`).
pub(crate) fn local_buf_off() {
    BUFFERED.with(|b| b.set(false));
}

/// The program ended (the world is stopped for good): give back the blocks of all threads and
/// abandon a marking cycle in progress (the next program starts a new one).
pub(crate) fn drain_all(h: &mut HeapLock, bufs: &[usize]) {
    let h = &mut *h.0;
    for &b in bufs {
        h.release_buf(b as *mut LocalBuf);
    }
    if h.phase == Phase::Marking {
        firefly_gc_marking.store(0, SeqCst);
        h.gray.clear();
        h.satb_in.clear();
        h.phase = Phase::Idle;
        h.cycle_alloc0 = h.alloc_total;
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
            // callee-saved on Windows
            "mov [rax + 48], rsi",
            "mov [rax + 56], rdi",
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

// ------------------------------------------------------------------ allocation

/// Pop an object from an owned block (no lock); 0 if the block is full.
#[inline(always)]
unsafe fn take(b: *mut Block, scan: bool) -> usize {
    if b.is_null() {
        return 0;
    }
    let b = &mut *b;
    if b.free == 0 {
        return 0;
    }
    let i = (b.free - 1) as usize;
    let p = b.start + i * b.objsize;
    b.free = *(p as *const u32);
    b.nfree -= 1;
    std::ptr::write_bytes(p as *mut u8, 0, b.objsize);
    b.marks[i].store(EPOCH.load(Relaxed), Relaxed);
    b.flags[i].store(F_ALLOC | if scan { F_SCAN } else { 0 }, Release);
    p
}

pub fn alloc(size: usize, scan: bool) -> usize {
    // +8 so a pointer one past the last element still points inside the object
    let total = (size + 8 + 15) & !15;
    if total > MAX_SMALL {
        return alloc_large(total, scan);
    }
    let c = CLASS_OF[total >> 4] as usize;
    if BUFFERED.with(|b| b.get()) {
        let tl = LOCAL.with(|l| l.get());
        if !stress() {
            let p = unsafe { take((*tl).cur[c], scan) };
            if p != 0 {
                unsafe { (*tl).bytes += CLASSES.0[c] as usize };
                return p;
            }
        }
        return alloc_slow(tl, c, scan);
    }
    alloc_slow(null_mut(), c, scan)
}

#[inline(never)]
fn alloc_slow(tl: *mut LocalBuf, c: usize, scan: bool) -> usize {
    let g = lock_heap();
    let h = &mut *g.0;
    let tl = if tl.is_null() { &mut h.shared as *mut LocalBuf } else { tl };
    unsafe {
        h.alloc_total += std::mem::take(&mut (*tl).bytes);
    }
    h.tick(tl);
    h.alloc_total += CLASSES.0[c] as usize;
    unsafe {
        let p = take((*tl).cur[c], scan);
        if p != 0 {
            return p;
        }
        let old = (*tl).cur[c];
        if !old.is_null() {
            h.full.push(old);
        }
        let b = h.get_block(c);
        (*tl).cur[c] = b;
        take(b, scan)
    }
}

fn alloc_large(total: usize, scan: bool) -> usize {
    if total > (1 << 40) {
        crate::sys::rt_error(0, "out of memory");
    }
    let span = (total + BLOCK - 1) & !(BLOCK - 1);
    // aligned by hand (see new_block): big arrays come from lazily zeroed fresh pages
    let raw = unsafe { alloc_zeroed(Layout::from_size_align_unchecked(span + BLOCK, 16)) } as usize;
    if raw == 0 {
        crate::sys::rt_error(0, "out of memory");
    }
    let p = (raw + BLOCK - 1) & !(BLOCK - 1);
    let g = lock_heap();
    let h = &mut *g.0;
    let tl = if BUFFERED.with(|b| b.get()) { LOCAL.with(|l| l.get()) } else { &mut h.shared as *mut LocalBuf };
    h.tick(tl);
    let b = Box::into_raw(Box::new(Block {
        kind: 2,
        cls: 0,
        objsize: total,
        nobj: 1,
        mul: 0,
        start: p,
        size: total,
        raw,
        free: 0,
        nfree: 0,
        flags: atomic_bytes(1, F_ALLOC | if scan { F_SCAN } else { 0 }),
        marks: atomic_bytes(1, EPOCH.load(Relaxed)),
    }));
    let mut a = p;
    while a < p + span {
        page_set(a, b);
        a += BLOCK;
    }
    h.larges.push(b);
    h.alloc_total += total;
    h.footprint += span;
    p
}

impl Heap {
    /// A swept block of class `c` with free objects, now owned by the caller.
    fn get_block(&mut self, c: usize) -> *mut Block {
        if let Some(b) = self.avail[c].pop() {
            return b;
        }
        while let Some(b) = self.unswept[c].pop() {
            unsafe {
                self.sweep_block(b);
                if (*b).nfree > 0 {
                    return b;
                }
            }
            self.full.push(b);
        }
        self.new_block(c)
    }

    fn new_block(&mut self, c: usize) -> *mut Block {
        let mem = match self.spare.pop() {
            Some(m) => m,
            None => {
                // 16-byte alignment, aligned by hand: the system allocator then hands out fresh
                // zero pages (calloc) instead of clearing an over-aligned allocation
                let raw = unsafe { alloc_zeroed(Layout::from_size_align_unchecked((CHUNK_BLOCKS + 1) * BLOCK, 16)) } as usize;
                if raw == 0 {
                    fatal_oom();
                }
                let a = (raw + BLOCK - 1) & !(BLOCK - 1);
                for i in (1..CHUNK_BLOCKS).rev() {
                    self.spare.push(a + i * BLOCK);
                }
                a
            }
        };
        let objsize = CLASSES.0[c] as usize;
        let nobj = BLOCK / objsize;
        let b = Box::into_raw(Box::new(Block {
            kind: 1,
            cls: c as u8,
            objsize,
            nobj,
            mul: (1u64 << 32).div_ceil(objsize as u64),
            start: mem,
            size: BLOCK,
            raw: 0,
            free: 0,
            nfree: 0,
            flags: atomic_bytes(nobj, 0),
            marks: atomic_bytes(nobj, 0),
        }));
        unsafe {
            let mut head = 0u32;
            for i in (0..nobj).rev() {
                *((mem + i * objsize) as *mut u32) = head;
                head = i as u32 + 1;
            }
            (*b).free = head;
            (*b).nfree = nobj as u32;
        }
        page_set(mem, b);
        self.footprint += BLOCK;
        b
    }

    /// Free the dead objects of an unowned small block and rebuild its free list.
    unsafe fn sweep_block(&mut self, b: *mut Block) {
        let ep = self.sweep_epoch;
        let poison = poison();
        let b = &mut *b;
        let mut head = 0u32;
        let mut nfree = 0u32;
        for i in (0..b.nobj).rev() {
            let f = b.flags[i].load(Relaxed);
            let p = b.start + i * b.objsize;
            if f & F_ALLOC != 0 {
                if b.marks[i].load(Relaxed) == ep {
                    continue;
                }
                b.flags[i].store(0, Relaxed);
                if poison {
                    std::ptr::write_bytes(p as *mut u8, 0xA5, b.objsize);
                }
            }
            *(p as *mut u32) = head;
            head = i as u32 + 1;
            nfree += 1;
        }
        b.free = head;
        b.nfree = nfree;
    }

    /// Sweep up to `n` unswept blocks (any class) and `n` large objects; true when done.
    fn sweep_some(&mut self, mut n: usize) -> bool {
        for c in 0..NCLS {
            while n > 0 {
                let Some(b) = self.unswept[c].pop() else { break };
                n -= 1;
                unsafe {
                    self.sweep_block(b);
                    if (*b).nfree as usize == (*b).nobj {
                        self.release_block(b);
                    } else if (*b).nfree > 0 {
                        self.avail[c].push(b);
                    } else {
                        self.full.push(b);
                    }
                }
            }
        }
        let mut k = 0;
        while k < n.max(16) {
            let Some(b) = self.large_unswept.pop() else { break };
            k += 1;
            self.sweep_large(b);
        }
        let done = self.unswept.iter().all(|u| u.is_empty()) && self.large_unswept.is_empty();
        if done && self.phase == Phase::Sweeping {
            self.phase = Phase::Idle;
        }
        done
    }

    fn finish_sweep(&mut self) {
        while !self.sweep_some(1 << 20) {}
    }

    unsafe fn release_block(&mut self, b: *mut Block) {
        page_set((*b).start, null_mut());
        self.spare.push((*b).start);
        self.footprint -= BLOCK;
        drop(Box::from_raw(b));
    }

    fn sweep_large(&mut self, b: *mut Block) {
        unsafe {
            if (*b).marks[0].load(Relaxed) == self.sweep_epoch {
                self.larges.push(b);
                return;
            }
            let start = (*b).start;
            let span = ((*b).size + BLOCK - 1) & !(BLOCK - 1);
            let mut a = start;
            while a < start + span {
                if page_get(a) == b {
                    page_set(a, null_mut());
                }
                a += BLOCK;
            }
            if poison() {
                std::ptr::write_bytes(start as *mut u8, 0xA5, (*b).size);
            }
            dealloc((*b).raw as *mut u8, Layout::from_size_align_unchecked(span + BLOCK, 16));
            self.footprint -= span;
            drop(Box::from_raw(b));
        }
    }

    /// A thread ends (or the program): its owned blocks go back to the heap, its barrier
    /// entries are shaded.
    fn release_buf(&mut self, buf: *mut LocalBuf) {
        if buf.is_null() {
            return;
        }
        let t = unsafe { &mut *buf };
        self.alloc_total += std::mem::take(&mut t.bytes);
        for c in 0..NCLS {
            let b = std::mem::replace(&mut t.cur[c], null_mut());
            if !b.is_null() {
                self.full.push(b);
            }
        }
        let satb = std::mem::take(&mut t.satb);
        if self.phase == Phase::Marking {
            for w in satb {
                self.shade(w);
            }
        }
    }

    // -------------------------------------------------------------- marking

    #[inline]
    fn shade(&mut self, w: usize) {
        if !(0x10000..ADDR_LIMIT).contains(&w) {
            return;
        }
        let b = page_get(w);
        if b.is_null() {
            return;
        }
        let ep = EPOCH.load(Relaxed);
        let b = unsafe { &*b };
        let i = if b.kind == 1 {
            let i = (((w - b.start) as u64 * b.mul) >> 32) as usize;
            if i >= b.nobj {
                return;
            }
            i
        } else {
            if w < b.start || w >= b.start + b.size {
                return;
            }
            0
        };
        let f = b.flags[i].load(Acquire);
        if f & F_ALLOC == 0 || b.marks[i].load(Relaxed) == ep {
            return;
        }
        b.marks[i].store(ep, Relaxed);
        self.marked += b.objsize;
        if f & F_SCAN != 0 {
            self.gray.push((b.start + i * b.objsize, b.objsize));
        }
    }

    fn scan_range(&mut self, lo: usize, hi: usize) {
        let mut a = lo & !7;
        while a + 8 <= hi {
            let w = unsafe { std::ptr::read_volatile(a as *const usize) };
            self.shade(w);
            a += 8;
        }
    }

    /// Process gray objects until `budget` bytes are scanned or `deadline` passes; true when
    /// no gray object is left.
    fn mark(&mut self, budget: usize, deadline: Option<Instant>) -> bool {
        let mut done = 0usize;
        let mut since_check = 0usize;
        while let Some((start, len)) = self.gray.pop() {
            let piece = len.min(SCAN_PIECE);
            if len > piece {
                self.gray.push((start + piece, len - piece));
            }
            self.scan_range(start, start + piece);
            done += piece;
            self.scanned += piece;
            // a scanned word costs up to a cache miss or two: look at the clock every ~2 KiB
            since_check += piece + 256;
            if done >= budget {
                break;
            }
            if since_check >= 2048 {
                since_check = 0;
                if let Some(d) = deadline {
                    if Instant::now() >= d {
                        break;
                    }
                }
            }
        }
        self.gray.is_empty()
    }

    fn shade_buffers(&mut self, bufs: &[usize]) {
        for &b in bufs {
            let t = unsafe { &mut *(b as *mut LocalBuf) };
            let satb = std::mem::take(&mut t.satb);
            for &w in &satb {
                self.shade(w);
            }
            t.satb = satb;
            t.satb.clear();
        }
        let satb = std::mem::take(&mut self.satb_in);
        for w in satb {
            self.shade(w);
        }
    }

    /// With the world stopped: new epoch, shade the roots.
    fn snapshot_roots(&mut self, world: &crate::thread::World) {
        let e = EPOCH.load(Relaxed);
        EPOCH.store(if e == 255 { 1 } else { e + 1 }, Relaxed);
        self.marked = 0;
        self.scanned = 0;
        self.gray.clear();
        self.satb_in.clear();
        for b in crate::thread::local_bufs(world) {
            unsafe {
                (*(b as *mut LocalBuf)).satb.clear();
                self.alloc_total += std::mem::take(&mut (*(b as *mut LocalBuf)).bytes);
            }
        }
        let regs = dump_regs();
        for &r in &regs {
            self.shade(r);
        }
        let marker = 0usize;
        let sp = std::hint::black_box(&marker) as *const usize as usize;
        let base = STACK_HI.with(|c| c.get());
        self.scan_range(sp & !7, base & !7);
        let (ranges, words) = crate::thread::gc_roots(world);
        for w in words {
            self.shade(w);
        }
        for (lo, hi) in ranges {
            self.scan_range(lo, hi & !7);
        }
        for i in 0..self.roots.len() {
            let w = unsafe { std::ptr::read_volatile(self.roots[i] as *const usize) };
            self.shade(w);
        }
        std::hint::black_box(&regs);
        self.mark_alloc0 = self.alloc_total;
    }

    /// With the world stopped and marking complete: barrier off, every block to the sweeper.
    fn end_marking(&mut self, world: &crate::thread::World) {
        firefly_gc_marking.store(0, SeqCst);
        for b in crate::thread::local_bufs(world) {
            let b = b as *mut LocalBuf;
            unsafe { (*b).satb.clear() };
            self.release_buf(b);
        }
        let shared = &mut self.shared as *mut LocalBuf;
        self.release_buf(shared);
        for c in 0..NCLS {
            let v = std::mem::take(&mut self.avail[c]);
            self.unswept[c].extend(v);
        }
        for b in std::mem::take(&mut self.full) {
            let c = unsafe { (*b).cls } as usize;
            self.unswept[c].push(b);
        }
        self.large_unswept.extend(std::mem::take(&mut self.larges));
        self.sweep_epoch = EPOCH.load(Relaxed);
        SWEEPS.fetch_add(1, Relaxed);
        self.phase = Phase::Sweeping;
        self.live = self.marked + (self.alloc_total - self.mark_alloc0);
        self.cycle_alloc0 = self.alloc_total;
        gcstats::LAST_LIVE.store(self.marked as u64, Relaxed);
    }

    fn mark_target(&self) -> usize {
        ((self.alloc_total - self.mark_alloc0) as f64 * self.ratio) as usize + (64 << 10)
    }

    fn trigger(&self) -> usize {
        let m = min_threshold();
        if stress() {
            return m;
        }
        let frac = if incremental() { trigger_frac() } else { 1.0 };
        m.max((self.live as f64 * frac) as usize)
    }

    fn pause_deadline(&self, t0: Instant) -> Option<Instant> {
        if self.alloc_total - self.mark_alloc0 > self.hard_limit {
            return None; // marking fell far behind allocation: finish it now
        }
        Some(t0 + Duration::from_nanos(PAUSE_TARGET_NS.load(Relaxed)))
    }

    /// Start an incremental cycle: one short pause that shades the roots.
    fn start_incremental(&mut self) {
        let t0 = Instant::now();
        let world = crate::thread::stop_world();
        self.snapshot_roots(&world);
        firefly_gc_marking.store(1, SeqCst);
        self.phase = Phase::Marking;
        // pace: marking should finish before the heap reaches about 2 * live (as with
        // stop-the-world collection): within the allocation left between the trigger and that
        let goal = min_threshold().max(self.live);
        let budget = goal.saturating_sub(self.trigger()).max(min_threshold() / 2).max(1 << 16);
        self.ratio = ((self.live + (1 << 20)) as f64 * 1.25 / budget as f64).max(0.5);
        self.hard_limit = budget.saturating_mul(4);
        crate::thread::resume_world(world);
        gcstats::record(t0.elapsed().as_nanos() as u64, true);
    }

    /// Try to end marking: stop the world, collect the barrier buffers, finish the remaining
    /// gray objects within the pause target (or entirely, if `deadline` is None).
    fn try_finish(&mut self, deadline_from_now: bool) {
        let t0 = Instant::now();
        let world = crate::thread::stop_world();
        let bufs = crate::thread::local_bufs(&world);
        loop {
            self.shade_buffers(&bufs);
            let deadline = if deadline_from_now { self.pause_deadline(t0) } else { None };
            if !self.mark(usize::MAX, deadline) {
                break;
            }
            // the other threads are stopped and this one stores nothing meanwhile: buffers
            // filled during this pause can only come from shading itself (none)
            if bufs.iter().all(|&b| unsafe { (*(b as *mut LocalBuf)).satb.is_empty() }) && self.satb_in.is_empty() {
                self.end_marking(&world);
                gcstats::cycle_done(false);
                break;
            }
        }
        crate::thread::resume_world(world);
        gcstats::record(t0.elapsed().as_nanos() as u64, true);
    }

    /// One slice of marking paid for by `alloc` bytes of allocation (or a time budget).
    fn mark_slice(&mut self, tl: *mut LocalBuf, budget: usize, deadline: Option<Instant>) {
        let satb = unsafe { std::mem::take(&mut (*tl).satb) };
        for &w in &satb {
            self.shade(w);
        }
        unsafe {
            (*tl).satb = satb;
            (*tl).satb.clear();
        }
        if self.mark(budget, deadline) {
            self.try_finish(true);
        }
    }

    /// A whole cycle in one pause (stop-the-world mode, `gc_collect()`).
    fn full_collect(&mut self) {
        let t0 = Instant::now();
        if self.phase == Phase::Marking {
            let world = crate::thread::stop_world();
            let bufs = crate::thread::local_bufs(&world);
            self.shade_buffers(&bufs);
            self.mark(usize::MAX, None);
            self.end_marking(&world);
            crate::thread::resume_world(world);
            gcstats::cycle_done(false);
        }
        self.finish_sweep();
        let world = crate::thread::stop_world();
        self.snapshot_roots(&world);
        self.mark(usize::MAX, None);
        self.end_marking(&world);
        crate::thread::resume_world(world);
        gcstats::record(t0.elapsed().as_nanos() as u64, true);
        gcstats::cycle_done(true);
    }

    /// Collector work on an allocation slow path (recorded as one pause of this thread).
    fn tick(&mut self, tl: *mut LocalBuf) {
        if self.phase == Phase::Idle && self.alloc_total - self.cycle_alloc0 < self.trigger() {
            return;
        }
        if self.phase == Phase::Marking && incremental() && fixed_slice() == 0 && self.mark_target() <= self.scanned && self.pause_deadline(Instant::now()).is_some() {
            return; // marking is ahead of allocation (e.g. thanks to gc_step): no assist needed
        }
        let t0 = Instant::now();
        let ph = self.phase;
        let c0 = gcstats::thread_cpu_ns();
        self.tick_work(tl);
        let ns = t0.elapsed().as_nanos() as u64;
        let cpu = gcstats::thread_cpu_ns().saturating_sub(c0);
        if ns > 1_500_000 && std::env::var_os("FIREFLY_GC_TRACE").is_some() {
            eprintln!("[gc] slow slice {:.2} ms (cpu {:.2} ms) phase {} -> {} gray {}", ns as f64 / 1e6, cpu as f64 / 1e6, ph as u8, self.phase as u8, self.gray.len());
        }
        gcstats::record_slice(ns, cpu);
    }

    fn tick_work(&mut self, tl: *mut LocalBuf) {
        if self.phase == Phase::Sweeping {
            self.sweep_some(4);
        }
        if stack_hi() == 0 {
            return; // not a Firefly thread / stack base unknown: never start a collection here
        }
        match self.phase {
            Phase::Marking => {
                if !incremental() {
                    self.full_collect();
                    return;
                }
                // pacing: by now `ratio` bytes should be scanned per byte allocated since marking
                // started; this thread pays the difference (work done in gc_step counts)
                let budget = match fixed_slice() {
                    0 => self.mark_target().saturating_sub(self.scanned).max(4096),
                    n => n,
                };
                let deadline = self.pause_deadline(Instant::now());
                self.mark_slice(tl, if deadline.is_none() { usize::MAX } else { budget }, deadline);
            }
            _ => {
                if self.alloc_total - self.cycle_alloc0 >= self.trigger() {
                    if self.phase == Phase::Sweeping {
                        self.finish_sweep();
                    }
                    if incremental() {
                        self.start_incremental();
                    } else {
                        self.full_collect();
                    }
                }
            }
        }
    }

    /// `gc_step(budget)`: collector work now (e.g. in a frame's idle time); true when idle.
    fn step(&mut self, tl: *mut LocalBuf, budget_ns: u64) -> bool {
        let t0 = Instant::now();
        let idle = self.step_work(tl, budget_ns, t0);
        gcstats::record_step(t0.elapsed().as_nanos() as u64);
        idle
    }

    fn step_work(&mut self, tl: *mut LocalBuf, budget_ns: u64, t0: Instant) -> bool {
        let deadline = t0 + Duration::from_nanos(budget_ns);
        if stack_hi() == 0 || !incremental() {
            if self.phase == Phase::Sweeping {
                while Instant::now() < deadline && !self.sweep_some(8) {}
            }
            return self.phase == Phase::Idle;
        }
        loop {
            match self.phase {
                Phase::Idle => {
                    // start a little early when a cycle is nearly due: its work then happens here
                    if self.alloc_total - self.cycle_alloc0 < self.trigger() / 5 * 4 || budget_ns == 0 {
                        return true;
                    }
                    self.start_incremental();
                }
                Phase::Marking => {
                    let satb = unsafe { std::mem::take(&mut (*tl).satb) };
                    for &w in &satb {
                        self.shade(w);
                    }
                    unsafe { (*tl).satb = satb; (*tl).satb.clear(); }
                    if !self.mark(usize::MAX, Some(deadline)) {
                        return false;
                    }
                    let left = deadline.saturating_duration_since(Instant::now()).as_nanos() as u64;
                    let saved = PAUSE_TARGET_NS.load(Relaxed);
                    PAUSE_TARGET_NS.store(left.max(1), Relaxed);
                    self.try_finish(true);
                    PAUSE_TARGET_NS.store(saved, Relaxed);
                    if self.phase == Phase::Marking {
                        return false;
                    }
                }
                Phase::Sweeping => {
                    while Instant::now() < deadline {
                        if self.sweep_some(8) {
                            break;
                        }
                    }
                    return self.phase == Phase::Idle;
                }
            }
            if Instant::now() >= deadline {
                return self.phase == Phase::Idle;
            }
        }
    }
}

// ------------------------------------------------------------------ write barrier

/// Slow path of the write barrier: `slot` (a pointer slot in a heap object or a global) is
/// about to be overwritten while marking is active; log its old value.
#[cold]
#[inline(never)]
fn wb_slow(slot: usize) {
    if no_barrier() {
        return;
    }
    let old = unsafe { std::ptr::read_volatile(slot as *const usize) };
    if !(0x10000..ADDR_LIMIT).contains(&old) {
        return;
    }
    if BUFFERED.with(|b| b.get()) {
        let tl = LOCAL.with(|l| l.get());
        let n = unsafe {
            (*tl).satb.push(old);
            (*tl).satb.len()
        };
        if n >= 1 << 16 {
            if let Some(g) = try_lock_heap() {
                let h = &mut *g.0;
                if h.phase == Phase::Marking {
                    h.shade_buffers(&[tl as usize]);
                }
            }
        }
    } else {
        let g = lock_heap();
        if g.0.phase == Phase::Marking {
            g.0.satb_in.push(old);
        }
    }
}

// `firefly_gc_wb_preserve`: the barrier's slow path for Cranelift code, called with the
// "preserve all" convention (slot address in rdi) so that the never-taken call in a store
// sequence does not force live values out of caller-saved registers (same frame layout as
// `firefly_safepoint_preserve` in thread.rs).
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    concat!(".globl ", crate::ff_c_name!("firefly_gc_wb_preserve")),
    ".p2align 4",
    concat!(crate::ff_c_name!("firefly_gc_wb_preserve"), ":"),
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
    f = sym firefly_gc_wb,
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    fn firefly_gc_wb_preserve();
}

/// Symbol and address of the register-preserving barrier stub (x86-64 only).
pub fn wb_stub() -> Option<(&'static str, usize)> {
    #[cfg(target_arch = "x86_64")]
    {
        Some(("firefly_gc_wb_preserve", firefly_gc_wb_preserve as *const () as usize))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

/// Write barrier for runtime code: call before overwriting a pointer slot of a heap object.
#[inline(always)]
pub(crate) fn wb(slot: *const i64) {
    if firefly_gc_marking.load(Relaxed) != 0 {
        wb_slow(slot as usize);
    }
}

/// Store a pointer into a slot of an existing heap object (with the write barrier).
#[inline(always)]
pub(crate) unsafe fn store_ptr(slot: *mut i64, v: i64) {
    wb(slot);
    *slot = v;
}

// ------------------------------------------------------------------ public API

pub fn collect_now() {
    if stack_hi() == 0 {
        return;
    }
    let g = lock_heap();
    let h = &mut *g.0;
    let t0 = Instant::now();
    let c0 = gcstats::thread_cpu_ns();
    h.full_collect();
    h.finish_sweep();
    gcstats::record_slice(t0.elapsed().as_nanos() as u64, gcstats::thread_cpu_ns().saturating_sub(c0));
}

/// `FIREFLY_GC_STATS=1`: print the collector summary (end of the program).
pub(crate) fn exit_report() {
    if gcstats::enabled() {
        gcstats::print_summary(if incremental() { "incremental" } else { "stw" }, heap_bytes());
    }
}

/// Bytes in use: live after the last cycle plus everything handed out since.
pub fn heap_bytes() -> usize {
    let g = lock_heap();
    let own = if BUFFERED.with(|b| b.get()) { LOCAL.with(|l| unsafe { (*l.get()).bytes }) } else { 0 };
    g.0.live + (g.0.alloc_total - g.0.cycle_alloc0) + own
}

fn current_buf(h: &mut Heap) -> *mut LocalBuf {
    if BUFFERED.with(|b| b.get()) {
        LOCAL.with(|l| l.get())
    } else {
        &mut h.shared as *mut LocalBuf
    }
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
    // write barrier slow path (generated code checks `firefly_gc_marking` first)
    fn firefly_gc_wb(slot: i64) {
        wb_slow(slot as usize);
    }
    fn firefly_heap_bytes() -> i64 {
        heap_bytes() as i64
    }
    fn firefly_gc_stats() -> i64 {
        let a = gcstats::snapshot();
        let (heap, live) = {
            let g = lock_heap();
            (g.0.footprint as i64, gcstats::LAST_LIVE.load(Relaxed) as i64)
        };
        let extra = [heap, live, incremental() as i64];
        let out = crate::coll::firefly_arr_new((a.len() + extra.len()) as i64, 0, 0);
        for (i, v) in a.iter().chain(extra.iter()).enumerate() {
            unsafe { *((out as *mut i64).add(1 + i)) = *v };
        }
        out
    }
    fn firefly_gc_reset_stats() {
        gcstats::reset();
    }
    // up to `budget_us` microseconds of collector work now; 1 when the collector is idle
    fn firefly_gc_step(budget_us: i64) -> i64 {
        let g = lock_heap();
        let h = &mut *g.0;
        let tl = current_buf(h);
        h.step(tl, budget_us.max(0) as u64 * 1000) as i64
    }
    // 0 = stop-the-world, 1 = incremental; returns 1
    fn firefly_gc_set_mode(mode: i64) -> i64 {
        incremental();
        let g = lock_heap();
        let h = &mut *g.0;
        if mode == 0 && h.phase == Phase::Marking && stack_hi() != 0 {
            h.full_collect();
        }
        INCREMENTAL.store(mode != 0, Relaxed);
        1
    }
    fn firefly_gc_set_pause_target_us(us: i64) {
        PAUSE_TARGET_NS.store(us.clamp(10, 1_000_000_000) as u64 * 1000, Relaxed);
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
        // raw memory may hold pointers: the barrier treats the old word conservatively
        unsafe { store_ptr((ptr + off) as *mut i64, v) };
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

    /// The highest addresses have their own entries in the block table.
    #[test]
    fn block_table_covers_all_addresses() {
        let (high, b) = (ADDR_LIMIT - BLOCK, 0x1000 as *mut Block);
        let _heap = lock_heap();
        page_set(high, b);
        assert_eq!(page_get(high), b);
        assert!(page_get(high & (ADDR_LIMIT / 2 - 1)).is_null());
        page_set(high, null_mut());
    }

    #[test]
    fn collects_garbage_and_keeps_live_objects() {
        crate::run_program(churn);
    }

    #[test]
    fn size_classes_cover_small_objects() {
        assert_eq!(NCLS, 36);
        for g in 1..=MAX_SMALL / 16 {
            let c = CLASS_OF[g] as usize;
            assert!(CLASSES.0[c] as usize >= g * 16);
            assert!(c == 0 || (CLASSES.0[c - 1] as usize) < g * 16);
        }
    }
}
