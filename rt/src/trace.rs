//! Runtime stack traces: a fatal runtime error or an uncaught exception prints the Firefly call
//! stack, innermost frame first:
//!
//! ```text
//! runtime error (line 9): index 5 is out of bounds for length 3
//!   at boom (prog.ffx:9)
//!   at main (prog.ffx:17)
//! ```
//!
//! Nothing is recorded while the program runs (zero cost on the hot path); the stack is walked
//! only when an error is about to end the process, or once per exception object at its first
//! `throw` (so an uncaught exception shows where it was thrown, not where it surfaced):
//!
//! * Cranelift code (JIT and `--backend cranelift`) keeps frame pointers. The compiler
//!   registers each function's address range, name and call-site line table (`register_code`,
//!   or `firefly_trace_init` with a table in the executable). The walk starts with the system
//!   unwinder (through the runtime's Rust frames) and continues along the frame-pointer chain.
//! * C-backend executables carry DWARF line tables that map to the `.ffx` sources
//!   (`#line` directives, `-g1`): the standard library's backtrace symbolizer resolves them and
//!   `firefly_trace_names` maps C symbol names back to Firefly names.
//!
//! Each thread walks its own stack, so traces are thread-correct. A runtime error that is caught
//! (`__catch`, used by the HTTP server for 500 responses) jumps away before anything is printed.
//! `FIREFLY_TRACE=0` in the environment turns printing off.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::RwLock;

struct Code {
    start: usize,
    end: usize,
    name: String,
    /// (start offset, end offset, encoded line) of each instruction range, sorted
    lines: Vec<(u32, u32, u32)>,
}

struct Tables {
    code: Vec<Code>,
    files: Vec<String>,
    cnames: Option<HashMap<String, String>>,
}

static TABLES: RwLock<Tables> = RwLock::new(Tables { code: Vec::new(), files: Vec::new(), cnames: None });

#[derive(Clone)]
pub struct Frame {
    pub name: String,
    /// as the compiler knows it: usually the whole path
    pub file: String,
    pub line: u32,
}

#[cfg_attr(target_os = "macos", allow(dead_code))] // `Std` there
enum Captured {
    Frames(Vec<Frame>),
    Std(std::backtrace::Backtrace),
    /// return addresses, named only if the trace is printed
    #[cfg(target_os = "macos")]
    Raw(Vec<usize>),
}

thread_local! {
    /// trace of the most recent exception at its first throw point (see `firefly_trace_throw`)
    static LAST_THROW: RefCell<Option<Captured>> = const { RefCell::new(None) };
}

/// Register one compiled (Cranelift) function: code range, display name, and the encoded
/// source line of each instruction range `(start, end, line)` (offsets from `start`).
pub fn register_code(start: usize, len: usize, name: &str, mut lines: Vec<(u32, u32, u32)>) {
    lines.sort();
    let mut t = TABLES.write().unwrap_or_else(|e| e.into_inner());
    let pos = t.code.partition_point(|c| c.start < start);
    t.code.insert(pos, Code { start, end: start + len, name: name.to_string(), lines });
}

/// Source file names by file id (the high bits of an encoded line).
pub fn register_files(files: Vec<String>) {
    TABLES.write().unwrap_or_else(|e| e.into_inner()).files = files;
}

/// Forget registered code (a JIT module that is about to be freed).
pub fn clear_code() {
    TABLES.write().unwrap_or_else(|e| e.into_inner()).code.clear();
}

fn enabled() -> bool {
    !matches!(std::env::var("FIREFLY_TRACE").as_deref(), Ok("0") | Ok("off"))
}

