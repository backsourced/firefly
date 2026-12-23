//! The process's main thread and the winit event loop.
//!
//! macOS only allows windows (and the event loop) on the process's main thread, while Firefly
//! programs run on a spawned big-stack thread. So the main thread *serves*: `run_big_stack`
//! starts the program thread and then waits here for jobs (`serve`). Everything that touches
//! the window system — creating the event loop, pumping it, creating/closing windows, putting
//! pixels on screen — is sent to it with `run_on_main` and runs there while the program
//! thread waits (in a GC-safe region, so other Firefly threads and the collector go on).
//!
//! The same structure is used on every platform (Linux included), so the tests exercise it.
//! When no thread serves (a runtime embedded in unit tests, or `run_program` called directly)
//! jobs simply run on the calling thread, as before.
//!
//! The one winit `EventLoop` of the process lives in a thread-local of the serving thread and
//! is shared by the immediate-mode GUI (`desktop.rs`), the component UI (`ui2`) and the game
//! engine (`gfx/window.rs`): `with_event_loop` runs a closure with it, on the main thread.
#![cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::Duration;
use winit::event_loop::EventLoop;

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Shared {
    server: Option<ThreadId>,
    jobs: VecDeque<Job>,
    stop: bool,
    /// the main thread is in `pump`, maybe waiting for the window system
    pumping: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { server: None, jobs: VecDeque::new(), stop: false, pumping: false });
static WAKE: Condvar = Condvar::new();

/// Wraps a value that is only touched while its owner thread waits for the main thread
/// (window handles, softbuffer surfaces: `!Send`, but never used by two threads at once).
pub struct AssertSend<T>(pub T);
unsafe impl<T> Send for AssertSend<T> {}

/// Serve main-thread jobs until `finished()` (checked whenever woken; `notify_done` wakes).
/// Only one thread serves at a time; other callers return at once.
pub fn serve(finished: impl Fn() -> bool) {
    {
        let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if s.server.is_some() {
            return;
        }
        s.server = Some(std::thread::current().id());
        s.stop = false;
    }
    loop {
        let job = {
            let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(j) = s.jobs.pop_front() {
                    break Some(j);
                }
                if s.stop || finished() {
                    break None;
                }
                s = WAKE.wait_timeout(s, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
            }
        };
        match job {
            Some(j) => j(),
            None => break,
        }
    }
    // the window system is torn down with the main thread's thread-locals
    EVENT_LOOP.with(|c| c.borrow_mut().take());
    let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    s.server = None;
}

/// Wake the serving thread (the program finished).
pub fn notify_done() {
    let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    s.stop = true;
    WAKE.notify_all();
}

/// True when the calling thread is the one serving (or nobody serves).
pub fn on_main() -> bool {
    let s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    match s.server {
        Some(t) => t == std::thread::current().id(),
        None => true,
    }
}

/// Run `f` on the main thread and return its result (inline when already there or when no
/// thread serves). The caller waits in a GC-safe region.
pub fn run_on_main<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    let server = SHARED.lock().unwrap_or_else(|e| e.into_inner()).server;
    match server {
        Some(t) if t == std::thread::current().id() => return f(),
        None => return crate::thread::blocking(f),
        _ => {}
    }
    let slot: Arc<(Mutex<Option<R>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
    let s2 = slot.clone();
    let job: Box<dyn FnOnce() + Send + '_> = Box::new(move || {
        let r = f();
        *s2.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        s2.1.notify_all();
    });
    // SAFETY: we block below until the job has run, so everything it borrows outlives it.
    let job: Job = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + '_>, Job>(job) };
    let pumping = {
        let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        s.jobs.push_back(job);
        WAKE.notify_all();
        s.pumping
    };
    // Only then: a wake-up nobody waits for would end the next wait at once, and a window that has
    // nothing to do would go round and round instead of sleeping.
    if pumping {
        wake_event_loop();
    }
    crate::thread::blocking(|| {
        let mut g = slot.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = g.take() {
                return r;
            }
            g = slot.1.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    })
}

thread_local! {
    /// winit allows one event loop per process; it lives on the main thread.
    static EVENT_LOOP: RefCell<Option<EventLoop<()>>> = const { RefCell::new(None) };
}

static PROXY: Mutex<Option<AssertSend<winit::event_loop::EventLoopProxy<()>>>> = Mutex::new(None);

/// Interrupt a blocking `pump_app_events` (another thread queued a job or an event).
pub fn wake_event_loop() {
    if let Some(p) = PROXY.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = p.0.send_event(());
    }
}

fn make_event_loop() -> Result<EventLoop<()>, String> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn pthread_main_np() -> i32;
        }
        // winit would abort the process; report it as a normal runtime error instead
        if unsafe { pthread_main_np() } == 0 {
            return Err("macOS only allows windows on the main thread (run the program with `firefly run` or as a built executable)".into());
        }
    }
    #[cfg(target_os = "linux")]
    {
        // winit would abort the process here too
        extern "C" {
            fn dlopen(name: *const std::ffi::c_char, flags: i32) -> *mut std::ffi::c_void;
        }
        let set = |v: &str| std::env::var_os(v).is_some_and(|v| !v.is_empty());
        let found = || [c"libxkbcommon-x11.so.0", c"libxkbcommon-x11.so"].iter().any(|n| !unsafe { dlopen(n.as_ptr(), 1) }.is_null());
        if set("DISPLAY") && !set("WAYLAND_DISPLAY") && !set("WAYLAND_SOCKET") && !found() {
            return Err("windows on X11 need the library libxkbcommon-x11 (Debian and Ubuntu: `sudo apt install libxkbcommon-x11-0`)".into());
        }
    }
    #[allow(unused_mut)]
    let mut b = EventLoop::builder();
    // when no thread serves, the loop is created on the program's (spawned) thread
    #[cfg(any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd"))]
    {
        winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(&mut b, true);
        winit::platform::wayland::EventLoopBuilderExtWayland::with_any_thread(&mut b, true);
    }
    #[cfg(windows)]
    {
        winit::platform::windows::EventLoopBuilderExtWindows::with_any_thread(&mut b, true);
    }
    let el = b.build().map_err(|e| e.to_string())?;
    *PROXY.lock().unwrap_or_else(|e| e.into_inner()) = Some(AssertSend(el.create_proxy()));
    Ok(el)
}

/// Handle window events, waiting up to `timeout` for them (None: until there are some). To be
/// called inside `with_event_loop`; the wait ends early when another thread queues a job.
pub fn pump<A: winit::application::ApplicationHandler>(el: &mut EventLoop<()>, timeout: Option<Duration>, app: &mut A) -> winit::platform::pump_events::PumpStatus {
    use winit::platform::pump_events::EventLoopExtPumpEvents;
    let waiting = {
        let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        s.pumping = true;
        !s.jobs.is_empty()
    };
    let r = el.pump_app_events(if waiting { Some(Duration::ZERO) } else { timeout }, app);
    SHARED.lock().unwrap_or_else(|e| e.into_inner()).pumping = false;
    r
}

/// Run `f` with the process's event loop on the main thread (creating the loop on first use).
pub fn with_event_loop<R: Send>(f: impl FnOnce(&mut EventLoop<()>) -> R + Send) -> Result<R, String> {
    run_on_main(move || {
        EVENT_LOOP.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_none() {
                *c = Some(make_event_loop()?);
            }
            Ok(f(c.as_mut().unwrap()))
        })
    })
}
