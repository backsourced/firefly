//! Firefly runtime: garbage collector, strings, lists, maps, I/O, math.
//!
//! Every exported function is `extern "C"` and described in a table so the
//! compiler can declare matching imports (and, for the JIT, resolve them).
//! All values cross the boundary as i64 (integers, pointers, raw bits) or f64.

#![allow(clippy::missing_safety_doc)]
#![allow(static_mut_refs, unused_parens)]

#[derive(Clone, Copy, Debug)]
pub enum RtTy {
    I64,
    F64,
}

pub struct RtFn {
    pub name: &'static str,
    pub addr: usize,
    pub params: Vec<RtTy>,
    pub ret: Option<RtTy>,
}

pub trait RtType {
    const T: RtTy;
}
impl RtType for i64 {
    const T: RtTy = RtTy::I64;
}
impl RtType for f64 {
    const T: RtTy = RtTy::F64;
}
pub trait RtRet {
    const R: Option<RtTy>;
}
impl RtRet for () {
    const R: Option<RtTy> = None;
}
impl RtRet for i64 {
    const R: Option<RtTy> = Some(RtTy::I64);
}
impl RtRet for f64 {
    const R: Option<RtTy> = Some(RtTy::F64);
}

/// Defines `#[no_mangle] extern "C"` functions and a table function describing them.
#[macro_export]
macro_rules! rt_functions {
    ($tbl:ident; $( fn $name:ident ( $($p:ident : $t:ty),* ) $(-> $r:ty)? $body:block )* ) => {
        $( #[no_mangle] pub extern "C" fn $name($($p: $t),*) $(-> $r)? $body )*
        pub fn $tbl() -> Vec<$crate::RtFn> {
            vec![ $( $crate::RtFn {
                name: stringify!($name),
                addr: $name as *const () as usize,
                params: vec![$(<$t as $crate::RtType>::T),*],
                ret: <($($r)?) as $crate::RtRet>::R,
            } ),* ]
        }
    };
}

pub mod coll;
#[cfg(not(target_arch = "wasm32"))]
pub mod code;
pub mod ffi;
pub mod gc;
pub mod gcstats;
pub mod gui;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod ui2;
#[cfg(not(target_arch = "wasm32"))]
pub mod gfx;
#[cfg(not(target_arch = "wasm32"))]
pub mod audio;
#[cfg(not(target_arch = "wasm32"))]
pub mod assets;
pub mod sys;
pub mod text;
pub mod task;
pub mod thread;
pub mod json;
pub mod recover;
pub mod sampler;
pub mod testing;
pub mod trace;
pub(crate) mod fault;
pub mod prof;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod wait;
#[cfg(not(target_arch = "wasm32"))]
pub mod sock;
#[cfg(not(target_arch = "wasm32"))]
pub mod allow;
#[cfg(not(target_arch = "wasm32"))]
pub mod files;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;
#[cfg(not(target_arch = "wasm32"))]
pub mod dl;
#[cfg(not(target_arch = "wasm32"))]
pub mod program;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
#[cfg(not(target_arch = "wasm32"))]
pub mod db;
#[cfg(not(target_arch = "wasm32"))]
pub mod fetch;
#[cfg(not(target_arch = "wasm32"))]
pub mod sign;
#[cfg(not(target_arch = "wasm32"))]
pub mod backend;
#[cfg(not(target_arch = "wasm32"))]
pub mod stdx;

pub fn table() -> Vec<RtFn> {
    let mut v = Vec::new();
    v.extend(gc::table_gc());
    v.extend(text::table_text());
    v.extend(coll::table_coll());
    v.extend(sys::table_sys());
    v.extend(thread::table_thread());
    v.extend(task::table_task());
    v.extend(prof::table_prof());
    // == more runtime tables (one line each) ==
    v.extend(gui::table_gui());
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    v.extend(ui2::table_ui2());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(gfx::table_gfx());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(stdx::table_stdx());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(audio::table_audio());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(assets::table_assets());
    v.extend(json::table_json());
    v.extend(recover::table_recover());
    v.extend(trace::table_trace());
    v.extend(testing::table_testing());
    v.extend(ffi::table_ffi());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(net::table_net());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(sock::table_sock());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(files::table_files());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(process::table_process());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(db::table_db());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(fetch::table_fetch());
    #[cfg(not(target_arch = "wasm32"))]
    v.extend(backend::table());
    v
}

/// Run a compiled program's entry point on the current thread (as Firefly thread 0).
/// Registers the thread with the scheduler, records the stack base for the garbage
/// collector and flushes output at the end. Threads still running when the entry
/// point returns are abandoned (the process ends, like when `main` returns in Go).
pub fn run_program(entry: extern "C" fn()) {
    thread::run_main(entry);
}

#[cfg(feature = "entry")]
extern "C" {
    fn firefly_user_main();
}

#[cfg(feature = "entry")]
extern "C" fn user_main_shim() {
    unsafe { firefly_user_main() }
}

/// The call inside a register-preserving stub (thread.rs, gc.rs). Cranelift passes the argument in
/// rdi there on every system; a C function on Windows wants it in rcx, and 32 bytes of scratch space.
#[cfg(all(target_arch = "x86_64", windows))]
macro_rules! ff_call_c {
    () => {
        "mov rcx, rdi\nsub rsp, 32\ncall {f}\nadd rsp, 32"
    };
}
#[cfg(all(target_arch = "x86_64", not(windows)))]
macro_rules! ff_call_c {
    () => {
        "call {f}"
    };
}
#[cfg(target_arch = "x86_64")]
pub(crate) use ff_call_c;

/// A C function's name in assembly: macOS puts an underscore in front.
#[cfg(target_os = "macos")]
macro_rules! ff_c_name {
    ($n:literal) => {
        concat!("_", $n)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! ff_c_name {
    ($n:literal) => {
        $n
    };
}
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) use ff_c_name;

/// Stack size of the main program thread.
pub(crate) const MAIN_STACK: usize = 1 << 30;

/// Run on a thread with a large stack so deeply recursive programs do not overflow.
/// The calling (main) thread meanwhile serves window-system work (gui/platform.rs: macOS
/// needs windows on the main thread; every platform uses the same structure).
pub fn run_big_stack(entry: extern "C" fn()) {
    let h = std::thread::Builder::new()
        .stack_size(MAIN_STACK)
        .spawn(move || {
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            struct Done;
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            impl Drop for Done {
                fn drop(&mut self) {
                    gui::platform::notify_done();
                }
            }
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            let _done = Done;
            run_program(entry)
        })
        .expect("could not start the program thread");
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    gui::platform::serve(|| h.is_finished());
    let _ = h.join();
}

#[cfg(feature = "entry")]
#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const std::os::raw::c_char) -> i32 {
    let mut args = Vec::new();
    for i in 1..argc {
        let p = unsafe { *argv.add(i as usize) };
        let s = unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned();
        args.push(s);
    }
    sys::set_args(args);
    run_big_stack(user_main_shim);
    0
}
