//! Native WebSocket client behind `ws_connect` (std/websocket.ffx).
//!
//! Each client has one plain OS thread (no Firefly values) that connects (ws:// or wss://),
//! performs the opening handshake and then reads frames; events go into one global queue that
//! the program drains on its own thread with `firefly_net_wsc_next` (from a `ui_app` frame or
//! `ws_pump`). Writes happen on the caller's thread: over plain TCP on a cloned socket; over
//! TLS both sides share one stream under a lock, which the reader takes only when data has arrived.
//! The browser version of the same functions is in rt-c/net.c.

use crate::backend::ws;
use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, text};
use crate::thread::blocking;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

enum Io {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Io {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Io::Plain(s) => s.read(b),
            Io::Tls(s) => s.read(b),
        }
    }
    fn write_all(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Io::Plain(s) => s.write_all(b),
            Io::Tls(s) => {
                s.write_all(b)?;
                s.flush()
            }
        }
    }
}

struct Client {
    /// writer side: a clone of the socket (plain) or the shared TLS stream
    w: Mutex<Option<Io>>,
    tls: Option<Arc<Mutex<Io>>>,
    /// threads waiting for (or holding) `tls` to send; the reader lets them go first
    writers: AtomicUsize,
    open: std::sync::atomic::AtomicBool,
    close_sent: std::sync::atomic::AtomicBool,
}

struct Event {
    id: i64,
    kind: u8,
    a: Vec<u8>,
    b: Vec<u8>,
}

static NEXT: AtomicI64 = AtomicI64::new(1);
static LIVE: AtomicI64 = AtomicI64::new(0);
static CLIENTS: Mutex<Option<HashMap<i64, Arc<Client>>>> = Mutex::new(None);
static QUEUE: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());
static READY: Condvar = Condvar::new();
static WAITING: AtomicUsize = AtomicUsize::new(0);

fn push(id: i64, kind: u8, a: &[u8], b: &[u8]) {
    WAITING.fetch_add(a.len() + b.len() + 64, Ordering::Relaxed);
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(Event { id, kind, a: a.to_vec(), b: b.to_vec() });
    READY.notify_all();
}

/// Bytes of messages that the program has not taken yet, at which no more are read.
const MOST_WAITING: usize = 64 << 20;

fn waiting() -> usize {
    WAITING.load(Ordering::Relaxed)
}

fn client(id: i64) -> Option<Arc<Client>> {
    CLIENTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&id).cloned())
}

fn mask() -> [u8; 4] {
    let r = crate::backend::crypto::random(4);
    [r[0], r[1], r[2], r[3]]
}

fn send_frame(c: &Client, frame: &[u8]) -> Result<(), String> {
    if let Some(t) = &c.tls {
        c.writers.fetch_add(1, Ordering::SeqCst);
        let r = t.lock().unwrap_or_else(|e| e.into_inner()).write_all(frame).map_err(|e| e.to_string());
        c.writers.fetch_sub(1, Ordering::SeqCst);
        return r;
    }
    let mut g = c.w.lock().unwrap_or_else(|e| e.into_inner());
    match g.as_mut() {
        Some(io) => io.write_all(frame).map_err(|e| e.to_string()),
        None => Err("not connected".into()),
    }
}

/// A read that found nothing yet, as opposed to a broken connection.
fn idle(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted)
}