fn base_name(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

fn file_name(t: &Tables, line: u32) -> String {
    match t.files.get((line >> 20) as usize) {
        Some(f) => f.clone(),
        None => "?".into(),
    }
}

/// The Cranelift function containing `pc` and the source line of that instruction.
fn lookup(t: &Tables, pc: usize) -> Option<Frame> {
    let i = t.code.partition_point(|c| c.start <= pc);
    let c = t.code.get(i.checked_sub(1)?)?;
    if pc >= c.end {
        return None;
    }
    let off = (pc - c.start) as u32;
    let k = c.lines.partition_point(|l| l.0 <= off);
    let line = match k.checked_sub(1).map(|k| c.lines[k]) {
        Some((_, _, l)) => l,
        None => 0,
    };
    if line >> 20 == 1 {
        // the standard library (prelude): its line numbers would not help
        return Some(Frame { name: c.name.clone(), file: "std".into(), line: 0 });
    }
    Some(Frame { name: c.name.clone(), file: file_name(t, line), line: line & 0xF_FFFF })
}

/// Follow the frame-pointer chain from a Firefly frame (`ip` inside it, its frame pointer `fp`):
/// the return addresses that lie in Firefly code, innermost first, and the frame pointer of the last
/// frame found.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn chain(ip: usize, mut fp: usize, is_code: &dyn Fn(usize) -> bool, stack_hi: usize) -> (Vec<usize>, usize) {
    let mut last = fp;
    let mut out = vec![ip];
    let mut misses = 0;
    while out.len() < 100_000 {
        let limit = if stack_hi > fp { stack_hi } else { fp.saturating_add(1 << 24) };
        if fp == 0 || fp % 8 != 0 || fp.saturating_add(16) > limit {
            break;
        }
        let (next, ra) = unsafe { (*(fp as *const usize), *((fp + 8) as *const usize)) };
        if ra > 0 && is_code(ra - 1) {
            out.push(ra);
            last = fp;
            misses = 0;
        } else {
            // a runtime frame between two Firefly frames (e.g. a library call that calls back)
            misses += 1;
            if misses > 8 {
                break;
            }
        }
        if next <= fp {
            break;
        }
        fp = next;
    }
    (out, last)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use walk::Context;

#[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[cfg_attr(target_os = "macos", allow(dead_code))] // the system unwinder there
mod walk {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct UnwindContext {
        _p: [u8; 0],
    }
    type Callback = extern "C" fn(*mut UnwindContext, *mut c_void) -> i32;
    extern "C" {
        fn _Unwind_Backtrace(cb: Callback, arg: *mut c_void) -> i32;
        fn _Unwind_GetIP(ctx: *mut UnwindContext) -> usize;
        fn _Unwind_GetGR(ctx: *mut UnwindContext, reg: i32) -> usize;
    }
    #[cfg(target_arch = "x86_64")]
    const FP_REG: i32 = 6;
    #[cfg(target_arch = "aarch64")]
    const FP_REG: i32 = 29;

    #[cfg(not(target_os = "macos"))]
    struct State<'a> {
        is_code: &'a dyn Fn(usize) -> bool,
        found: Option<(usize, usize)>,
        n: usize,
    }

    #[cfg(not(target_os = "macos"))]
    extern "C" fn cb(ctx: *mut UnwindContext, arg: *mut c_void) -> i32 {
        let st = unsafe { &mut *(arg as *mut State) };
        st.n += 1;
        let ip = unsafe { _Unwind_GetIP(ctx) };
        if ip > 0 && (st.is_code)(ip - 1) {
            st.found = Some((ip, unsafe { _Unwind_GetGR(ctx, FP_REG) }));
            return 5; // _URC_END_OF_STACK: stop here
        }
        if st.n > 256 {
            return 5;
        }
        0
    }

    /// The frame pointer of the calling function.
    #[cfg(target_os = "macos")]
    #[inline(always)]
    pub fn frame_pointer() -> usize {
        let fp: usize;
        unsafe {
            #[cfg(target_arch = "aarch64")]
            std::arch::asm!("mov {}, x29", out(reg) fp, options(nomem, nostack, preserves_flags));
            #[cfg(target_arch = "x86_64")]
            std::arch::asm!("mov {}, rbp", out(reg) fp, options(nomem, nostack, preserves_flags));
        }
        fp
    }

    /// macOS: the runtime has no unwind tables there (it is built with `panic = "abort"`), but all
    /// code keeps frame pointers, so follow them through the runtime's frames too.
    #[cfg(target_os = "macos")]
    pub fn frames(is_code: &dyn Fn(usize) -> bool, stack_hi: usize) -> Vec<usize> {
        let mut fp = frame_pointer();
        for _ in 0..256 {
            if fp == 0 || fp % 8 != 0 || fp + 16 > stack_hi {
                break;
            }
            let (next, ra) = unsafe { (*(fp as *const usize), *((fp + 8) as *const usize)) };
            if ra > 0 && is_code(ra - 1) {
                return super::chain(ra, next, is_code, stack_hi).0;
            }
            if next <= fp {
                break;
            }
            fp = next;
        }
        vec![]
    }

    /// End the stack `depth` frames up by clearing a return address, so that a full unwind stops
    /// there. Only for a process that will not return through these frames. False if the frame
    /// layout is not the expected one (nothing is changed then).
    pub fn cut_stack(depth: usize) -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            extern "C" {
                fn _Unwind_GetCFA(ctx: *mut UnwindContext) -> usize;
            }
            struct Cut {
                left: usize,
                ok: bool,
            }
            extern "C" fn cut(ctx: *mut UnwindContext, arg: *mut c_void) -> i32 {
                let c = unsafe { &mut *(arg as *mut Cut) };
                if c.left > 0 {
                    c.left -= 1;
                    return 0;
                }
                unsafe {
                    let (ip, slot) = (_Unwind_GetIP(ctx), (_Unwind_GetCFA(ctx) - 8) as *mut usize);
                    if ip != 0 && *slot == ip {
                        *slot = 0;
                        c.ok = true;
                    }
                }
                5
            }
            let mut c = Cut { left: depth, ok: false };
            unsafe { _Unwind_Backtrace(cut, &mut c as *mut Cut as *mut c_void) };
            // the end was reached first: the stack is short enough as it is
            c.ok || c.left > 0
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = depth;
            false
        }
    }

    /// Return addresses of the Firefly (Cranelift) frames on this thread's stack, innermost
    /// first: unwind through the runtime's frames to the first Firefly frame, then follow the
    /// frame-pointer chain.
    #[cfg(not(target_os = "macos"))]
    pub fn frames(is_code: &dyn Fn(usize) -> bool, stack_hi: usize) -> Vec<usize> {
        let mut st = State { is_code, found: None, n: 0 };
        unsafe { _Unwind_Backtrace(cb, &mut st as *mut State as *mut c_void) };
        let Some((ip, fp)) = st.found else { return vec![] };
        super::chain(ip, fp, is_code, stack_hi).0
    }
}

