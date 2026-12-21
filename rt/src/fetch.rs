//! The non-blocking HTTP client behind `fetch` (src/std/web.firefly), native side.
//!
//! `firefly_fetch_start` either performs the request at once (`background == 0`: the program
//! then delivers the result itself before `fetch` returns) or on a plain OS thread
//! (`background != 0`, used while a `ui_app` runs). Results wait in a queue until the program
//! takes them with `firefly_fetch_next` on its own thread (the UI frame loop polls it), so
//! Firefly code and Firefly heap objects are only ever touched by the program's thread. The
//! worker threads hold no Firefly values: the request is copied into Rust memory first.
//!
//! The deliver closure argument is not used natively (the wasm runtime calls it from the
//! JavaScript event loop).

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::thread::blocking;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

struct Done {
    id: i64,
    status: i64,
    error: String,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    body: Vec<u8>,
}

static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static IN_FLIGHT: AtomicI64 = AtomicI64::new(0);
static QUEUE: Mutex<VecDeque<Done>> = Mutex::new(VecDeque::new());

fn list_strings(l: i64) -> Vec<Vec<u8>> {
    if l == 0 {
        return Vec::new();
    }
    unsafe {
        let n = *(l as *const i64);
        let data = *((l + 16) as *const i64) as *const i64;
        (0..n as usize).map(|i| bytes(*data.add(i)).to_vec()).collect()
    }
}

fn run(id: i64, method: &str, url: &str, headers: &[Vec<u8>], body: &[u8]) -> Done {
    match crate::net::client_fetch(method, url, headers, body, Some(Duration::from_secs(60))) {
        Ok((status, headers, body)) => Done { id, status, error: String::new(), headers, body },
        Err(e) => Done { id, status: 0, error: e, headers: Vec::new(), body: Vec::new() },
    }
}

fn push(d: Done) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(d);
}

crate::rt_functions! { table_fetch;
    fn firefly_fetch_start(method: i64, url: i64, headers: i64, body: i64, _deliver: i64, background: i64) -> i64 {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let m = text(method).to_ascii_uppercase();
        let u = text(url).into_owned();
        let hs = list_strings(headers);
        let b = bytes(body).to_vec();
        if background != 0 {
            IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
            let spawned = std::thread::Builder::new().name("firefly-fetch".into()).spawn(move || {
                let d = run(id, &m, &u, &hs, &b);
                push(d);
                IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            });
            if let Err(e) = spawned {
                IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
                push(Done { id, status: 0, error: format!("cannot start a request thread: {e}"), headers: Vec::new(), body: Vec::new() });
            }
        } else {
            let d = blocking(|| run(id, &m, &u, &hs, &b));
            push(d);
        }
        id
    }
    // The next finished request as [id, status, error, body, name1, value1, ...], or [].
    fn firefly_fetch_next() -> i64 {
        let d = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        let l = firefly_list_new(1);
        if let Some(d) = d {
            let s = mk_string(&d.id.to_string());
            firefly_list_push(l, s);
            let s = mk_string(&d.status.to_string());
            firefly_list_push(l, s);
            let s = mk_string(&d.error);
            firefly_list_push(l, s);
            let s = mk_str(&d.body);
            firefly_list_push(l, s);
            for (k, v) in &d.headers {
                let s = mk_str(k);
                firefly_list_push(l, s);
                let s = mk_str(v);
                firefly_list_push(l, s);
            }
        }
        l
    }
    // Requests still running on background threads or waiting to be delivered.
    fn firefly_fetch_inflight() -> i64 {
        IN_FLIGHT.load(Ordering::SeqCst) + QUEUE.lock().unwrap_or_else(|e| e.into_inner()).len() as i64
    }
}
