//! Waiting for the operating system without keeping a carrier of light tasks (task.rs):
//!
//! * `offload` runs a call that may take long on a helper thread while the light task that asked
//!   for it waits. In an ordinary thread it is `thread::blocking`.
//! * `Ready` waits until a socket can be read or written, for any number of tasks with one
//!   thread. Only on Unix; on Windows socket calls of light tasks are offloaded.

use crate::thread::lock;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    jobs: VecDeque<Job>,
    idle: usize,
    threads: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { jobs: VecDeque::new(), idle: 0, threads: 0 });
static JOBS: Condvar = Condvar::new();
/// More calls than this at once wait for a free helper.
const MAX_HELPERS: usize = 512;

fn helper() {
    let mut p = POOL.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(j) = p.jobs.pop_front() {
            drop(p);
            j();
            p = POOL.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        p.idle += 1;
        let (g, r) = JOBS.wait_timeout(p, Duration::from_secs(10)).unwrap_or_else(|e| e.into_inner());
        p = g;
        p.idle -= 1;
        if r.timed_out() && p.jobs.is_empty() {
            p.threads -= 1;
            return;
        }
    }
}

fn submit(job: Job) {
    let mut p = POOL.lock().unwrap_or_else(|e| e.into_inner());
    p.jobs.push_back(job);
    if p.idle >= p.jobs.len() {
        JOBS.notify_one();
    } else if p.threads < MAX_HELPERS {
        p.threads += 1;
        if std::thread::Builder::new().name("firefly-helper".into()).spawn(helper).is_err() {
            p.threads -= 1;
            if p.threads == 0 {
                crate::sys::rt_error(0, "cannot start another thread");
            }
        }
    }
}

/// Call `f`, which may block. It owns what it needs and must not touch the Firefly heap.
pub(crate) fn offload<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    let id = crate::task::current();
    if id == 0 {
        return crate::thread::blocking(f);
    }
    let slot = Arc::new(Mutex::new(None));
    let out = slot.clone();
    // the task is marked as waiting before the helper can take this lock to wake it
    let mut g = lock();
    g.light.external += 1;
    submit(Box::new(move || {
        let r = f();
        *out.lock().unwrap() = Some(r);
        let mut g = lock();
        g.light.external = g.light.external.saturating_sub(1);
        g.light.wake(id);
    }));
    crate::task::suspend(g, None);
    let r = slot.lock().unwrap().take();
    r.expect("an offloaded call ended without a result")
}

#[cfg(unix)]
pub(crate) use ready::Ready;

#[cfg(unix)]
mod ready {
    use crate::thread::lock;
    use mio::unix::SourceFd;
    use mio::{Events, Interest, Poll, Registry, Token};
    use std::cell::UnsafeCell;
    use std::collections::BTreeMap;
    use std::os::fd::RawFd;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;

    #[derive(Default)]
    struct Side {
        ready: bool,
        waiting: Vec<i64>,
    }

    /// Whether a socket can be read (0) or written (1), and which tasks want to know.
    struct State(UnsafeCell<[Side; 2]>);
    // SAFETY: only used under the scheduler lock
    unsafe impl Send for State {}
    unsafe impl Sync for State {}

    pub(crate) struct Ready {
        fd: RawFd,
        token: usize,
        state: Arc<State>,
    }

    struct Watcher {
        registry: Registry,
        socks: Mutex<(usize, BTreeMap<usize, Arc<State>>)>,
    }

    fn watcher() -> &'static Watcher {
        static W: OnceLock<Watcher> = OnceLock::new();
        static START: std::sync::Once = std::sync::Once::new();
        let mut made = None;
        let w = W.get_or_init(|| {
            let poll = Poll::new().unwrap_or_else(|e| crate::sys::rt_error(0, &format!("cannot watch sockets: {e}")));
            let registry = poll.registry().try_clone().expect("a second handle to the socket watcher");
            made = Some(poll);
            Watcher { registry, socks: Mutex::new((1, BTreeMap::new())) }
        });
        if let Some(poll) = made {
            START.call_once(|| {
                let r = std::thread::Builder::new().name("firefly-sockets".into()).spawn(move || watch(poll, w));
                if r.is_err() {
                    crate::sys::rt_error(0, "cannot start another thread");
                }
            });
        }
        w
    }

    fn watch(mut poll: Poll, w: &'static Watcher) {
        let mut events = Events::with_capacity(1024);
        loop {
            if poll.poll(&mut events, None).is_err() {
                continue;
            }
            let hits: Vec<_> = {
                let socks = w.socks.lock().unwrap();
                events.iter().filter_map(|e| {
                    let s = socks.1.get(&e.token().0)?.clone();
                    let gone = e.is_error() || e.is_read_closed() && e.is_write_closed();
                    Some((s, e.is_readable() || e.is_read_closed() || gone, e.is_writable() || e.is_write_closed() || gone))
                }).collect()
            };
            let mut g = lock();
            for (s, r, wr) in hits {
                let sides = unsafe { &mut *s.0.get() };
                for (side, on) in sides.iter_mut().zip([r, wr]) {
                    if on {
                        side.ready = true;
                        for id in side.waiting.drain(..) {
                            g.light.external = g.light.external.saturating_sub(1);
                            g.light.wake(id);
                        }
                    }
                }
            }
        }
    }

    impl Ready {
        pub(crate) fn new(fd: RawFd) -> std::io::Result<Ready> {
            let w = watcher();
            let state = Arc::new(State(UnsafeCell::new(Default::default())));
            let token = {
                let mut s = w.socks.lock().unwrap();
                s.0 += 1;
                let t = s.0;
                s.1.insert(t, state.clone());
                t
            };
            let r = w.registry.register(&mut SourceFd(&fd), Token(token), Interest::READABLE | Interest::WRITABLE);
            if let Err(e) = r {
                w.socks.lock().unwrap().1.remove(&token);
                return Err(e);
            }
            Ok(Ready { fd, token, state })
        }

        /// Called by a light task after a call answered "would block". False when `limit` passed.
        pub(crate) fn wait(&self, write: bool, limit: Option<Instant>) -> bool {
            let mut g = lock();
            // SAFETY: under the scheduler lock
            let side = unsafe { &mut (*self.state.0.get())[write as usize] };
            if std::mem::take(&mut side.ready) {
                return true;
            }
            let id = crate::task::current();
            side.waiting.push(id);
            g.light.external += 1;
            if crate::task::suspend(g, limit) {
                return true;
            }
            let mut g = lock();
            let side = unsafe { &mut (*self.state.0.get())[write as usize] };
            let before = side.waiting.len();
            side.waiting.retain(|&w| w != id);
            if side.waiting.len() < before {
                g.light.external = g.light.external.saturating_sub(1);
                return false;
            }
            true
        }

        /// Let everybody go who waits for this socket: it is being closed.
        pub(crate) fn wake_all(&self) {
            let mut g = lock();
            for side in unsafe { &mut *self.state.0.get() } {
                side.ready = true;
                for id in side.waiting.drain(..) {
                    g.light.external = g.light.external.saturating_sub(1);
                    g.light.wake(id);
                }
            }
        }
    }

    impl Drop for Ready {
        fn drop(&mut self) {
            let w = watcher();
            let _ = w.registry.deregister(&mut SourceFd(&self.fd));
            w.socks.lock().unwrap().1.remove(&self.token);
        }
    }
}