/// Windows: the runtime's own frames carry unwind tables; Cranelift code does not, but keeps
/// frame pointers. So unwind to the first Firefly frame and follow the chain from there.
#[cfg(all(windows, target_arch = "x86_64"))]
mod walk {
    use std::ffi::c_void;

    extern "system" {
        fn RtlCaptureContext(ctx: *mut Context);
        fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *mut c_void;
        fn RtlVirtualUnwind(kind: u32, base: u64, pc: u64, entry: *mut c_void, ctx: *mut Context, data: *mut *mut c_void, frame: *mut u64, pointers: *mut c_void) -> *mut c_void;
    }

    /// The system's CONTEXT record (x86-64): 1232 bytes, only a few registers are used here.
    #[repr(C, align(16))]
    #[derive(Clone, Copy)]
    pub struct Context([u64; 154]);

    impl Context {
        /// Asks for the integer and control registers.
        pub fn new() -> Self {
            let mut c = Context([0; 154]);
            c.0[0x30 / 8] = 0x10_0003;
            c
        }
        const RSP: usize = 0x98 / 8;
        const RBP: usize = 0xA0 / 8;
        const RIP: usize = 0xF8 / 8;
        pub fn pc(&self) -> usize {
            self.0[Self::RIP] as usize
        }
        fn fp(&self) -> usize {
            self.0[Self::RBP] as usize
        }
        /// Go to the calling frame; false at the end of the stack.
        pub unsafe fn up(&mut self) -> bool {
            let mut base = 0u64;
            let pc = self.0[Self::RIP];
            let entry = RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut());
            if entry.is_null() {
                // a function without a table: it has not moved the stack pointer
                self.0[Self::RIP] = *(self.0[Self::RSP] as *const u64);
                self.0[Self::RSP] += 8;
            } else {
                let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
                RtlVirtualUnwind(0, base, pc, entry, self, &mut data, &mut frame, std::ptr::null_mut());
            }
            self.0[Self::RIP] != 0
        }
    }

    /// End the stack `depth` frames above the fault by clearing a return address, so that a full
    /// unwind stops there. Only for a process that will not return through these frames.
    pub unsafe fn cut_stack(at: *mut c_void, depth: usize) {
        let mut c = *(at as *const Context);
        for _ in 0..depth {
            if !c.up() {
                return;
            }
        }
        let slot = (c.0[Context::RSP] - 8) as *mut u64;
        if *slot == c.0[Context::RIP] {
            *slot = 0;
        }
    }

    /// Program counter and frame pointer of a CONTEXT record.
    pub unsafe fn registers(at: *mut c_void) -> (usize, usize) {
        let c = &*(at as *const Context);
        (c.pc(), c.fp())
    }

    /// The registers `firefly_catch_enter` saved at `sp`, as they were in its caller.
    unsafe fn catch_frame(sp: usize) -> Context {
        // xmm6-15 (168 bytes with padding), then r15 r14 r13 r12 rsi rdi rbx rbp, the return address
        const SLOTS: [usize; 8] = [0xF0, 0xE8, 0xE0, 0xD8, 0xA8, 0xB0, 0x90, 0xA0];
        let at = |k: usize| *((sp + 168 + 8 * k) as *const u64);
        let mut c = Context([0; 154]);
        for (k, off) in SLOTS.iter().enumerate() {
            c.0[off / 8] = at(k);
        }
        c.0[Context::RIP] = at(8);
        c.0[Context::RSP] = (sp + 168 + 8 * 9) as u64;
        c
    }

    /// Go up to the first Firefly frame, then along the frame pointers.
    unsafe fn walk_up(mut c: Context, is_code: &dyn Fn(usize) -> bool, stack_hi: usize, out: &mut Vec<usize>) -> usize {
        for _ in 0..256 {
            if c.pc() > 0 && is_code(c.pc() - 1) {
                let (ips, last) = super::chain(c.pc(), c.fp(), is_code, stack_hi);
                out.extend(ips);
                return last;
            }
            if !c.up() {
                break;
            }
        }
        c.0[Context::RSP] as usize
    }

    /// Return addresses of the Firefly frames on this thread's stack, innermost first. Code called
    /// through a catch frame is separated from its caller by runtime frames that do not keep the
    /// frame-pointer chain, so the walk starts again at each catch frame.
    pub fn frames(is_code: &dyn Fn(usize) -> bool, stack_hi: usize) -> Vec<usize> {
        let mut out = vec![];
        unsafe {
            let mut c = Context([0; 154]);
            RtlCaptureContext(&mut c);
            let mut last = walk_up(c, is_code, stack_hi, &mut out);
            for sp in crate::recover::catch_frames().into_iter().rev() {
                if sp > last {
                    last = walk_up(catch_frame(sp), is_code, stack_hi, &mut out);
                }
            }
        }
        out
    }
}

