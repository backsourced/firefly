//! Recoverable panics: `__catch(f)` runs a closure and returns true if it panicked (a
//! `panic(...)`, a failed bounds check, division by zero, ...) instead of ending the process.
//! The HTTP server uses it to turn a failing handler into a 500 response, and a `try` that can
//! catch runtime errors runs its body this way (see src/faults.rs in the compiler).
//!
//! Mechanism: a tiny assembly routine saves the callee-saved registers on its own stack frame,
//! records the stack pointer, and calls the closure. A panic inside jumps straight back to that
//! frame (restoring the registers from it), abandoning the frames in between. Firefly frames hold
//! nothing that needs cleanup; Rust runtime frames between a panic and the catch only ever leak
//! memory (they never hold locks when they report a runtime error). The collector simply sees a
//! shorter stack afterwards.
//!
//! Supported on x86-64 (Linux, macOS, BSD, Windows) and AArch64 (Linux/macOS). Elsewhere
//! `__catch` runs the closure without protection (a panic still ends the process).

use crate::text::mk_string;
use std::cell::RefCell;

thread_local! {
    /// Stack pointers of the active catch frames on this thread (innermost last).
    static FRAMES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// the last caught error: message and encoded source line (0 = unknown)
    static MESSAGE: RefCell<(String, i64)> = const { RefCell::new((String::new(), 0)) };
}

#[cfg(all(target_arch = "x86_64", not(windows), not(target_os = "macos")))]
std::arch::global_asm!(
    ".text",
    ".globl firefly_catch_enter",
    ".p2align 4",
    "firefly_catch_enter:",
    // rdi = trampoline, rsi = argument, rdx = where to store the stack pointer
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "sub rsp, 8",
    "mov [rdx], rsp",
    "mov rax, rdi",
    "mov rdi, rsi",
    "call rax",
    "xor eax, eax",
    "jmp 2f",
    ".globl firefly_catch_resume",
    "firefly_catch_resume:",
    // rdi = saved stack pointer
    "mov rsp, rdi",
    "mov eax, 1",
    "2:",
    "add rsp, 8",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
);

// Windows: rdi, rsi and xmm6-xmm15 are callee-saved too, and arguments come in rcx, rdx, r8.
#[cfg(all(target_arch = "x86_64", windows))]
std::arch::global_asm!(
    ".text",
    ".globl firefly_catch_enter",
    ".p2align 4",
    "firefly_catch_enter:",
    "push rbp",
    "push rbx",
    "push rdi",
    "push rsi",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "sub rsp, 168",
    "movups [rsp + 0], xmm6",
    "movups [rsp + 16], xmm7",
    "movups [rsp + 32], xmm8",
    "movups [rsp + 48], xmm9",
    "movups [rsp + 64], xmm10",
    "movups [rsp + 80], xmm11",
    "movups [rsp + 96], xmm12",
    "movups [rsp + 112], xmm13",
    "movups [rsp + 128], xmm14",
    "movups [rsp + 144], xmm15",
    "mov [r8], rsp",
    "mov rax, rcx",
    "mov rcx, rdx",
    "sub rsp, 32",
    "call rax",
    "add rsp, 32",
    "xor eax, eax",
    "jmp 2f",
    ".globl firefly_catch_resume",
    "firefly_catch_resume:",
    "mov rsp, rcx",
    "mov eax, 1",
    "2:",
    "movups xmm6, [rsp + 0]",
    "movups xmm7, [rsp + 16]",
    "movups xmm8, [rsp + 32]",
    "movups xmm9, [rsp + 48]",
    "movups xmm10, [rsp + 64]",
    "movups xmm11, [rsp + 80]",
    "movups xmm12, [rsp + 96]",
    "movups xmm13, [rsp + 112]",
    "movups xmm14, [rsp + 128]",
    "movups xmm15, [rsp + 144]",
    "add rsp, 168",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rsi",
    "pop rdi",
    "pop rbx",
    "pop rbp",
    "ret",
);

#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
std::arch::global_asm!(
    ".text",
    ".globl _firefly_catch_enter",
    ".p2align 4",
    "_firefly_catch_enter:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "sub rsp, 8",
    "mov [rdx], rsp",
    "mov rax, rdi",
    "mov rdi, rsi",
    "call rax",
    "xor eax, eax",
    "jmp 2f",
    ".globl _firefly_catch_resume",
    "_firefly_catch_resume:",
    "mov rsp, rdi",
    "mov eax, 1",
    "2:",
    "add rsp, 8",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
);

