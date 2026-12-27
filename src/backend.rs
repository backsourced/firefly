//! The second half of the compiler for programs that bring their own first half: a compiler written in
//! Firefly (selfhost/backend.ffx) hands over a checked program in the form of ir.rs, and gets an executable or
//! has it run. A program finds these functions with `extern` when this Firefly runs it (`firefly run`),
//! or when it was built with `firefly build --with-backend`.
//!
//! Each returns a message, or an empty text when all went well.

use crate::driver;
use std::ffi::{c_char, CStr, CString};
use std::path::Path;
use std::sync::Mutex;

/// The program that runs when the one that runs now has ended, with its arguments.
static NEXT: Mutex<Option<(String, Vec<String>)>> = Mutex::new(None);

pub fn find(name: &str) -> Option<*const u8> {
    Some(match name {
        "firefly_backend_format" => firefly_backend_format as *const u8,
        "firefly_backend_build" => firefly_backend_build as *const u8,
        "firefly_backend_run_next" => firefly_backend_run_next as *const u8,
        _ => return None,
    })
}

pub fn take_next() -> Option<(String, Vec<String>)> {
    NEXT.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The version of the form this Firefly reads.
extern "C" fn firefly_backend_format() -> i64 {
    crate::ir::VERSION as i64
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
}

/// The caller copies the text and does not free it, so the last one is kept here until the next.
fn answer(r: Result<(), String>) -> *const c_char {
    thread_local! {
        static LAST: std::cell::RefCell<CString> = std::cell::RefCell::default();
    }
    let s = CString::new(r.err().unwrap_or_default().replace('\0', " ")).unwrap_or_default();
    LAST.with(|l| {
        *l.borrow_mut() = s;
        l.borrow().as_ptr()
    })
}

/// Nothing may unwind into the caller: a mistake in here becomes a message.
fn guarded(f: impl FnOnce() -> Result<(), String>) -> *const c_char {
    answer(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err("the back end can't translate this program".into())))
}

/// `options`: words with spaces between them: `cranelift` (no C compiler), `native` (for this processor only), `with-backend`
/// (another compiler: it gets this back end too).
unsafe extern "C" fn firefly_backend_build(ir: *const c_char, out: *const c_char, options: *const c_char) -> *const c_char {
    let (ir, out, options) = (text(ir), text(out), text(options));
    guarded(|| {
        let (mut backend, mut native) = (driver::Backend::C, false);
        for o in options.split_whitespace() {
            match o {
                "cranelift" => backend = driver::Backend::Cranelift,
                "native" => native = true,
                "with-backend" => backend = driver::Backend::Host,
                _ => return Err(format!("unknown option '{o}'")),
            }
        }
        let prog = crate::ir::read(&ir)?;
        driver::build_program(&prog, &driver::exe_path(Path::new(&out).to_path_buf()), backend, native)
    })
}

/// Runs the program as soon as the caller has ended: two programs can't share one memory. `args`: one a line.
unsafe extern "C" fn firefly_backend_run_next(ir: *const c_char, args: *const c_char) -> *const c_char {
    let (ir, args) = (text(ir), text(args));
    guarded(|| {
        crate::ir::read(&ir)?; // (its mistakes are for the caller)
        *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some((ir, args.lines().map(String::from).collect()));
        Ok(())
    })
}
