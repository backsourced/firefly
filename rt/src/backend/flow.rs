//! What goes between an event loop and the handler of a streamed request body or answer.
//! The loop never waits; the handler (a thread or a light task) does: for data to read, or
//! until the client has taken enough of what was written.

use std::sync::{Condvar, Mutex, MutexGuard};

/// A handler that has this much waiting to be sent has to wait...
pub const HIGH: usize = 256 << 10;
/// ...until no more than this is left.
const LOW: usize = 64 << 10;

#[derive(Default)]
struct Inner {
    /// request body: arrived and not read yet
    body: Vec<u8>,
    end: bool,
    err: Option<String>,
    /// answer: with the event loop, and on its way there
    out: usize,
    coming: usize,
    full: bool,
    gone: bool,
    tasks: Vec<i64>,
}

#[derive(Default)]
pub struct Flow {
    m: Mutex<Inner>,
    cv: Condvar,
}

impl Flow {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Change something and let those who wait look again.
    fn change(&self, f: impl FnOnce(&mut Inner)) {
        let tasks = {
            let mut g = self.lock();
            f(&mut g);
            std::mem::take(&mut g.tasks)
        };
        self.cv.notify_all();
        if !tasks.is_empty() {
            let mut g = crate::thread::lock();
            for id in tasks {
                g.light.external = g.light.external.saturating_sub(1);
                g.light.wake(id);
            }
        }
    }

    fn wait<R>(&self, mut f: impl FnMut(&mut Inner) -> Option<R>) -> R {
        if let Some(r) = f(&mut self.lock()) {
            return r;
        }
        let id = crate::task::current();
        if id == 0 {
            return crate::thread::blocking(|| {
                let mut g = self.lock();
                loop {
                    if let Some(r) = f(&mut g) {
                        return r;
                    }
                    g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            });
        }
        loop {
            // `change` takes the scheduler lock to wake us, so it can't come before we sleep
            let mut g = crate::thread::lock();
            {
                let mut i = self.lock();
                if let Some(r) = f(&mut i) {
                    return r;
                }
                i.tasks.push(id);
            }
            g.light.external += 1;
            crate::task::suspend(g, None);
        }
    }

    // ---------------------------------------------------------------- the loop's side

    pub fn arrived(&self, b: &[u8]) {
        self.change(|i| i.body.extend_from_slice(b));
    }

    /// The request body is complete, or will never be.
    pub fn ended(&self, err: Option<&str>) {
        self.change(|i| {
            if !i.end {
                i.end = true;
                i.err = err.map(str::to_string);
            }
        });
    }

    /// Request body that nobody has read yet.
    pub fn unread(&self) -> usize {
        self.lock().body.len()
    }

    /// `n` bytes of the answer reached the loop.
    pub fn taken(&self, n: usize) {
        let mut i = self.lock();
        i.coming = i.coming.saturating_sub(n);
        i.out += n;
    }

    /// `n` bytes of the answer are still with the loop.
    pub fn waiting(&self, n: usize) {
        let wake = {
            let mut i = self.lock();
            i.out = n;
            let was = i.full;
            i.full = i.full && i.out + i.coming > LOW;
            was && !i.full
        };
        if wake {
            self.change(|_| {});
        }
    }

    /// The client is not there any more.
    pub fn gone(&self) {
        self.change(|i| i.gone = true);
    }

    // ---------------------------------------------------------------- the handler's side

    /// The next piece of the request body, empty at its end.
    pub fn read(&self) -> Result<Vec<u8>, String> {
        self.wait(|i| {
            if !i.body.is_empty() {
                return Some(Ok(std::mem::take(&mut i.body)));
            }
            match &i.err {
                Some(e) => Some(Err(e.clone())),
                None => i.end.then(|| Ok(Vec::new())),
            }
        })
    }

    pub fn is_gone(&self) -> bool {
        self.lock().gone
    }

    /// Before `n` bytes are given to the loop: wait for room. False: the client is gone.
    pub fn room(&self, n: usize) -> bool {
        self.wait(|i| {
            if i.gone {
                return Some(false);
            }
            if i.full {
                return None;
            }
            i.coming += n;
            i.full = i.coming + i.out > HIGH;
            Some(true)
        })
    }
}