/// Give waiting senders their turn before the reader takes the TLS lock again. The lock is not
/// fair: without this a reader with a steady stream of messages can shut a sender out for
/// seconds. Bounded, so that constant sending cannot stop the reading either.
fn let_writers_in(c: &Client) {
    for _ in 0..50 {
        if c.writers.load(Ordering::SeqCst) == 0 {
            return;
        }
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// Connect and handshake; returns the stream and bytes read past the handshake response.
fn handshake(url: &str, headers: &[Vec<u8>]) -> Result<(Io, Vec<u8>), String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("ws://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("wss://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else {
        return Err(format!("unsupported WebSocket URL '{url}' (expected ws:// or wss://)"));
    };
    let http_url = format!("{}://{rest}", if tls { "https" } else { "http" });
    let u = crate::net::parse_url_pub(&http_url)?;
    crate::allow::connect(&u.0, Some(u.1))?;
    let tcp = crate::net::connect_pub(&u.0, u.1, Some(Duration::from_secs(30)))?;
    let _ = tcp.set_nodelay(true);
    // a server that takes the connection and then says nothing
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(30)));
    let mut io = if tls {
        let cfg = crate::net::tls_config_pub()?;
        let name = rustls::pki_types::ServerName::try_from(u.0.clone()).map_err(|e| format!("bad TLS server name: {e}"))?;
        let c = rustls::ClientConnection::new(cfg, name).map_err(|e| format!("TLS error: {e}"))?;
        Io::Tls(Box::new(rustls::StreamOwned::new(c, tcp)))
    } else {
        Io::Plain(tcp)
    };
    let key = crate::backend::crypto::b64_encode(&crate::backend::crypto::random(16), false);
    let host = if u.0.contains(':') { format!("[{}]", u.0) } else { u.0.clone() };
    let default_port = if tls { 443 } else { 80 };
    let host = if u.1 == default_port { host } else { format!("{host}:{}", u.1) };
    let mut req = format!("GET {} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n", u.2);
    for p in headers.chunks(2) {
        if p.len() == 2 {
            crate::net::check_header(&p[0], &p[1])?;
            req.push_str(&format!("{}: {}\r\n", String::from_utf8_lossy(&p[0]), String::from_utf8_lossy(&p[1])));
        }
    }
    req.push_str("\r\n");
    io.write_all(req.as_bytes()).map_err(|e| format!("cannot send the handshake: {e}"))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > 64 << 10 {
            return Err("handshake response too large".into());
        }
        let n = io.read(&mut tmp).map_err(|e| format!("handshake failed: {e}"))?;
        if n == 0 {
            return Err("connection closed during the handshake".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.lines();
    let status = lines.next().unwrap_or("");
    if status.split(' ').nth(1) != Some("101") {
        return Err(format!("server refused the WebSocket upgrade: {status}"));
    }
    let want = ws::accept_key(&key);
    let ok = lines.filter_map(|l| l.split_once(':')).any(|(k, v)| k.trim().eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == want);
    if !ok {
        return Err("bad Sec-WebSocket-Accept in the handshake response".into());
    }
    Ok((io, buf[end + 4..].to_vec()))
}

fn run(id: i64, url: String, headers: Vec<Vec<u8>>) {
    let (io, mut buf) = match handshake(&url, &headers) {
        Ok(x) => x,
        Err(e) => {
            push(id, b'C', b"1006", e.as_bytes());
            LIVE.fetch_sub(1, Ordering::SeqCst);
            return;
        }
    };
    let c = client(id);
    let Some(c) = c else {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        return;
    };
    // over TLS: a second handle to the socket, to wait for data without holding the TLS lock
    let mut wake: Option<TcpStream> = None;
    // writer side: a clone of the plain socket, or the TLS stream shared under a lock
    let (mut own, tls_slot, c): (Option<Io>, Option<Arc<Mutex<Io>>>, Arc<Client>) = match io {
        Io::Plain(s) => {
            let _ = s.set_read_timeout(None);
            *c.w.lock().unwrap_or_else(|e| e.into_inner()) = s.try_clone().ok().map(Io::Plain);
            c.open.store(true, Ordering::SeqCst);
            (Some(Io::Plain(s)), None, c)
        }
        Io::Tls(s) => {
            let _ = s.sock.set_read_timeout(Some(Duration::from_millis(10)));
            wake = s.sock.try_clone().ok();
            let slot = Arc::new(Mutex::new(Io::Tls(s)));
            let nc = Arc::new(Client { w: Mutex::new(None), tls: Some(slot.clone()), writers: AtomicUsize::new(0), open: true.into(), close_sent: false.into() });
            CLIENTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id, nc.clone());
            (None, Some(slot), nc)
        }
    };
    push(id, b'O', b"", b"");
    let mut asm = ws::Assembler::default();
    let mut tmp = vec![0u8; 65536];
    let max = 64 << 20;
    // over TLS: nothing decrypted is left, so wait for the socket before the next read
    let mut drained = false;
    let (code, reason) = 'outer: loop {
        // whole frames already buffered
        let mut at = 0;
        loop {
            match ws::parse(&buf[at..], max, false) {
                Ok(None) => {
                    buf.drain(..at);
                    break;
                }
                Err((code, why)) => {
                    let _ = send_frame(&c, &ws::encode(ws::OP_CLOSE, &ws::close_payload(code, why), Some(mask())));
                    break 'outer (code, why.to_string());
                }
                Ok(Some((f, used))) => {
                    at += used;
                    match asm.push(f, max) {
                        Err((code, why)) => {
                            let _ = send_frame(&c, &ws::encode(ws::OP_CLOSE, &ws::close_payload(code, why), Some(mask())));
                            break 'outer (code, why.to_string());
                        }
                        Ok(ws::Msg::None) | Ok(ws::Msg::Pong) => {}
                        Ok(ws::Msg::Ping(p)) => {
                            let _ = send_frame(&c, &ws::encode(ws::OP_PONG, &p, Some(mask())));
                        }
                        Ok(ws::Msg::Close(code, reason)) => {
                            if !c.close_sent.swap(true, Ordering::SeqCst) {
                                let echo = if code == 1005 { 1000 } else { code };
                                let _ = send_frame(&c, &ws::encode(ws::OP_CLOSE, &ws::close_payload(echo, ""), Some(mask())));
                            }
                            break 'outer (code, reason);
                        }
                        Ok(ws::Msg::Data(op, d)) => push(id, if op == ws::OP_BINARY { b'B' } else { b'T' }, &d, b""),
                    }
                }
            }
        }
        // The program has not taken what is there: let the server wait, rather than fill the memory.
        while waiting() > MOST_WAITING {
            std::thread::sleep(Duration::from_millis(5));
        }
        let r = match &tls_slot {
            Some(slot) => {
                if let (true, Some(sock)) = (drained, &wake) {
                    let mut one = [0u8; 1];
                    while matches!(sock.peek(&mut one), Err(e) if idle(&e)) {}
                }
                let_writers_in(&c);
                let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
                g.read(&mut tmp)
            }
            None => own.as_mut().unwrap().read(&mut tmp),
        };
        match r {
            Ok(0) => break (1006, "connection closed".to_string()),
            Ok(n) => {
                drained = n < tmp.len();
                buf.extend_from_slice(&tmp[..n]);
            }
            Err(e) if idle(&e) => drained = true,
            Err(e) => break (1006, e.to_string()),
        }
    };
    c.open.store(false, Ordering::SeqCst);
    if let Some(Io::Plain(s)) = c.w.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    push(id, b'C', code.to_string().as_bytes(), reason.as_bytes());
    LIVE.fetch_sub(1, Ordering::SeqCst);
}

