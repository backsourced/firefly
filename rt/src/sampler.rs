//! The sampling profiler behind `firefly profile`: about a thousand times per second of processor
//! time, note where the program is. The program runs at its normal speed, because nothing is added
//! to its functions.
//!
//! (Linux gives out at most one signal per tick of its clock, often 250 per second.)
//!
//! On when `FIREFLY_PROFILE_OUT` names a file; the stacks are written there when the program ends,
//! when Ctrl+C is pressed, or after `FIREFLY_PROFILE_SECS`. One line per different stack: how often,
//! then its functions from the inside out as `name|file|line`, separated by tabs.
//!
//! Linux and macOS send a signal to a running thread; its handler reads the stack. On Windows a
//! thread of its own stops the others for a moment. Neither may allocate or take a lock while the
//! program stands still, so samples go into a buffer made at the start.
//!
//! The C code of a profiled program keeps frame pointers. The runtime (Rust) and the C library do
//! not, so when the chain of frames is broken, the next place that looks like a saved frame is
//! searched on the stack.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Words in the buffer: some ten minutes for one busy thread. The system gives memory as it is used.
const ROOM: usize = 16 << 20;
/// Frames kept of one stack.
const DEEP: usize = 120;
/// Of these, how many that are only possibly return addresses. They have this bit set.
#[cfg(unix)]
const NEAR: usize = 40;
const MAYBE: usize = 1 << 63;

static BUF: AtomicUsize = AtomicUsize::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);
static LOST: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
static OUT: OnceLock<String> = OnceLock::new();
/// The addresses of the program's code, without shared libraries.
#[cfg(unix)]
static CODE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

#[cfg(unix)]
fn in_code(a: usize) -> bool {
    a >= CODE[0].load(Ordering::Relaxed) && a < CODE[1].load(Ordering::Relaxed)
}

