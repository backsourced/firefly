//! Memory faults (SIGSEGV / SIGBUS) become readable errors.
//!
//! The common one is running out of stack through runaway recursion:
//!
//! ```text
//! runtime error: stack overflow: the program called functions too deeply (is a recursive function missing its stopping case?)
//!   at count (prog.ffx:2)
//! ```
//!
//! Any other fault means memory was used wrongly: `unsafe` code, a C library, or data shared
//! between threads without a `Mutex`. It is reported and then left to the default action, so the
//! exit status and core dump stay what the operating system and debuggers expect.
//!
//! Every Firefly thread gets its own alternate signal stack, because a handler cannot run on the
//! stack that has just run out. The handler does things a signal handler normally should not
//! (allocating, taking locks) to print the trace. The process is ending anyway; the essential
//! message is written first with a plain `write`, and an alarm ends the process if the rest hangs.
//! On Windows a vectored exception handler does the same for stack overflow only, on the part of the
//! stack the system keeps back for it; other faults show the system's own message.

#[cfg(unix)]
mod imp {
    use std::cell::Cell;
    use std::sync::Once;

    const ALT_STACK: usize = 256 << 10;
    /// How far from the computed end of the stack a fault still counts as an overflow.
    const NEAR: usize = 1 << 20;

    thread_local! {
        /// Approximate lowest address of this thread's stack (0 = not a Firefly thread).
        static STACK_LO: Cell<usize> = const { Cell::new(0) };
    }
    static INSTALL: Once = Once::new();

    /// Owns this thread's alternate signal stack.
    pub struct Protected(*mut libc::c_void);

    impl Drop for Protected {
        fn drop(&mut self) {
            STACK_LO.with(|s| s.set(0));
            unsafe {
                let mut off: libc::stack_t = std::mem::zeroed();
                off.ss_flags = libc::SS_DISABLE;
                off.ss_size = ALT_STACK; // macOS checks the size even when disabling
                libc::sigaltstack(&off, std::ptr::null_mut());
                libc::munmap(self.0, ALT_STACK);
            }
        }
    }