#[cfg(not(any(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")), all(windows, target_arch = "x86_64"))))]
mod walk {
    pub fn frames(_is_code: &dyn Fn(usize) -> bool, _stack_hi: usize) -> Vec<usize> {
        vec![]
    }
    #[allow(dead_code)]
    pub fn cut_stack(_depth: usize) -> bool {
        false
    }
}

fn capture() -> Captured {
    let t = TABLES.read().unwrap_or_else(|e| e.into_inner());
    if t.code.is_empty() {
        drop(t);
        #[cfg(target_os = "macos")]
        return Captured::Raw(chain(0, walk::frame_pointer(), &|_| true, crate::gc::stack_hi()).0);
        #[cfg(not(target_os = "macos"))]
        return Captured::Std(std::backtrace::Backtrace::force_capture());
    }
    let is_code = |pc: usize| {
        let i = t.code.partition_point(|c| c.start <= pc);
        i > 0 && pc < t.code[i - 1].end
    };
    let ips = walk::frames(&is_code, crate::gc::stack_hi());
    Captured::Frames(ips.iter().filter_map(|&ip| lookup(&t, ip - 1)).collect())
}

/// Frames of a backtrace taken by the standard library (C backend): keep those whose source
/// is a `.ffx` file, innermost first.
fn std_frames(bt: &std::backtrace::Backtrace) -> Vec<Frame> {
    frames_in(&format!("{bt}"))
}