/// Keep one stack: a word with its length, then the addresses.
fn keep(ips: &[usize]) {
    let at = USED.fetch_add(ips.len() + 1, Ordering::Relaxed);
    if at + ips.len() + 1 > ROOM {
        LOST.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let buf = BUF.load(Ordering::Relaxed) as *mut usize;
    // SAFETY: this part of the buffer is this sample's alone
    unsafe {
        for (i, ip) in ips.iter().enumerate() {
            *buf.add(at + 1 + i) = *ip;
        }
        *buf.add(at) = ips.len() | 1 << 62;
    }
}

/// Is there a saved frame pointer with a return address behind it at `a`?
#[cfg(unix)]
unsafe fn is_record(a: usize, hi: usize) -> bool {
    if a % 8 != 0 || a + 16 > hi {
        return false;
    }
    let (next, ra) = (*(a as *const usize), *((a + 8) as *const usize));
    next > a && next % 16 == 0 && next + 16 <= hi && in_code(ra) && in_code(*((next + 8) as *const usize))
}

/// The addresses of code found so far.
#[cfg(unix)]
struct Found {
    ips: [usize; DEEP],
    n: usize,
    maybe: usize,
}

#[cfg(unix)]
impl Found {
    fn add(&mut self, ip: usize) {
        if self.n < DEEP {
            self.ips[self.n] = ip;
            self.n += 1;
        }
    }
    /// The words from `a` to `end` that may be return addresses of functions without a frame, or
    /// left over from earlier calls. The names decide later.
    unsafe fn look(&mut self, mut a: usize, end: usize) {
        while a < end && self.maybe < NEAR {
            let w = *(a as *const usize);
            if in_code(w) {
                self.add(w | MAYBE);
                self.maybe += 1;
            }
            a += 8;
        }
    }
}

/// Walk up from these registers. Runs in a signal handler.
#[cfg(unix)]
unsafe fn walk(pc: usize, sp: usize, mut fp: usize, hi: usize) {
    let mut f = Found { ips: [0; DEEP], n: 0, maybe: 0 };
    f.add(pc);
    if sp % 8 != 0 || sp + 16 > hi || hi - sp > 1 << 30 {
        keep(&f.ips[..1]);
        return;
    }
    let mut from = sp;
    while f.n < DEEP {
        if fp < from || !is_record(fp, hi) {
            // the last frame has nothing above it
            let last = fp >= from && fp % 8 == 0 && fp + 16 <= hi && in_code(*((fp + 8) as *const usize));
            let mut a = from;
            let end = (from + 8 * 512).min(hi - 16);
            while a < end && !is_record(a, hi) {
                a += 8;
            }
            if a >= end {
                if last {
                    f.look(from, fp);
                    f.add(*((fp + 8) as *const usize));
                }
                break;
            }
            fp = a;
        }
        f.look(from, fp);
        f.add(*((fp + 8) as *const usize));
        from = fp + 16;
        fp = *(fp as *const usize);
    }
    keep(&f.ips[..f.n]);
}

#[cfg(unix)]
mod sys {
    use super::*;

    extern "C" fn tick(_sig: i32, _info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
        if !ON.load(Ordering::Relaxed) {
            return;
        }
        unsafe {
            let errno = *errno_at();
            let (pc, sp, fp) = registers(ctx);
            let hi = crate::gc::stack_hi();
            if hi > sp {
                walk(pc, sp, fp, hi);
            } else {
                keep(&[pc]);
            }
            *errno_at() = errno;
        }
    }

    #[cfg(target_os = "macos")]
    unsafe fn errno_at() -> *mut i32 {
        libc::__error()
    }
    #[cfg(target_os = "linux")]
    unsafe fn errno_at() -> *mut i32 {
        libc::__errno_location()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    unsafe fn errno_at() -> *mut i32 {
        extern "C" {
            fn __error() -> *mut i32;
        }
        __error()
    }

    unsafe fn registers(ctx: *mut libc::c_void) -> (usize, usize, usize) {
        let u = ctx as *const libc::ucontext_t;
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let r = &(*u).uc_mcontext.gregs;
            return (r[libc::REG_RIP as usize] as usize, r[libc::REG_RSP as usize] as usize, r[libc::REG_RBP as usize] as usize);
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        {
            let m = &(*u).uc_mcontext;
            return (m.pc as usize, m.sp as usize, m.regs[29] as usize);
        }
        #[cfg(target_os = "macos")]
        {
            let s = &(*(*u).uc_mcontext).__ss;
            #[cfg(target_arch = "aarch64")]
            return (s.__pc as usize, s.__sp as usize, s.__fp as usize);
            #[cfg(target_arch = "x86_64")]
            return (s.__rip as usize, s.__rsp as usize, s.__rbp as usize);
        }
        #[allow(unreachable_code)]
        {
            let _ = u;
            (0, 0, 0)
        }
    }

    extern "C" fn interrupted(_sig: i32) {
        ASKED.store(true, Ordering::SeqCst);
    }

    #[cfg(target_os = "linux")]
    fn code() -> (usize, usize) {
        // the first object is the program itself
        extern "C" fn one(info: *mut libc::dl_phdr_info, _size: usize, out: *mut libc::c_void) -> i32 {
            unsafe {
                let i = &*info;
                let out = &mut *(out as *mut (usize, usize));
                for k in 0..i.dlpi_phnum as usize {
                    let h = &*i.dlpi_phdr.add(k);
                    if h.p_type == libc::PT_LOAD && h.p_flags & libc::PF_X != 0 {
                        let start = i.dlpi_addr as usize + h.p_vaddr as usize;
                        *out = (start, start + h.p_memsz as usize);
                    }
                }
            }
            1
        }
        let mut r = (0usize, 0usize);
        unsafe { libc::dl_iterate_phdr(Some(one), &mut r as *mut _ as *mut libc::c_void) };
        r
    }

    #[cfg(target_os = "macos")]
    fn code() -> (usize, usize) {
        extern "C" {
            fn _dyld_get_image_header(i: u32) -> *const u32;
        }
        // mach_header_64: 8 words of 32 bits, the number of commands is the fifth; then the
        // commands. LC_SEGMENT_64 (0x19): type, size, name[16], address, size in memory
        unsafe {
            let h = _dyld_get_image_header(0);
            let mut c = h.add(8) as *const u8;
            for _ in 0..*h.add(4) {
                let (kind, size) = (*(c as *const u32), *(c as *const u32).add(1));
                if kind == 0x19 && std::slice::from_raw_parts(c.add(8), 7) == b"__TEXT\0" {
                    return (h as usize, h as usize + *(c.add(32) as *const u64) as usize);
                }
                c = c.add(size as usize);
            }
        }
        (0, 0)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn code() -> (usize, usize) {
        (1, usize::MAX)
    }

    pub fn start() -> bool {
        let (lo, hi) = code();
        CODE[0].store(lo, Ordering::Relaxed);
        CODE[1].store(hi, Ordering::Relaxed);
        unsafe {
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = tick as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESTART;
            libc::sigemptyset(&mut a.sa_mask);
            libc::sigaction(libc::SIGPROF, &a, std::ptr::null_mut());
            for s in [libc::SIGINT, libc::SIGTERM] {
                libc::signal(s, interrupted as extern "C" fn(i32) as usize);
            }
            let ms = libc::timeval { tv_sec: 0, tv_usec: 1000 };
            let t = libc::itimerval { it_interval: ms, it_value: ms };
            libc::setitimer(libc::ITIMER_PROF, &t, std::ptr::null_mut()) == 0
        }
    }

    pub fn stop() {
        unsafe {
            let t: libc::itimerval = std::mem::zeroed();
            libc::setitimer(libc::ITIMER_PROF, &t, std::ptr::null_mut());
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod sys {
    use super::*;
    use std::ffi::c_void;

    #[repr(C)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        thread: u32,
        process: u32,
        rest: [u32; 3],
    }

    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, e: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, e: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn SuspendThread(h: *mut c_void) -> u32;
        fn ResumeThread(h: *mut c_void) -> u32;
        fn GetThreadContext(h: *mut c_void, ctx: *mut c_void) -> i32;
        fn QueryThreadCycleTime(h: *mut c_void, cycles: *mut u64) -> i32;
        fn GetCurrentThreadId() -> u32;
        fn GetCurrentProcessId() -> u32;
        fn SetConsoleCtrlHandler(f: extern "system" fn(u32) -> i32, add: i32) -> i32;
        fn Sleep(ms: u32);
    }
    #[link(name = "winmm")]
    extern "system" {
        fn timeBeginPeriod(ms: u32) -> u32;
    }

    extern "system" fn interrupted(_kind: u32) -> i32 {
        ASKED.store(true, Ordering::SeqCst);
        1
    }

    struct Thread {
        id: u32,
        handle: *mut c_void,
        cycles: u64,
    }

    fn refresh(all: &mut Vec<Thread>) {
        let (me, process) = unsafe { (GetCurrentThreadId(), GetCurrentProcessId()) };
        let mut ids = Vec::new();
        unsafe {
            let s = CreateToolhelp32Snapshot(4, 0);
            let mut e = ThreadEntry { size: std::mem::size_of::<ThreadEntry>() as u32, usage: 0, thread: 0, process: 0, rest: [0; 3] };
            let mut more = Thread32First(s, &mut e) != 0;
            while more {
                if e.process == process && e.thread != me {
                    ids.push(e.thread);
                }
                more = Thread32Next(s, &mut e) != 0;
            }
            CloseHandle(s);
        }
        all.retain(|t| {
            let there = ids.contains(&t.id);
            if !there {
                unsafe { CloseHandle(t.handle) };
            }
            there
        });
        for id in ids {
            if !all.iter().any(|t| t.id == id) {
                // suspend, read the registers, ask for information
                let handle = unsafe { OpenThread(0x2 | 0x8 | 0x40, 0, id) };
                if !handle.is_null() {
                    all.push(Thread { id, handle, cycles: 0 });
                }
            }
        }
    }

    unsafe fn sample(t: &mut Thread) {
        let mut now = 0u64;
        QueryThreadCycleTime(t.handle, &mut now);
        // one that waited has used next to nothing
        let ran = now.saturating_sub(t.cycles) > 200_000;
        t.cycles = now;
        if !ran || SuspendThread(t.handle) == u32::MAX {
            return;
        }
        let mut ips = [0usize; DEEP];
        let mut n = 0;
        let mut c = crate::trace::Context::new();
        if GetThreadContext(t.handle, &mut c as *mut _ as *mut c_void) != 0 {
            while n < DEEP {
                ips[n] = c.pc();
                n += 1;
                if !c.up() {
                    break;
                }
            }
        }
        ResumeThread(t.handle);
        if n > 0 {
            keep(&ips[..n]);
        }
    }

    pub fn start() -> bool {
        unsafe {
            SetConsoleCtrlHandler(interrupted, 1);
            timeBeginPeriod(1);
        }
        std::thread::spawn(|| {
            let mut all = Vec::new();
            for i in 0u64.. {
                if !ON.load(Ordering::Relaxed) {
                    return;
                }
                if i % 64 == 0 {
                    refresh(&mut all);
                }
                for t in all.iter_mut() {
                    unsafe { sample(t) };
                }
                unsafe { Sleep(1) };
            }
        });
        true
    }

    pub fn stop() {
        // a sample may just be taken
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(not(any(unix, all(windows, target_arch = "x86_64"))))]
mod sys {
    pub fn start() -> bool {
        false
    }
    pub fn stop() {}
}

/// Called once, before the program's first statement.
pub fn start() {
    let Ok(out) = std::env::var("FIREFLY_PROFILE_OUT") else { return };
    // a program that this one starts is not meant
    std::env::remove_var("FIREFLY_PROFILE_OUT");
    if out.is_empty() || OUT.set(out).is_err() {
        return;
    }
    let buf: Box<[usize]> = vec![0usize; ROOM].into_boxed_slice();
    BUF.store(Box::leak(buf).as_mut_ptr() as usize, Ordering::Relaxed);
    ON.store(true, Ordering::SeqCst);
    if !sys::start() {
        ON.store(false, Ordering::SeqCst);
        eprintln!("note: the profiler does not work on this system");
        return;
    }
    let until = std::env::var("FIREFLY_PROFILE_SECS").ok().and_then(|s| s.parse::<f64>().ok()).map(|s| std::time::Instant::now() + std::time::Duration::from_secs_f64(s.clamp(0.0, 1e6)));
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(20));
        if !ON.load(Ordering::Relaxed) {
            return;
        }
        let time = until.is_some_and(|u| std::time::Instant::now() >= u);
        if ASKED.load(Ordering::Relaxed) || time {
            crate::sys::flush();
            finish();
            std::process::exit(if time { 0 } else { 130 });
        }
    });
}

/// Write what was seen, once.
pub fn finish() {
    if !ON.swap(false, Ordering::SeqCst) {
        return;
    }
    sys::stop();
    let used = USED.load(Ordering::SeqCst).min(ROOM);
    let buf = BUF.load(Ordering::Relaxed) as *const usize;
    // SAFETY: nobody writes any more, except perhaps a thread that was in its handler just now
    let words = unsafe { std::slice::from_raw_parts(buf, used) };
    let mut stacks: std::collections::HashMap<&[usize], usize> = std::collections::HashMap::new();
    let mut i = 0;
    while i < used {
        let n = words[i] & 0xFFFF_FFFF;
        if words[i] >> 62 != 1 || i + 1 + n > used {
            break;
        }
        *stacks.entry(&words[i + 1..i + 1 + n]).or_default() += 1;
        i += 1 + n;
    }
    let mut seen: std::collections::HashMap<usize, Vec<String>> = std::collections::HashMap::new();
    let mut lines: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for (s, count) in stacks {
        let mut frames: Vec<String> = Vec::new();
        for (k, &ip) in s.iter().enumerate() {
            // all but the first are return addresses: the call is just before them
            let at = if k == 0 { ip } else { (ip & !MAYBE) - 1 };
            let names = seen.entry(at).or_insert_with(|| crate::trace::names_at(at));
            let firefly = |f: &String| f.contains(".ffx|") || f.contains("<std>|");
            // only the program's own functions keep frames: so an uncertain one counts when none of
            // them was found yet, and it is one
            if ip & MAYBE != 0 && (frames.iter().any(firefly) || !names.iter().any(firefly)) {
                continue;
            }
            frames.extend(names.iter().cloned());
        }
        // the same frame found both ways
        frames.dedup();
        *lines.entry(frames.join("\t")).or_default() += count;
    }
    let mut text = format!("lost {}\n", LOST.load(Ordering::Relaxed));
    for (l, n) in lines {
        text.push_str(&format!("{n}\t{l}\n"));
    }
    if let Some(p) = OUT.get() {
        let _ = std::fs::write(p, text);
    }
}