    pub fn protect(stack_hi: usize, stack_size: usize) -> Option<Protected> {
        unsafe {
            let p = libc::mmap(std::ptr::null_mut(), ALT_STACK, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
            if p == libc::MAP_FAILED {
                return None;
            }
            let mut st: libc::stack_t = std::mem::zeroed();
            st.ss_sp = p;
            st.ss_size = ALT_STACK;
            if libc::sigaltstack(&st, std::ptr::null_mut()) != 0 {
                libc::munmap(p, ALT_STACK);
                return None;
            }
            STACK_LO.with(|s| s.set(stack_hi.saturating_sub(stack_size)));
            INSTALL.call_once(|| {
                let mut a: libc::sigaction = std::mem::zeroed();
                a.sa_sigaction = on_fault as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) as usize;
                a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut a.sa_mask);
                libc::sigaction(libc::SIGSEGV, &a, std::ptr::null_mut());
                libc::sigaction(libc::SIGBUS, &a, std::ptr::null_mut());
            });
            Some(Protected(p))
        }
    }

    fn say(s: &str) {
        unsafe { libc::write(2, s.as_ptr() as *const libc::c_void, s.len()) };
    }

    /// Program counter and frame pointer at the fault. macOS and ARM64 Linux cannot unwind out of a
    /// signal handler into generated code, so the trace starts from these there.
    fn registers(ctx: *mut libc::c_void) -> Option<(usize, usize)> {
        #[cfg(target_os = "macos")]
        unsafe {
            let m = (*(ctx as *const libc::ucontext_t)).uc_mcontext;
            if m.is_null() {
                return None;
            }
            #[cfg(target_arch = "aarch64")]
            return Some(((*m).__ss.__pc as usize, (*m).__ss.__fp as usize));
            #[cfg(target_arch = "x86_64")]
            return Some(((*m).__ss.__rip as usize, (*m).__ss.__rbp as usize));
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        unsafe {
            let m = &(*(ctx as *const libc::ucontext_t)).uc_mcontext;
            Some((m.pc as usize, m.regs[29] as usize))
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64"))))]
        {
            let _ = ctx;
            None
        }
    }

    extern "C" fn on_fault(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
        unsafe {
            // a second fault, in here, takes the default action
            libc::signal(libc::SIGSEGV, libc::SIG_DFL);
            libc::signal(libc::SIGBUS, libc::SIG_DFL);
            libc::signal(libc::SIGALRM, libc::SIG_DFL);
            libc::alarm(10);
        }
        let addr = unsafe { (*info).si_addr() } as usize;
        let lo = STACK_LO.with(|s| s.get());
        let overflow = lo != 0 && addr.abs_diff(lo) <= NEAR;
        if overflow {
            say("runtime error: stack overflow: the program called functions too deeply (is a recursive function missing its stopping case?)\n");
        } else if addr < 4096 {
            // an empty place read as an object: a list or map that shrank while it was read, or `unsafe`
            say("runtime error: an object that is not there was used (does another thread change the list or map it comes from? Guard them with a Mutex, and check `unsafe` code)\n");
        } else {
            say("runtime error: invalid memory access (check `unsafe` code and C libraries, and guard data shared between threads with a Mutex)\n");
        }
        if lo != 0 {
            crate::sys::flush();
            crate::trace::print_after_fault(registers(ctx));
        }
        if overflow {
            unsafe { libc::_exit(1) };
        }
        // returning repeats the faulting instruction under the default action
        unsafe { libc::raise(sig) };
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod imp {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::sync::Once;

    /// Stack kept back for the handler, which prints a symbolized trace.
    const RESERVE: u32 = 512 << 10;
    const STACK_OVERFLOW: u32 = 0xC000_00FD;

    #[repr(C)]
    struct Pointers {
        record: *const u32, // EXCEPTION_RECORD, which starts with the exception code
        context: *mut c_void,
    }
    extern "system" {
        fn AddVectoredExceptionHandler(first: u32, handler: extern "system" fn(*mut Pointers) -> i32) -> *mut c_void;
        fn SetThreadStackGuarantee(size: *mut u32) -> i32;
        fn ExitProcess(code: u32) -> !;
    }

    thread_local! {
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }
    static INSTALL: Once = Once::new();

    /// Stack overflow on this thread is reported while this lives.
    pub struct Protected;

    impl Drop for Protected {
        fn drop(&mut self) {
            ACTIVE.with(|a| a.set(false));
        }
    }

    pub fn protect(_stack_hi: usize, _stack_size: usize) -> Option<Protected> {
        let mut size = RESERVE;
        unsafe { SetThreadStackGuarantee(&mut size) };
        INSTALL.call_once(|| {
            unsafe { AddVectoredExceptionHandler(1, on_exception) };
        });
        ACTIVE.with(|a| a.set(true));
        Some(Protected)
    }

    extern "system" fn on_exception(p: *mut Pointers) -> i32 {
        let code = unsafe { *(*p).record };
        // `take`: a second overflow, in here, takes the default action
        if code != STACK_OVERFLOW || !ACTIVE.with(|a| a.take()) {
            return 0; // EXCEPTION_CONTINUE_SEARCH
        }
        eprintln!("runtime error: stack overflow: the program called functions too deeply (is a recursive function missing its stopping case?)");
        crate::sys::flush();
        crate::trace::print_after_overflow(unsafe { (*p).context });
        unsafe { ExitProcess(1) }
    }
}

#[cfg(not(any(unix, all(windows, target_arch = "x86_64"))))]
mod imp {
    pub struct Protected;
    pub fn protect(_stack_hi: usize, _stack_size: usize) -> Option<Protected> {
        None
    }
}

/// Report faults on the current thread, whose stack is `stack_size` bytes ending at about
/// `stack_hi`, until the returned guard is dropped.
pub(crate) fn protect(stack_hi: usize, stack_size: usize) -> Option<imp::Protected> {
    imp::protect(stack_hi, stack_size)
}