/// The Firefly frames in the text of a backtrace.
fn frames_in(text: &str) -> Vec<Frame> {
    let t = TABLES.read().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    let mut name: Option<String> = None;
    for l in text.lines() {
        let s = l.trim();
        // C symbols start with an underscore on macOS
        #[cfg(target_os = "macos")]
        let s = s.strip_prefix('_').unwrap_or(s);
        if let Some(loc) = s.strip_prefix("at ") {
            let Some(n) = name.take() else { continue };
            // path:line[:col]
            let mut parts = loc.rsplitn(3, ':').collect::<Vec<_>>();
            parts.reverse();
            let (path, line) = match parts.as_slice() {
                [p, l, c] if c.chars().all(|x| x.is_ascii_digit()) && l.chars().all(|x| x.is_ascii_digit()) => (p.to_string(), *l),
                [p, l, c] if c.chars().all(|x| x.is_ascii_digit()) => (format!("{p}:{l}"), *c),
                [p, l] => (p.to_string(), *l),
                _ => continue,
            };
            let std_lib = path == "<std>" || path.ends_with("/<std>") || path.ends_with("\\<std>");
            if !(path.ends_with(".ffx") || path.ends_with(".firefly")) && !std_lib {
                continue;
            }
            let shown = match t.cnames.as_ref().and_then(|m| m.get(&n)) {
                Some(x) => x.clone(),
                None if n == "firefly_user_main" => "main".into(),
                None => n.strip_prefix("fn_").unwrap_or(&n).to_string(),
            };
            if std_lib {
                out.push(Frame { name: shown, file: "std".into(), line: 0 });
            } else {
                out.push(Frame { name: shown, file: path, line: line.parse().unwrap_or(0) });
            }
        } else if !s.is_empty() {
            let s = match s.split_once(": ") {
                Some((i, rest)) if i.chars().all(|c| c.is_ascii_digit()) => rest,
                _ => s,
            };
            name = Some(s.to_string());
        }
    }
    out
}

fn frames_of(c: &Captured) -> Vec<Frame> {
    match c {
        Captured::Frames(f) => f.clone(),
        Captured::Std(bt) => std_frames(bt),
        #[cfg(target_os = "macos")]
        Captured::Raw(ips) => symbolized(ips),
    }
}

/// The current thread's Firefly call stack, innermost first (empty without trace info).
pub fn current() -> Vec<Frame> {
    frames_of(&capture())
}

fn print_frames(fs: &[Frame], cut: bool) {
    let show = |f: &Frame| {
        if f.line > 0 {
            eprintln!("  at {} ({}:{})", f.name, base_name(&f.file), f.line);
        } else {
            eprintln!("  at {} ({})", f.name, base_name(&f.file));
        }
    };
    // runs of the same frame (recursion) are folded
    let mut lines = 0;
    let mut i = 0;
    while i < fs.len() {
        let mut j = i + 1;
        while j < fs.len() && fs[j].name == fs[i].name && fs[j].line == fs[i].line && fs[j].file == fs[i].file {
            j += 1;
        }
        if lines >= 60 {
            eprintln!("  ... {} more frames", fs.len() - i);
            return;
        }
        show(&fs[i]);
        lines += 1;
        if j - i > 2 {
            show(&fs[i]);
            if cut && j == fs.len() {
                eprintln!("  ... the same frame many more times");
            } else {
                eprintln!("  ... the same frame {} more times", j - i - 2);
            }
            lines += 2;
        } else if j - i == 2 {
            show(&fs[i]);
            lines += 1;
        }
        i = j;
    }
}