#[cfg(all(target_arch = "aarch64", not(windows)))]
std::arch::global_asm!(
    ".text",
    #[cfg(target_os = "macos")]
    ".globl _firefly_catch_enter",
    #[cfg(target_os = "macos")]
    "_firefly_catch_enter:",
    #[cfg(not(target_os = "macos"))]
    ".globl firefly_catch_enter",
    #[cfg(not(target_os = "macos"))]
    "firefly_catch_enter:",
    // x0 = trampoline, x1 = argument, x2 = where to store the stack pointer
    "stp x29, x30, [sp, #-160]!",
    "mov x29, sp",
    "stp x19, x20, [sp, #16]",
    "stp x21, x22, [sp, #32]",
    "stp x23, x24, [sp, #48]",
    "stp x25, x26, [sp, #64]",
    "stp x27, x28, [sp, #80]",
    "stp d8, d9, [sp, #96]",
    "stp d10, d11, [sp, #112]",
    "stp d12, d13, [sp, #128]",
    "stp d14, d15, [sp, #144]",
    "mov x9, sp",
    "str x9, [x2]",
    "mov x9, x0",
    "mov x0, x1",
    "blr x9",
    "mov x0, #0",
    "b 2f",
    #[cfg(target_os = "macos")]
    ".globl _firefly_catch_resume",
    #[cfg(target_os = "macos")]
    "_firefly_catch_resume:",
    #[cfg(not(target_os = "macos"))]
    ".globl firefly_catch_resume",
    #[cfg(not(target_os = "macos"))]
    "firefly_catch_resume:",
    "mov sp, x0",
    "mov x0, #1",
    "2:",
    "ldp x19, x20, [sp, #16]",
    "ldp x21, x22, [sp, #32]",
    "ldp x23, x24, [sp, #48]",
    "ldp x25, x26, [sp, #64]",
    "ldp x27, x28, [sp, #80]",
    "ldp d8, d9, [sp, #96]",
    "ldp d10, d11, [sp, #112]",
    "ldp d12, d13, [sp, #128]",
    "ldp d14, d15, [sp, #144]",
    "ldp x29, x30, [sp], #160",
    "ret",
);

#[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", not(windows))))]
pub(crate) mod imp {
    extern "C" {
        pub fn firefly_catch_enter(tramp: extern "C" fn(usize), arg: usize, sp_out: *mut usize) -> i64;
        pub fn firefly_catch_resume(sp: usize) -> !;
    }
    pub const SUPPORTED: bool = true;
}

#[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", not(windows)))))]
pub(crate) mod imp {
    pub unsafe fn firefly_catch_enter(tramp: extern "C" fn(usize), arg: usize, _sp_out: *mut usize) -> i64 {
        tramp(arg);
        0
    }
    pub unsafe fn firefly_catch_resume(_sp: usize) -> ! {
        unreachable!()
    }
    pub const SUPPORTED: bool = false;
}

/// The active catch frames, outermost first: each has the registers saved by
/// `firefly_catch_enter`, for the stack walk in trace.rs.
#[cfg(windows)]
pub(crate) fn catch_frames() -> Vec<usize> {
    FRAMES.with(|f| f.borrow().clone())
}

/// Exchange this thread's catch frames and last caught error with those of a light task.
pub(crate) fn swap_state(frames: &mut Vec<usize>, message: &mut (String, i64)) {
    FRAMES.with(|f| std::mem::swap(&mut *f.borrow_mut(), frames));
    MESSAGE.with(|m| std::mem::swap(&mut *m.borrow_mut(), message));
}

struct Call {
    closure: i64,
    sp: usize,
}

extern "C" fn trampoline(arg: usize) {
    let call = unsafe { &*(arg as *const Call) };
    FRAMES.with(|f| f.borrow_mut().push(call.sp));
    // SAFETY: a closure is [fnptr, captures...]; fnptr takes the closure as first argument.
    let f: extern "C" fn(i64) = unsafe { std::mem::transmute(*(call.closure as *const usize)) };
    f(call.closure);
    FRAMES.with(|f| f.borrow_mut().pop());
}