fn str_list(items: &[&[u8]]) -> i64 {
    let l = firefly_list_new(1);
    for it in items {
        let s = mk_str(it);
        firefly_list_push(l, s);
    }
    l
}

crate::rt_functions! { table_wsclient;
    // Start connecting (on a background thread); returns the client id. Events: "O" open,
    // "T"/"B" message, "C" closed (also when the connection failed).
    fn firefly_net_wsc_open(url: i64, _deliver: i64, headers: i64) -> i64 {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let u = text(url).into_owned();
        let hs = crate::net::list_strings_pub(headers);
        let c = Arc::new(Client { w: Mutex::new(None), tls: None, writers: AtomicUsize::new(0), open: false.into(), close_sent: false.into() });
        CLIENTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id, c);
        LIVE.fetch_add(1, Ordering::SeqCst);
        let r = std::thread::Builder::new().name("firefly-ws".into()).spawn(move || run(id, u, hs));
        if let Err(e) = r {
            LIVE.fetch_sub(1, Ordering::SeqCst);
            push(id, b'C', b"1006", format!("cannot start a thread: {e}").as_bytes());
        }
        id
    }
    fn firefly_net_wsc_send(id: i64, data: i64, binary: i64) -> i64 {
        let Some(c) = client(id) else { return 0 };
        if !c.open.load(Ordering::SeqCst) || c.close_sent.load(Ordering::SeqCst) {
            return 0;
        }
        let f = ws::encode(if binary != 0 { ws::OP_BINARY } else { ws::OP_TEXT }, bytes(data), Some(mask()));
        blocking(|| send_frame(&c, &f)).is_ok() as i64
    }
    fn firefly_net_wsc_close(id: i64, code: i64, reason: i64) {
        let Some(c) = client(id) else { return };
        if c.close_sent.swap(true, Ordering::SeqCst) {
            return;
        }
        let f = ws::encode(ws::OP_CLOSE, &ws::close_payload(code.clamp(1000, 4999) as u16, &text(reason)), Some(mask()));
        let _ = blocking(|| send_frame(&c, &f));
    }
    // Next event of any client: [id, kind, a, b] or [] when none is waiting.
    fn firefly_net_wsc_next() -> i64 {
        let e = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        match e {
            Some(e) => {
                WAITING.fetch_sub(e.a.len() + e.b.len() + 64, Ordering::Relaxed);
                if e.kind == b'C' {
                    if let Some(m) = CLIENTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                        m.remove(&e.id);
                    }
                }
                str_list(&[e.id.to_string().as_bytes(), &[e.kind], &e.a, &e.b])
            }
            None => firefly_list_new(1),
        }
    }
    // Wait up to `timeout_ms` for an event; true when one is waiting.
    fn firefly_net_wsc_wait(timeout_ms: i64) -> i64 {
        blocking(|| {
            let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
            let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            while q.is_empty() {
                let now = std::time::Instant::now();
                if now >= deadline {
                    return false;
                }
                q = READY.wait_timeout(q, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
            }
            true
        }) as i64
    }
    // Clients not closed yet plus undelivered events (a UI keeps polling while > 0).
    fn firefly_net_wsc_pending() -> i64 {
        LIVE.load(Ordering::SeqCst) + QUEUE.lock().unwrap_or_else(|e| e.into_inner()).len() as i64
    }
}