/// Print the current call stack to stderr (after a fatal error's message).
pub fn print_current() {
    if enabled() {
        print_frames(&current(), false);
    }
}

/// The Firefly (Cranelift) frames from known registers on, innermost first.
#[cfg(any(windows, target_os = "macos", all(target_os = "linux", target_arch = "aarch64")))]
fn frames_from(pc: usize, fp: usize) -> Vec<Frame> {
    let t = TABLES.read().unwrap_or_else(|e| e.into_inner());
    let is_code = |pc: usize| {
        let i = t.code.partition_point(|c| c.start <= pc);
        i > 0 && pc < t.code[i - 1].end
    };
    // `pc` is the instruction itself, not a return address behind it
    let ips = chain(pc + 1, fp, &is_code, crate::gc::stack_hi()).0;
    ips.iter().filter_map(|&ip| lookup(&t, ip - 1)).collect()
}

#[cfg(any(unix, windows))]
fn have_jit_code() -> bool {
    !TABLES.read().unwrap_or_else(|e| e.into_inner()).code.is_empty()
}

/// Print the innermost frames after a memory fault (`fault.rs`). The process is about to end.
/// After runaway recursion the stack holds millions of frames, too many for the standard
/// library's backtrace, so the stack is first cut off a little way up. `at`: the program counter
/// and frame pointer of the fault, on systems that cannot unwind out of the handler.
#[cfg(unix)]
pub(crate) fn print_after_fault(at: Option<(usize, usize)>) {
    if !enabled() {
        return;
    }
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64")))]
    if let Some((pc, fp)) = at {
        let fs = if have_jit_code() {
            frames_from(pc, fp)
        } else {
            let mut ips = chain(pc + 1, fp, &|_| true, fp.saturating_add(1 << 16)).0;
            ips.truncate(64);
            symbolized(&ips)
        };
        print_frames(&fs, true);
        return;
    }
    let _ = at;
    if have_jit_code() || walk::cut_stack(64) {
        print_frames(&current(), true);
    }
}

/// C backend, `print_after_fault` from known registers: the Firefly frames at these return addresses. The debug information next to
/// the program names the source lines.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64")))]
fn symbolized(ips: &[usize]) -> Vec<Frame> {
    use std::fmt::Write;
    // the same text the standard library's backtrace prints, for `std_frames`
    let mut text = String::new();
    for ip in ips.iter().filter(|&&ip| ip > 0) {
        backtrace::resolve((ip - 1) as *mut std::ffi::c_void, |s| {
            let _ = writeln!(text, "{:#}", s.name().unwrap_or(backtrace::SymbolName::new(b"?")));
            if let (Some(f), Some(l)) = (s.filename(), s.lineno()) {
                let _ = writeln!(text, "  at {}:{l}", f.display());
            }
        });
    }
    frames_in(&text)
}

/// `print_after_fault` for Windows, from the CONTEXT record of the exception.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn print_after_overflow(at: *mut std::ffi::c_void) {
    if !enabled() {
        return;
    }
    if have_jit_code() {
        let (pc, fp) = unsafe { walk::registers(at) };
        print_frames(&frames_from(pc, fp), true);
    } else {
        unsafe { walk::cut_stack(at, 64) };
        print_frames(&current(), true);
    }
}

/// Print the trace recorded when the current exception was first thrown, or the current stack.
pub fn print_uncaught() {
    if !enabled() {
        return;
    }
    match LAST_THROW.with(|t| t.borrow_mut().take()) {
        Some(c) => print_frames(&frames_of(&c), false),
        None => print_current(),
    }
}

/// The frames of the error caught last, for the test runner.
pub(crate) fn take_text() -> String {
    let Some(c) = LAST_THROW.with(|t| t.borrow_mut().take()) else { return String::new() };
    frames_of(&c).iter().map(|f| format!("{} ({}:{})\n", f.name, f.file, f.line)).collect()
}