/// Called by the runtime's error paths: if a catch frame is active on this thread, record the
/// message and jump back to it (never returns). Otherwise returns and the caller exits.
pub fn unwind(msg: &str, line: i64) {
    jump(msg, line, false)
}

/// The same for an exception object (kept by `firefly_keep_exception`).
pub fn unwind_exception(msg: &str, line: i64) {
    jump(msg, line, true)
}

fn jump(msg: &str, line: i64, exception: bool) {
    if !imp::SUPPORTED || msg.starts_with("deadlock") || msg == "out of memory" {
        return;
    }
    let Some(sp) = FRAMES.with(|f| f.borrow().last().copied()) else { return };
    if !exception {
        crate::thread::set_exception(0);
    }
    MESSAGE.with(|m| *m.borrow_mut() = (msg.to_string(), line));
    crate::trace::remember(); // may walk the stack through this catch frame
    FRAMES.with(|f| f.borrow_mut().pop());
    // threads run in parallel: never jump away while marked as being in a safe region
    crate::thread::before_unwind();
    unsafe { imp::firefly_catch_resume(sp) }
}

crate::rt_functions! { table_recover;
    // Run the closure; returns 1 if it panicked (message in `__panic_message()`), else 0.
    fn firefly_catch(closure: i64) -> i64 {
        if closure == 0 {
            return 0;
        }
        let depth = FRAMES.with(|f| f.borrow().len());
        let mut call = Call { closure, sp: 0 };
        let p = std::ptr::addr_of_mut!(call);
        // SAFETY: `call` outlives the call below, also when it is left by a jump.
        let r = unsafe { imp::firefly_catch_enter(trampoline, p as usize, std::ptr::addr_of_mut!((*p).sp)) };
        // keep the closure visible to the collector until here
        std::hint::black_box(closure);
        FRAMES.with(|f| f.borrow_mut().truncate(depth));
        r
    }
    // the exception that is about to be raised with `firefly_panic_uncaught`
    fn firefly_keep_exception(e: i64) {
        crate::thread::set_exception(e as usize);
    }
    // the exception that was caught, or 0 for any other runtime error
    fn firefly_take_exception(_type: i64) -> i64 {
        crate::thread::set_exception(0) as i64
    }
    fn firefly_panic_message() -> i64 {
        MESSAGE.with(|m| {
            let m = m.borrow();
            mk_string(&if m.1 > 0 && (m.1 >> 20) != 1 { format!("{} (line {})", m.0, m.1 & 0xFFFFF) } else { m.0.clone() })
        })
    }
    fn firefly_fault_message() -> i64 {
        MESSAGE.with(|m| mk_string(&m.borrow().0))
    }
    // 0 for an error in the standard library: its line numbers would not help
    fn firefly_fault_line() -> i64 {
        MESSAGE.with(|m| if m.borrow().1 >> 20 == 1 { 0 } else { m.borrow().1 })
    }
    // Raise a caught error again.
    fn firefly_refault(msg: i64, line: i64) {
        let msg = crate::text::text(msg).into_owned();
        crate::sys::raise(line, &msg, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn fails(_c: i64) {
        crate::sys::rt_error(0, "boom");
    }
    extern "C" fn fine(_c: i64) {}
    extern "C" fn nested(_c: i64) {
        // an inner catch handles its own panic; the outer one then sees a normal return
        let inner = Box::new(fails as usize);
        let r = firefly_catch(&*inner as *const usize as i64);
        assert_eq!(r, 1);
    }

    fn run(f: extern "C" fn(i64)) -> i64 {
        // a closure is [fnptr, captures...]
        let clo = Box::new(f as usize);
        firefly_catch(&*clo as *const usize as i64)
    }

    #[test]
    fn catches_runtime_errors() {
        if !imp::SUPPORTED {
            return;
        }
        assert_eq!(run(fine), 0);
        assert_eq!(run(fails), 1);
        assert_eq!(MESSAGE.with(|m| m.borrow().0.clone()), "boom");
        assert_eq!(run(nested), 0);
        assert_eq!(run(fails), 1);
        // all frames are gone again: an error now would end the process
        assert_eq!(FRAMES.with(|f| f.borrow().len()), 0);
    }
}