/// The functions at an address of the program's code, innermost (inlined) first, each as
/// `name|file|line`. The runtime's own have no file.
pub(crate) fn names_at(ip: usize) -> Vec<String> {
    let mut out = Vec::new();
    let t = TABLES.read().unwrap_or_else(|e| e.into_inner());
    backtrace::resolve(ip as *mut std::ffi::c_void, |s| {
        let Some(name) = s.name().map(|n| format!("{n:#}")) else { return };
        #[cfg(target_os = "macos")]
        let name = name.strip_prefix('_').map(String::from).unwrap_or(name);
        let file = s.filename().map(|f| f.display().to_string()).unwrap_or_default();
        let own = file.ends_with(".ffx") || file.ends_with("<std>");
        let shown = match t.cnames.as_ref().and_then(|m| m.get(&name)) {
            Some(x) => x.clone(),
            None if name == "firefly_user_main" => "main".into(),
            None if own => name.strip_prefix("fn_").unwrap_or(&name).to_string(),
            None => name,
        };
        let clean = |s: &str| s.replace(['|', '\t', '\n'], " ");
        let file = if own { clean(&file) } else { String::new() };
        out.push(format!("{}|{file}|{}", clean(&shown), if own { s.lineno().unwrap_or(0) } else { 0 }));
    });
    if out.is_empty() {
        out.push("?||0".into());
    }
    out
}

/// Remember the current stack as the place an error came from.
pub(crate) fn remember() {
    if enabled() {
        let c = capture();
        LAST_THROW.with(|t| *t.borrow_mut() = Some(c));
    }
}

crate::rt_functions! { table_trace;
    // Called once per exception object, where it is first thrown in user code.
    fn firefly_trace_throw() {
        remember();
    }
    // Print `uncaught Type: message` with the trace of its throw point, and exit (status 1).
    fn firefly_panic_uncaught(msg: i64, line: i64) {
        let text = crate::text::text(msg);
        crate::recover::unwind_exception(&text, line);
        crate::sys::flush();
        eprintln!("panic (line {}): {}", line & 0xFFFFF, text);
        print_uncaught();
        crate::sys::run_exit_hook();
        std::process::exit(1);
    }
    // Cranelift executables: register the trace table emitted by the compiler (see codegen.rs).
    // Layout (8-byte words): nfuncs, files (char*[]), nfiles, then per function:
    // address, size, name (char*), line table (u32 triples), number of triples.
    fn firefly_trace_init(tab: i64) {
        if tab == 0 {
            return;
        }
        unsafe {
            let w = tab as *const i64;
            let nf = *w as usize;
            let files = *w.add(1) as *const *const std::os::raw::c_char;
            let nfiles = *w.add(2) as usize;
            let cstr = |p: *const std::os::raw::c_char| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            register_files((0..nfiles).map(|i| cstr(*files.add(i))).collect());
            for k in 0..nf {
                let e = w.add(3 + 5 * k);
                let (addr, size, name, lt, nl) = (*e as usize, *e.add(1) as usize, *e.add(2) as *const std::os::raw::c_char, *e.add(3) as *const u32, *e.add(4) as usize);
                let lines = (0..nl).map(|i| (*lt.add(3 * i), *lt.add(3 * i + 1), *lt.add(3 * i + 2))).collect();
                register_code(addr, size, &cstr(name), lines);
            }
        }
    }
    // C executables: pairs of (C symbol, Firefly name) strings, `n` pairs.
    fn firefly_trace_names(tab: i64, n: i64) {
        let mut m = HashMap::new();
        unsafe {
            let p = tab as *const *const std::os::raw::c_char;
            for i in 0..n.max(0) as usize {
                let c = std::ffi::CStr::from_ptr(*p.add(2 * i)).to_string_lossy().into_owned();
                let f = std::ffi::CStr::from_ptr(*p.add(2 * i + 1)).to_string_lossy().into_owned();
                m.insert(c, f);
            }
        }
        TABLES.write().unwrap_or_else(|e| e.into_inner()).cnames = Some(m);
    }
}
