//! The event-driven I/O core of the HTTP server (`Server` in std/http.ffx).
//!
//! One Rust thread per server runs a `mio` event loop (epoll / kqueue / IOCP) over the
//! listening socket and every connection. It accepts, reads, does TLS (rustls), parses HTTP/1.1
//! requests and WebSocket frames, enforces limits and timeouts and writes responses. It never
//! touches the Firefly heap.
//!
//! Complete requests and WebSocket messages go into a bounded queue. A fixed pool of Firefly
//! worker threads (`Server.workers`) takes them with `firefly_net_srv_next`, runs the ordinary
//! synchronous handler code and hands the serialized response back with `firefly_net_srv_respond`
//! (through a command list and a `mio::Waker`). So thousands of idle keep-alive or WebSocket
//! connections cost a few kilobytes each and no thread.
//!
//! Ordering: a connection has at most one event with the workers at a time (`busy`); the next
//! pipelined request or WebSocket message is parsed only after the worker answered (HTTP) or
//! reported `done` (WebSocket). Backpressure: when the queue is full, connections with a complete
//! request wait (and are not read further); at `max_conns` open connections the loop stops
//! accepting. Not available on wasm32.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::thread::blocking;
use crate::backend::ws;
use mio::net::{TcpListener, TcpStream};
use mio::{Events, Interest, Poll, Token, Waker};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const LISTENER: Token = Token(0);
/// How long the loop and idle workers look for new work before sleeping.
const SPIN_US: u64 = 0;
const WAKER: Token = Token(1);

#[derive(Clone)]
struct Config {
    max_body: usize,
    max_head: usize,
    idle: Duration,
    header: Duration,
    body: Duration,
    write: Duration,
    max_conns: usize,
    max_queue: usize,
    ws_max_msg: usize,
    ws_ping: Duration,
    shutdown: Duration,
    max_out: usize,
}

impl Config {
    fn from(v: &[i64]) -> Config {
        let g = |i: usize, d: i64| v.get(i).copied().filter(|&x| x > 0).unwrap_or(d);
        let ms = |i: usize, d: i64| Duration::from_millis(g(i, d) as u64);
        Config {
            max_body: g(0, 16 << 20) as usize,
            idle: ms(1, 5000),
            header: ms(2, 10_000),
            body: ms(3, 60_000),
            write: ms(4, 30_000),
            max_conns: g(5, 50_000) as usize,
            max_queue: g(6, 1024) as usize,
            ws_max_msg: g(7, 16 << 20) as usize,
            ws_ping: ms(8, 30_000),
            shutdown: ms(9, 5000),
            max_head: g(10, 64 << 10) as usize,
            max_out: g(11, 64 << 20) as usize,
        }
    }
}

/// An event for the Firefly workers.
enum Ev {
    Request { conn: u64, remote: String, tls: bool, start: [Vec<u8>; 3], headers: Vec<(Vec<u8>, Vec<u8>)>, body: Vec<u8> },
    Msg { conn: u64, binary: bool, data: Vec<u8> },
    Close { conn: u64, code: u16, reason: String },
}

/// Commands from the workers to the event loop.
enum Cmd {
    Respond { conn: u64, data: Vec<u8>, keep: bool },
    Upgrade { conn: u64, data: Vec<u8> },
    Done { conn: u64 },
    Send { conn: u64, frame: Vec<u8> },
    Close { conn: u64, code: u16, reason: String },
    Broadcast { room: String, frame: Arc<Vec<u8>>, except: u64 },
    Stop,
}

struct Queue {
    items: VecDeque<(Instant, Ev)>,
    /// workers waiting for an event
    idle: usize,
    /// no more events: workers return
    finished: bool,
}

struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
    cmds: Mutex<Vec<Cmd>>,
    waker: Waker,
    cap: usize,
    rooms: Mutex<HashMap<String, BTreeSet<u64>>>,
    open: AtomicI64,
    ws_open: AtomicI64,
    accepted: AtomicI64,
    rejected: AtomicI64,
    done: Mutex<bool>,
    done_cv: Condvar,
    stopping: AtomicBool,
    /// the event loop is (about to be) blocked in poll
    sleeping: AtomicBool,
    /// events taken by workers and not answered yet
    inflight: AtomicI64,
}

impl Shared {
    fn cmd(&self, c: Cmd) {
        self.cmds.lock().unwrap_or_else(|e| e.into_inner()).push(c);
        // the loop looks at the commands on every turn: wake it only when it sleeps
        if self.sleeping.load(Ordering::SeqCst) {
            let _ = self.waker.wake();
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Http,
    Ws,
}

struct Head {
    start: [Vec<u8>; 3],
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    head_len: usize,
    /// Some(n): Content-Length; None: chunked
    length: Option<usize>,
    expect_continue: bool,
}

struct Conn {
    sock: TcpStream,
    tls: Option<Box<rustls::ServerConnection>>,
    remote: String,
    mode: Mode,
    inbuf: Vec<u8>,
    out: Vec<u8>,
    off: usize,
    /// an event is with the workers
    busy: bool,
    /// a complete event waiting for room in the queue
    waiting: Option<Ev>,
    head: Option<Head>,
    sent_continue: bool,
    req_start: Option<Instant>,
    last_io: Instant,
    last_write: Instant,
    close_after_flush: bool,
    /// the socket is gone; the record stays until the busy worker reports back
    dead: bool,
    peer_eof: bool,
    asm: ws::Assembler,
    ping_sent: Option<Instant>,
    close_sent: bool,
    close_delivered: bool,
    closing_since: Option<Instant>,
    /// HTTP: response sent with `Connection: close`, write side shut down; unread request
    /// bytes are drained until the peer closes (so it sees the response, not a reset)
    lingering: Option<Instant>,
    /// registered for writable events (only while output is pending)
    want_write: bool,
    /// reading stopped at the buffer limit: read again once a worker has consumed a request
    capped: bool,
}

enum Parsed {
    More,
    Bad(u16, String),
    Req(Head, Vec<u8>, usize),
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn header<'a>(h: &'a [(Vec<u8>, Vec<u8>)], name: &str) -> Option<&'a [u8]> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name.as_bytes())).map(|(_, v)| v.as_slice())
}

fn parse_head(buf: &[u8], cfg: &Config) -> Result<Option<Head>, (u16, String)> {
    let Some(end) = find(buf, b"\r\n\r\n") else {
        if buf.len() > cfg.max_head {
            return Err((431, "request header too large".into()));
        }
        return Ok(None);
    };
    if end > cfg.max_head {
        return Err((431, "request header too large".into()));
    }
    let head = &buf[..end];
    let mut lines = head.split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let first = lines.next().unwrap_or(b"");
    let mut parts = first.splitn(3, |&b| b == b' ');
    let a = parts.next().unwrap_or(b"").to_vec();
    let b = parts.next().unwrap_or(b"").to_vec();
    let c = parts.next().unwrap_or(b"").to_vec();
    if a.is_empty() || b.is_empty() || !c.starts_with(b"HTTP/1.") {
        return Err((400, format!("malformed request line: {}", String::from_utf8_lossy(first))));
    }
    let mut headers = Vec::new();
    for l in lines {
        if l.is_empty() {
            continue;
        }
        let Some(colon) = l.iter().position(|&x| x == b':') else {
            return Err((400, "malformed header line".into()));
        };
        headers.push((l[..colon].trim_ascii().to_vec(), l[colon + 1..].trim_ascii().to_vec()));
    }
    let chunked = header(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().windows(7).any(|w| w == b"chunked"));
    let length = if chunked {
        None
    } else {
        match header(&headers, "content-length") {
            Some(v) => match std::str::from_utf8(v).ok().and_then(|s| s.trim().parse::<usize>().ok()) {
                Some(n) => Some(n),
                None => return Err((400, "bad Content-Length".into())),
            },
            None => Some(0),
        }
    };
    if let Some(n) = length {
        if n > cfg.max_body {
            return Err((413, "body too large".into()));
        }
    }
    let expect_continue = header(&headers, "expect").is_some_and(|v| v.eq_ignore_ascii_case(b"100-continue"));
    Ok(Some(Head { start: [a, b, c], headers, head_len: end + 4, length, expect_continue }))
}

/// A chunked body starting at `at`: Ok(None) when incomplete, else (body, end offset).
fn parse_chunked(buf: &[u8], mut at: usize, max: usize) -> Result<Option<(Vec<u8>, usize)>, (u16, String)> {
    let mut body = Vec::new();
    loop {
        let Some(le) = find(&buf[at..], b"\r\n") else {
            if buf.len() - at > 4096 {
                return Err((400, "bad chunk header".into()));
            }
            return Ok(None);
        };
        let line = String::from_utf8_lossy(&buf[at..at + le]);
        let size_txt = line.split(';').next().unwrap_or("").trim().to_string();
        let Ok(size) = usize::from_str_radix(&size_txt, 16) else {
            return Err((400, format!("bad chunk size '{size_txt}'")));
        };
        at += le + 2;
        if size == 0 {
            // trailers until an empty line
            loop {
                let Some(p) = find(&buf[at..], b"\r\n") else { return Ok(None) };
                at += p + 2;
                if p == 0 {
                    return Ok(Some((body, at)));
                }
            }
        }
        if body.len() + size > max {
            return Err((413, "body too large".into()));
        }
        if buf.len() < at + size + 2 {
            return Ok(None);
        }
        body.extend_from_slice(&buf[at..at + size]);
        at += size + 2;
    }
}

fn push_event(sh: &Shared, ev: Ev) {
    if let Ev::Close { conn, .. } = ev {
        // a closing connection leaves its rooms before its handler runs (so counts are right)
        let mut rooms = sh.rooms.lock().unwrap_or_else(|e| e.into_inner());
        rooms.retain(|_, m| {
            m.remove(&conn);
            !m.is_empty()
        });
    }
    let mut q = sh.q.lock().unwrap_or_else(|e| e.into_inner());
    q.items.push_back((Instant::now(), ev));
    let wake = q.idle > 0;
    drop(q);
    if wake {
        sh.cv.notify_one();
    }
}

/// Hand an event to the workers, or park it while the queue is full.
fn dispatch(sh: &Shared, blocked: &mut VecDeque<u64>, c: &mut Conn, id: u64, ev: Ev) {
    let full = sh.q.lock().unwrap_or_else(|e| e.into_inner()).items.len() >= sh.cap;
    c.busy = true;
    if full || !blocked.is_empty() {
        c.waiting = Some(ev);
        blocked.push_back(id);
    } else {
        push_event(sh, ev);
    }
}

/// Protocol error on a WebSocket: deliver the close, send a close frame, hang up.
fn ws_fail(sh: &Shared, c: &mut Conn, id: u64, code: u16, why: &str) {
    c.inbuf.clear();
    c.close_sent = true;
    c.close_after_flush = true;
    c.closing_since = Some(Instant::now());
    if !c.close_delivered && !c.busy {
        c.close_delivered = true;
        push_event(sh, Ev::Close { conn: id, code, reason: why.to_string() });
    }
    c.out.extend_from_slice(&ws::encode(ws::OP_CLOSE, &ws::close_payload(code, why), None));
}

struct Loop {
    poll: Poll,
    listener: Option<TcpListener>,
    tls: Option<Arc<rustls::ServerConfig>>,
    cfg: Config,
    sh: Arc<Shared>,
    conns: HashMap<u64, Conn>,
    next_id: u64,
    /// connections whose complete event waits for room in the queue (FIFO)
    blocked: VecDeque<u64>,
    accept_paused: bool,
    stopping: Option<Instant>,
    scratch: Vec<u8>,
}

fn status_text(code: u16) -> &'static str {
    match code {
        400 => "Bad Request",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn error_response(code: u16, msg: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {code} {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nServer: firefly\r\nConnection: close\r\n\r\n{msg}",
        status_text(code),
        msg.len()
    )
    .into_bytes()
}

impl Loop {
    fn run(&mut self) {
        let mut events = Events::with_capacity(1024);
        let mut last_tick = Instant::now();
        loop {
            // requests are with the workers: their answers usually come within microseconds,
            // so look for them briefly before sleeping (saves a wake-up per request)
            if self.inflight() > 0 {
                let t = Instant::now();
                while self.sh.cmds.lock().unwrap_or_else(|e| e.into_inner()).is_empty() && t.elapsed() < Duration::from_micros(SPIN_US) {
                    std::thread::yield_now();
                }
            }
            self.sh.sleeping.store(true, Ordering::SeqCst);
            let pending = !self.sh.cmds.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
            let timeout = if pending { Duration::ZERO } else { Duration::from_millis(100) };
            let r = self.poll.poll(&mut events, Some(timeout));
            self.sh.sleeping.store(false, Ordering::SeqCst);
            if let Err(e) = r {
                if e.kind() != std::io::ErrorKind::Interrupted {
                    eprintln!("error: server event loop: {e}");
                    break;
                }
            }
            for ev in events.iter() {
                match ev.token() {
                    LISTENER => self.accept(),
                    WAKER => {}
                    Token(t) => {
                        let id = t as u64;
                        if ev.is_readable() || ev.is_read_closed() || ev.is_error() {
                            self.read(id);
                        }
                        if ev.is_writable() {
                            self.flush(id);
                        }
                        self.advance(id);
                        self.finish_if_done(id);
                    }
                }
            }
            self.commands();
            self.unblock();
            if self.accept_paused && self.conns.len() < self.sh_cap_conns() && self.stopping.is_none() {
                self.accept_paused = false;
                self.accept();
            }
            if last_tick.elapsed() >= Duration::from_millis(250) {
                last_tick = Instant::now();
                self.tick();
            }
            if let Some(t) = self.stopping {
                let busy = self.conns.values().any(|c| c.busy);
                if (self.conns.is_empty() && self.blocked.is_empty()) || (t.elapsed() > self.cfg.shutdown && !busy) || t.elapsed() > self.cfg.shutdown * 3 {
                    break;
                }
            }
        }
        // tear down whatever is left
        let ids: Vec<u64> = self.conns.keys().copied().collect();
        for id in ids {
            self.kill(id, 1001, "server shutting down");
            self.conns.remove(&id);
        }
        let mut q = self.sh.q.lock().unwrap_or_else(|e| e.into_inner());
        q.finished = true;
        drop(q);
        self.sh.cv.notify_all();
    }

    /// Events of this loop being handled by workers right now.
    fn inflight(&self) -> i64 {
        self.sh.inflight.load(Ordering::Relaxed)
    }

    fn sh_cap_conns(&self) -> usize {
        self.cfg.max_conns
    }

    fn accept(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        loop {
            if self.conns.len() >= self.cfg.max_conns {
                // backpressure: leave further connections in the kernel's backlog
                self.accept_paused = true;
                return;
            }
            let Some(l) = &self.listener else { return };
            match l.accept() {
                Ok((mut sock, addr)) => {
                    let _ = sock.set_nodelay(true);
                    let id = self.next_id;
                    self.next_id += 1;
                    if self.poll.registry().register(&mut sock, Token(id as usize), Interest::READABLE).is_err() {
                        continue;
                    }
                    let tls = match &self.tls {
                        Some(cfg) => match rustls::ServerConnection::new(cfg.clone()) {
                            Ok(c) => Some(Box::new(c)),
                            Err(_) => continue,
                        },
                        None => None,
                    };
                    let now = Instant::now();
                    self.conns.insert(
                        id,
                        Conn {
                            sock,
                            tls,
                            remote: addr.to_string(),
                            mode: Mode::Http,
                            inbuf: Vec::new(),
                            out: Vec::new(),
                            off: 0,
                            busy: false,
                            waiting: None,
                            head: None,
                            sent_continue: false,
                            req_start: None,
                            last_io: now,
                            last_write: now,
                            close_after_flush: false,
                            dead: false,
                            peer_eof: false,
                            asm: ws::Assembler::default(),
                            ping_sent: None,
                            close_sent: false,
                            close_delivered: false,
                            closing_since: None,
                            lingering: None,
                            want_write: false,
                            capped: false,
                        },
                    );
                    self.sh.open.fetch_add(1, Ordering::Relaxed);
                    self.sh.accepted.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                Err(e) if matches!(e.raw_os_error(), Some(23) | Some(24)) => {
                    // out of file descriptors: wait for connections to close
                    self.accept_paused = true;
                    return;
                }
                Err(_) => return,
            }
        }
    }

    /// Read everything available (bounded while a worker has the connection).
    fn read(&mut self, id: u64) {
        let limit = self.cfg.max_head + self.cfg.max_body.max(self.cfg.ws_max_msg) + 64;
        let Some(c) = self.conns.get_mut(&id) else { return };
        if c.dead {
            return;
        }
        if self.scratch.len() < 65536 {
            self.scratch.resize(65536, 0);
        }
        let scratch = &mut self.scratch;
        let mut fatal = false;
        let mut got = false;
        c.capped = false;
        while !c.peer_eof {
            if c.inbuf.len() > limit {
                c.capped = true;
                break;
            }
            if let Some(t) = c.tls.as_mut() {
                let n = match t.read_tls(&mut c.sock) {
                    Ok(0) => {
                        c.peer_eof = true;
                        0
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        fatal = true;
                        break;
                    }
                };
                if t.process_new_packets().is_err() {
                    // send the alert, then give up
                    let _ = t.write_tls(&mut c.sock);
                    fatal = true;
                    break;
                }
                loop {
                    match t.reader().read(scratch) {
                        Ok(0) => {
                            c.peer_eof = true;
                            break;
                        }
                        Ok(k) => {
                            c.inbuf.extend_from_slice(&scratch[..k]);
                            got = true;
                        }
                        Err(_) => break,
                    }
                }
                if n == 0 {
                    break;
                }
            } else {
                match c.sock.read(scratch) {
                    Ok(0) => {
                        c.peer_eof = true;
                        break;
                    }
                    Ok(n) => {
                        c.inbuf.extend_from_slice(&scratch[..n]);
                        got = true;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        fatal = true;
                        break;
                    }
                }
            }
        }
        if got {
            c.last_io = Instant::now();
        }
        if c.lingering.is_some() {
            c.inbuf.clear();
            if c.peer_eof || fatal {
                self.kill(id, 1000, "");
                return;
            }
        }
        let tls_out = c.tls.as_ref().is_some_and(|t| t.wants_write());
        if fatal {
            self.kill(id, 1006, "connection error");
        } else if tls_out {
            self.flush(id);
        }
    }

    fn pending_out(c: &Conn) -> usize {
        c.out.len() - c.off + c.tls.as_ref().map_or(0, |t| t.wants_write() as usize)
    }

    fn flush(&mut self, id: u64) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        if c.dead {
            return;
        }
        let mut fatal = false;
        loop {
            if let Some(t) = c.tls.as_mut() {
                if c.off < c.out.len() {
                    match t.writer().write(&c.out[c.off..]) {
                        Ok(n) => c.off += n,
                        Err(_) => {
                            fatal = true;
                            break;
                        }
                    }
                }
                if t.wants_write() {
                    match t.write_tls(&mut c.sock) {
                        Ok(_) => {
                            c.last_write = Instant::now();
                            continue;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            fatal = true;
                            break;
                        }
                    }
                }
                if c.off >= c.out.len() {
                    break;
                }
            } else {
                if c.off >= c.out.len() {
                    break;
                }
                match c.sock.write(&c.out[c.off..]) {
                    Ok(n) => {
                        c.off += n;
                        c.last_write = Instant::now();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        fatal = true;
                        break;
                    }
                }
            }
        }
        if c.off >= c.out.len() {
            c.out.clear();
            c.off = 0;
            if c.out.capacity() > 1 << 20 {
                c.out = Vec::new();
            }
        } else if c.off > 1 << 16 {
            c.out.drain(..c.off);
            c.off = 0;
        }
        let want = !fatal && Self::pending_out(c) > 0;
        if want != c.want_write {
            c.want_write = want;
            let i = if want { Interest::READABLE | Interest::WRITABLE } else { Interest::READABLE };
            let _ = self.poll.registry().reregister(&mut c.sock, Token(id as usize), i);
        }
        if fatal {
            self.kill(id, 1006, "connection error");
        }
    }

    fn write(&mut self, id: u64, data: &[u8]) {
        let max_out = self.cfg.max_out;
        let Some(c) = self.conns.get_mut(&id) else { return };
        if c.dead {
            return;
        }
        if c.out.len() - c.off == 0 {
            c.last_write = Instant::now();
        }
        c.out.extend_from_slice(data);
        if c.mode == Mode::Ws && c.out.len() - c.off > max_out {
            // a client that does not read: drop it rather than buffer without bound
            self.kill(id, 1008, "client too slow");
            return;
        }
        self.flush(id);
    }

    /// Close at once. WebSocket connections get their close event delivered (after the busy
    /// worker, if any, reported back).
    fn kill(&mut self, id: u64, code: u16, reason: &str) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        if !c.dead {
            c.dead = true;
            if let Some(t) = c.tls.as_mut() {
                t.send_close_notify();
                let _ = t.write_tls(&mut c.sock);
            }
            let _ = self.poll.registry().deregister(&mut c.sock);
            let _ = c.sock.shutdown(std::net::Shutdown::Both);
            self.sh.open.fetch_sub(1, Ordering::Relaxed);
            if c.mode == Mode::Ws {
                self.sh.ws_open.fetch_sub(1, Ordering::Relaxed);
                let mut rooms = self.sh.rooms.lock().unwrap_or_else(|e| e.into_inner());
                rooms.retain(|_, m| {
                    m.remove(&id);
                    !m.is_empty()
                });
            }
        }
        if c.mode == Mode::Ws && !c.close_delivered && !c.busy {
            c.close_delivered = true;
            let ev = Ev::Close { conn: id, code, reason: reason.to_string() };
            // close events bypass the queue limit so the program always learns about them
            push_event(&self.sh, ev);
        }
        if !c.busy {
            self.conns.remove(&id);
        }
    }

    fn push_event(&self, ev: Ev) {
        push_event(&self.sh, ev);
    }

    fn unblock(&mut self) {
        while let Some(&id) = self.blocked.front() {
            let full = {
                let q = self.sh.q.lock().unwrap_or_else(|e| e.into_inner());
                q.items.len() >= self.sh.cap
            };
            if full {
                return;
            }
            self.blocked.pop_front();
            if let Some(c) = self.conns.get_mut(&id) {
                if let Some(ev) = c.waiting.take() {
                    if c.dead {
                        c.busy = false;
                        let mode = c.mode;
                        let delivered = c.close_delivered;
                        if mode == Mode::Ws && !delivered {
                            c.close_delivered = true;
                            self.push_event(Ev::Close { conn: id, code: 1006, reason: "connection lost".into() });
                        }
                        self.conns.remove(&id);
                    } else {
                        self.push_event(ev);
                    }
                }
            }
        }
    }

    /// Parse and dispatch what the connection has buffered (when no worker has it).
    fn advance(&mut self, id: u64) {
        let mut kill: Option<(u16, String)> = None;
        {
            let Loop { conns, sh, blocked, cfg, stopping, .. } = self;
            let Some(c) = conns.get_mut(&id) else { return };
            loop {
                if c.dead || c.busy || c.close_after_flush {
                    break;
                }
                match c.mode {
                    Mode::Http => {
                        if c.inbuf.is_empty() {
                            c.req_start = None;
                            if c.peer_eof {
                                kill = Some((1006, "closed".into()));
                            }
                            break;
                        }
                        if stopping.is_some() && c.head.is_none() && c.req_start.is_none() {
                            kill = Some((1001, "shutdown".into()));
                            break;
                        }
                        if c.req_start.is_none() {
                            c.req_start = Some(Instant::now());
                        }
                        match Self::parse_request(c, cfg) {
                            Parsed::More => {
                                if c.head.as_ref().is_some_and(|h| h.expect_continue) && !c.sent_continue {
                                    c.sent_continue = true;
                                    c.out.extend_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
                                }
                                if c.peer_eof {
                                    kill = Some((1006, "closed in the middle of a request".into()));
                                }
                                break;
                            }
                            Parsed::Bad(code, msg) => {
                                c.close_after_flush = true;
                                c.inbuf.clear();
                                c.head = None;
                                c.out.extend_from_slice(&error_response(code, &msg));
                                break;
                            }
                            Parsed::Req(h, body, used) => {
                                c.inbuf.drain(..used);
                                c.sent_continue = false;
                                c.req_start = None;
                                let ev = Ev::Request { conn: id, remote: c.remote.clone(), tls: c.tls.is_some(), start: h.start, headers: h.headers, body };
                                dispatch(sh, blocked, c, id, ev);
                                break;
                            }
                        }
                    }
                    Mode::Ws => {
                        if c.close_delivered {
                            break;
                        }
                        let parsed = ws::parse(&c.inbuf, cfg.ws_max_msg, true).and_then(|r| match r {
                            None => Ok(None),
                            Some((f, used)) => {
                                c.inbuf.drain(..used);
                                c.asm.push(f, cfg.ws_max_msg).map(Some)
                            }
                        });
                        match parsed {
                            Ok(None) => {
                                if c.peer_eof {
                                    kill = Some((1006, "connection closed without a close frame".into()));
                                }
                                break;
                            }
                            Err((code, why)) => {
                                ws_fail(sh, c, id, code, why);
                                break;
                            }
                            Ok(Some(ws::Msg::None)) => {}
                            Ok(Some(ws::Msg::Pong)) => c.ping_sent = None,
                            Ok(Some(ws::Msg::Ping(p))) => c.out.extend_from_slice(&ws::encode(ws::OP_PONG, &p, None)),
                            Ok(Some(ws::Msg::Close(code, reason))) => {
                                c.close_delivered = true;
                                push_event(sh, Ev::Close { conn: id, code, reason });
                                if !c.close_sent {
                                    // echo the close, then hang up once it is out
                                    let echo = if code == 1005 || code == 1006 { 1000 } else { code };
                                    c.close_sent = true;
                                    c.close_after_flush = true;
                                    c.closing_since = Some(Instant::now());
                                    c.out.extend_from_slice(&ws::encode(ws::OP_CLOSE, &ws::close_payload(echo, ""), None));
                                } else {
                                    // our close was answered
                                    kill = Some((code, String::new()));
                                }
                                break;
                            }
                            Ok(Some(ws::Msg::Data(op, d))) => {
                                let ev = Ev::Msg { conn: id, binary: op == ws::OP_BINARY, data: d };
                                dispatch(sh, blocked, c, id, ev);
                                break;
                            }
                        }
                    }
                }
            }
        }
        if let Some((code, why)) = kill {
            self.kill(id, code, &why);
        } else {
            self.flush(id);
        }
    }

    fn parse_request(c: &mut Conn, cfg: &Config) -> Parsed {
        if c.head.is_none() {
            match parse_head(&c.inbuf, cfg) {
                Ok(None) => return Parsed::More,
                Ok(Some(h)) => c.head = Some(h),
                Err((code, m)) => return Parsed::Bad(code, m),
            }
        }
        let h = c.head.as_ref().unwrap();
        match h.length {
            Some(n) => {
                if c.inbuf.len() < h.head_len + n {
                    return Parsed::More;
                }
                let body = c.inbuf[h.head_len..h.head_len + n].to_vec();
                let used = h.head_len + n;
                Parsed::Req(c.head.take().unwrap(), body, used)
            }
            None => match parse_chunked(&c.inbuf, h.head_len, cfg.max_body) {
                Ok(None) => Parsed::More,
                Ok(Some((body, used))) => Parsed::Req(c.head.take().unwrap(), body, used),
                Err((code, m)) => Parsed::Bad(code, m),
            },
        }
    }

    /// Close connections whose last response went out with `Connection: close`.
    fn finish_if_done(&mut self, id: u64) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        if c.dead || !c.close_after_flush || Self::pending_out(c) > 0 || c.lingering.is_some() {
            return;
        }
        if c.mode == Mode::Http {
            if c.peer_eof {
                self.kill(id, 1000, "");
                return;
            }
            if let Some(t) = c.tls.as_mut() {
                t.send_close_notify();
                let _ = t.write_tls(&mut c.sock);
            }
            let _ = c.sock.shutdown(std::net::Shutdown::Write);
            c.lingering = Some(Instant::now());
            c.inbuf.clear();
            return;
        }
        if c.mode == Mode::Ws && c.closing_since.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) && !c.peer_eof {
            // wait (briefly) for the peer's close frame / FIN
            return;
        }
        self.kill(id, 1000, "");
    }

    fn commands(&mut self) {
        let cmds = std::mem::take(&mut *self.sh.cmds.lock().unwrap_or_else(|e| e.into_inner()));
        for cmd in cmds {
            match cmd {
                Cmd::Respond { conn, data, keep } => {
                    let Some(c) = self.conns.get_mut(&conn) else { continue };
                    c.busy = false;
                    if c.dead {
                        self.conns.remove(&conn);
                        continue;
                    }
                    if !keep || self.stopping.is_some() {
                        c.close_after_flush = true;
                    }
                    self.write(conn, &data);
                    if self.conns.get(&conn).is_some_and(|c| c.capped) {
                        self.read(conn);
                    }
                    self.advance(conn);
                    self.finish_if_done(conn);
                }
                Cmd::Upgrade { conn, data } => {
                    let Some(c) = self.conns.get_mut(&conn) else { continue };
                    if c.dead {
                        continue;
                    }
                    c.mode = Mode::Ws;
                    c.last_io = Instant::now();
                    self.sh.ws_open.fetch_add(1, Ordering::Relaxed);
                    self.write(conn, &data);
                }
                Cmd::Done { conn } => {
                    let Some(c) = self.conns.get_mut(&conn) else { continue };
                    c.busy = false;
                    if c.dead {
                        if c.mode == Mode::Ws && !c.close_delivered {
                            c.close_delivered = true;
                            self.push_event(Ev::Close { conn, code: 1006, reason: "connection lost".into() });
                        }
                        self.conns.remove(&conn);
                        continue;
                    }
                    if self.conns.get(&conn).is_some_and(|c| c.capped) {
                        self.read(conn);
                    }
                    self.advance(conn);
                    self.finish_if_done(conn);
                }
                Cmd::Send { conn, frame } => {
                    if self.conns.get(&conn).is_some_and(|c| c.mode == Mode::Ws && !c.close_sent && !c.dead) {
                        self.write(conn, &frame);
                    }
                }
                Cmd::Close { conn, code, reason } => {
                    let Some(c) = self.conns.get_mut(&conn) else { continue };
                    if c.dead || c.close_sent {
                        continue;
                    }
                    c.close_sent = true;
                    c.closing_since = Some(Instant::now());
                    c.close_after_flush = true;
                    let f = ws::encode(ws::OP_CLOSE, &ws::close_payload(code, &reason), None);
                    self.write(conn, &f);
                }
                Cmd::Broadcast { room, frame, except } => {
                    let ids: Vec<u64> = {
                        let rooms = self.sh.rooms.lock().unwrap_or_else(|e| e.into_inner());
                        rooms.get(&room).map(|m| m.iter().copied().filter(|&i| i != except).collect()).unwrap_or_default()
                    };
                    for id in ids {
                        if self.conns.get(&id).is_some_and(|c| c.mode == Mode::Ws && !c.close_sent && !c.dead) {
                            self.write(id, &frame);
                        }
                    }
                }
                Cmd::Stop => self.begin_stop(),
            }
        }
    }

    fn begin_stop(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        self.stopping = Some(Instant::now());
        self.sh.stopping.store(true, Ordering::SeqCst);
        if let Some(mut l) = self.listener.take() {
            let _ = self.poll.registry().deregister(&mut l);
        }
        let ids: Vec<u64> = self.conns.keys().copied().collect();
        for id in ids {
            let Some(c) = self.conns.get_mut(&id) else { continue };
            match c.mode {
                Mode::Http => {
                    if !c.busy && c.inbuf.is_empty() && c.waiting.is_none() {
                        self.kill(id, 1001, "");
                    }
                }
                Mode::Ws => {
                    if !c.close_sent && !c.dead {
                        c.close_sent = true;
                        c.closing_since = Some(Instant::now());
                        c.close_after_flush = true;
                        let f = ws::encode(ws::OP_CLOSE, &ws::close_payload(1001, "server shutting down"), None);
                        self.write(id, &f);
                    }
                }
            }
        }
    }

    /// Timeouts and WebSocket keep-alive pings.
    fn tick(&mut self) {
        let now = Instant::now();
        let cfg = self.cfg.clone();
        let mut kill: Vec<(u64, u16, &'static str, Option<Vec<u8>>)> = Vec::new();
        let mut ping: Vec<u64> = Vec::new();
        for (&id, c) in self.conns.iter_mut() {
            if c.dead {
                continue;
            }
            if c.lingering.is_some_and(|t| now.duration_since(t) > Duration::from_secs(2)) {
                kill.push((id, 1000, "", None));
                continue;
            }
            if c.lingering.is_some() {
                continue;
            }
            let out = Self::pending_out(c);
            if out > 0 && now.duration_since(c.last_write) > cfg.write {
                kill.push((id, 1006, "write timeout", None));
                continue;
            }
            if c.close_after_flush {
                if c.closing_since.is_some_and(|t| now.duration_since(t) > Duration::from_secs(5)) || (c.mode == Mode::Http && now.duration_since(c.last_write) > cfg.write) {
                    kill.push((id, 1006, "close timeout", None));
                } else if c.mode == Mode::Ws && out == 0 && c.closing_since.is_some_and(|t| now.duration_since(t) > Duration::from_secs(2)) {
                    kill.push((id, 1000, "", None));
                }
                continue;
            }
            if c.busy {
                continue;
            }
            match c.mode {
                Mode::Http => match c.req_start {
                    None => {
                        if c.inbuf.is_empty() && now.duration_since(c.last_io).max(Duration::ZERO) > cfg.idle && now.duration_since(c.last_write) > cfg.idle {
                            kill.push((id, 1000, "idle", None));
                        }
                    }
                    Some(t) => {
                        let limit = if c.head.is_some() { cfg.body } else { cfg.header };
                        if now.duration_since(t) > limit {
                            kill.push((id, 1000, "request timeout", Some(error_response(408, "request timeout"))));
                        }
                    }
                },
                Mode::Ws => {
                    let quiet = now.duration_since(c.last_io);
                    match c.ping_sent {
                        Some(t) if now.duration_since(t) > cfg.ws_ping => kill.push((id, 1006, "no pong", None)),
                        None if quiet > cfg.ws_ping => {
                            c.ping_sent = Some(now);
                            ping.push(id);
                        }
                        _ => {}
                    }
                }
            }
        }
        for id in ping {
            self.write(id, &ws::encode(ws::OP_PING, b"ff", None));
        }
        for (id, code, why, resp) in kill {
            if let Some(r) = resp {
                if let Some(c) = self.conns.get_mut(&id) {
                    c.close_after_flush = true;
                    c.inbuf.clear();
                    c.req_start = None;
                }
                self.write(id, &r);
                self.finish_if_done(id);
            } else {
                self.kill(id, code, why);
            }
        }
    }
}

// ---------------------------------------------------------------- handles

struct Core {
    sh: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

static CORES: Mutex<Option<HashMap<i64, Arc<Core>>>> = Mutex::new(None);
static NEXT: AtomicI64 = AtomicI64::new(1);
static TLS_CFGS: Mutex<Vec<Arc<rustls::ServerConfig>>> = Mutex::new(Vec::new());

thread_local! {
    static SRV_ERR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn set_err(s: impl Into<String>) {
    SRV_ERR.with(|e| *e.borrow_mut() = s.into());
}

fn core(h: i64) -> Option<Arc<Core>> {
    CORES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&h).cloned())
}

unsafe fn list_raw(l: i64) -> Vec<i64> {
    if l == 0 {
        return Vec::new();
    }
    let n = *(l as *const i64);
    let data = *((l + 16) as *const i64) as *const i64;
    (0..n as usize).map(|i| *data.add(i)).collect()
}

fn load_tls(cert: &str, key: &str) -> Result<rustls::ServerConfig, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert)
        .map_err(|e| format!("cannot read certificate file '{cert}': {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("bad certificate file '{cert}': {e}"))?;
    if certs.is_empty() {
        return Err(format!("no certificate in '{cert}'"));
    }
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("cannot read private key file '{key}': {e}"))?;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("bad certificate or key: {e}"))?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(cfg)
}

fn ev_list(ev: Ev) -> i64 {
    let l = firefly_list_new(1);
    let push = |b: &[u8]| {
        let s = mk_str(b);
        firefly_list_push(l, s);
    };
    match ev {
        Ev::Request { conn, remote, tls, start, headers, body } => {
            push(if tls { b"S" } else { b"R" });
            push(conn.to_string().as_bytes());
            push(remote.as_bytes());
            for p in &start {
                push(p);
            }
            for (k, v) in &headers {
                push(k);
                push(v);
            }
            push(&body);
        }
        Ev::Msg { conn, binary, data } => {
            push(if binary { b"B" } else { b"T" });
            push(conn.to_string().as_bytes());
            push(&data);
        }
        Ev::Close { conn, code, reason } => {
            push(b"C");
            push(conn.to_string().as_bytes());
            push(code.to_string().as_bytes());
            push(reason.as_bytes());
        }
    }
    l
}

crate::rt_functions! { table_server;
    fn firefly_net_srv_error() -> i64 {
        SRV_ERR.with(|e| mk_string(&e.borrow()))
    }
    // Load a PEM certificate chain and private key for HTTPS. Returns a handle (> 0) or -1.
    fn firefly_net_srv_tls(cert: i64, key: i64) -> i64 {
        let (c, k) = (text(cert).into_owned(), text(key).into_owned());
        match blocking(|| load_tls(&c, &k)) {
            Ok(cfg) => {
                let mut v = TLS_CFGS.lock().unwrap_or_else(|e| e.into_inner());
                v.push(Arc::new(cfg));
                v.len() as i64
            }
            Err(e) => {
                set_err(e);
                -1
            }
        }
    }
    // Start the event loop on a bound listener (from firefly_net_listen); `tls` is 0 or a
    // handle from firefly_net_srv_tls; `cfg` is the list of limits (see Config::from).
    fn firefly_net_srv_start(listener: i64, tls: i64, cfg: i64) -> i64 {
        let cfg = Config::from(&unsafe { list_raw(cfg) });
        let Some(std_l) = crate::net::take_listener(listener) else {
            set_err("not a listening socket");
            return -1;
        };
        let tls_cfg = if tls > 0 { TLS_CFGS.lock().unwrap_or_else(|e| e.into_inner()).get(tls as usize - 1).cloned() } else { None };
        let r = (|| -> std::io::Result<(Poll, TcpListener, Waker)> {
            std_l.set_nonblocking(true)?;
            let poll = Poll::new()?;
            let mut l = TcpListener::from_std(std_l);
            poll.registry().register(&mut l, LISTENER, Interest::READABLE)?;
            let waker = Waker::new(poll.registry(), WAKER)?;
            Ok((poll, l, waker))
        })();
        let (poll, l, waker) = match r {
            Ok(x) => x,
            Err(e) => {
                set_err(format!("cannot start the server: {e}"));
                return -1;
            }
        };
        let sh = Arc::new(Shared {
            q: Mutex::new(Queue { items: VecDeque::new(), idle: 0, finished: false }),
            cv: Condvar::new(),
            cmds: Mutex::new(Vec::new()),
            waker,
            cap: cfg.max_queue,
            rooms: Mutex::new(HashMap::new()),
            open: AtomicI64::new(0),
            ws_open: AtomicI64::new(0),
            accepted: AtomicI64::new(0),
            rejected: AtomicI64::new(0),
            done: Mutex::new(false),
            done_cv: Condvar::new(),
            stopping: AtomicBool::new(false),
            sleeping: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
        });
        let mut lp = Loop {
            poll,
            listener: Some(l),
            tls: tls_cfg,
            cfg,
            sh: sh.clone(),
            conns: HashMap::new(),
            next_id: 2,
            blocked: VecDeque::new(),
            accept_paused: false,
            stopping: None,
            scratch: Vec::new(),
        };
        let sh2 = sh.clone();
        let t = std::thread::Builder::new().name("firefly-http".into()).spawn(move || {
            lp.run();
            *sh2.done.lock().unwrap_or_else(|e| e.into_inner()) = true;
            sh2.done_cv.notify_all();
        });
        let t = match t {
            Ok(t) => t,
            Err(e) => {
                set_err(format!("cannot start the server thread: {e}"));
                return -1;
            }
        };
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        CORES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id, Arc::new(Core { sh, thread: Mutex::new(Some(t)) }));
        id
    }
    // Next event for a worker (waits): ["R"|"S", conn, remote, method, target, version,
    // name, value, ..., body] (S = over TLS), ["T"|"B", conn, data], ["C", conn, code, reason],
    // or ["X"] when the server has stopped.
    fn firefly_net_srv_next(h: i64) -> i64 {
        let Some(c) = core(h) else {
            let l = firefly_list_new(1);
            let s = mk_string("X");
            firefly_list_push(l, s);
            return l;
        };
        let ev = blocking(|| {
            let sh = &c.sh;
            let mut q = sh.q.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some((_, ev)) = q.items.pop_front() {
                    if !matches!(ev, Ev::Close { .. }) {
                        sh.inflight.fetch_add(1, Ordering::Relaxed);
                    }
                    let was_full = q.items.len() + 1 >= sh.cap;
                    drop(q);
                    if was_full {
                        // the loop may have connections waiting for room
                        let _ = sh.waker.wake();
                    }
                    return Some(ev);
                }
                if q.finished {
                    return None;
                }
                // a little patience before sleeping: under load the next event is close
                drop(q);
                let t = std::time::Instant::now();
                while t.elapsed() < Duration::from_micros(SPIN_US) {
                    std::thread::yield_now();
                    if !sh.q.lock().unwrap_or_else(|e| e.into_inner()).items.is_empty() {
                        break;
                    }
                }
                q = sh.q.lock().unwrap_or_else(|e| e.into_inner());
                if !q.items.is_empty() || q.finished {
                    continue;
                }
                q.idle += 1;
                q = sh.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                q.idle -= 1;
            }
        });
        match ev {
            Some(ev) => ev_list(ev),
            None => {
                let l = firefly_list_new(1);
                let s = mk_string("X");
                firefly_list_push(l, s);
                l
            }
        }
    }
    fn firefly_net_srv_respond(h: i64, conn: i64, data: i64, keep: i64) {
        if let Some(c) = core(h) {
            c.sh.inflight.fetch_sub(1, Ordering::Relaxed);
            c.sh.cmd(Cmd::Respond { conn: conn as u64, data: bytes(data).to_vec(), keep: keep != 0 });
        }
    }
    // Switch a connection to WebSocket after writing `data` (the 101 response). The worker
    // keeps the connection until firefly_net_srv_done.
    fn firefly_net_srv_upgrade(h: i64, conn: i64, data: i64) {
        if let Some(c) = core(h) {
            c.sh.cmd(Cmd::Upgrade { conn: conn as u64, data: bytes(data).to_vec() });
        }
    }
    fn firefly_net_srv_done(h: i64, conn: i64) {
        if let Some(c) = core(h) {
            c.sh.inflight.fetch_sub(1, Ordering::Relaxed);
            c.sh.cmd(Cmd::Done { conn: conn as u64 });
        }
    }
    fn firefly_net_srv_ws_accept(key: i64) -> i64 {
        mk_string(&ws::accept_key(&text(key)))
    }
    fn firefly_net_srv_ws_send(h: i64, conn: i64, data: i64, binary: i64) {
        if let Some(c) = core(h) {
            let f = ws::encode(if binary != 0 { ws::OP_BINARY } else { ws::OP_TEXT }, bytes(data), None);
            c.sh.cmd(Cmd::Send { conn: conn as u64, frame: f });
        }
    }
    fn firefly_net_srv_ws_ping(h: i64, conn: i64) {
        if let Some(c) = core(h) {
            c.sh.cmd(Cmd::Send { conn: conn as u64, frame: ws::encode(ws::OP_PING, b"", None) });
        }
    }
    fn firefly_net_srv_ws_close(h: i64, conn: i64, code: i64, reason: i64) {
        if let Some(c) = core(h) {
            c.sh.cmd(Cmd::Close { conn: conn as u64, code: code.clamp(1000, 4999) as u16, reason: text(reason).into_owned() });
        }
    }
    fn firefly_net_srv_ws_join(h: i64, conn: i64, room: i64) {
        if let Some(c) = core(h) {
            c.sh.rooms.lock().unwrap_or_else(|e| e.into_inner()).entry(text(room).into_owned()).or_default().insert(conn as u64);
        }
    }
    fn firefly_net_srv_ws_leave(h: i64, conn: i64, room: i64) {
        if let Some(c) = core(h) {
            let mut rooms = c.sh.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let r = text(room).into_owned();
            if let Some(m) = rooms.get_mut(&r) {
                m.remove(&(conn as u64));
                if m.is_empty() {
                    rooms.remove(&r);
                }
            }
        }
    }
    fn firefly_net_srv_room_size(h: i64, room: i64) -> i64 {
        core(h).map(|c| c.sh.rooms.lock().unwrap_or_else(|e| e.into_inner()).get(text(room).as_ref()).map_or(0, |m| m.len() as i64)).unwrap_or(0)
    }
    // Send to every connection in `room` except `except` (0: none). The frame is encoded once.
    fn firefly_net_srv_ws_broadcast(h: i64, room: i64, data: i64, binary: i64, except: i64) {
        if let Some(c) = core(h) {
            let f = ws::encode(if binary != 0 { ws::OP_BINARY } else { ws::OP_TEXT }, bytes(data), None);
            c.sh.cmd(Cmd::Broadcast { room: text(room).into_owned(), frame: Arc::new(f), except: except as u64 });
        }
    }
    // Graceful stop: no new connections; idle ones close; requests in progress finish (up to
    // the shutdown timeout); WebSockets get a 1001 close.
    fn firefly_net_srv_stop(h: i64) {
        if let Some(c) = core(h) {
            c.sh.cmd(Cmd::Stop);
        }
    }
    // Wait until the event loop has finished.
    fn firefly_net_srv_wait(h: i64) {
        let Some(c) = core(h) else { return };
        blocking(|| {
            let mut d = c.sh.done.lock().unwrap_or_else(|e| e.into_inner());
            while !*d {
                d = c.sh.done_cv.wait(d).unwrap_or_else(|e| e.into_inner());
            }
            if let Some(t) = c.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = t.join();
            }
        });
    }
    // True when every worker is busy and events are waiting (the pool may grow).
    fn firefly_net_srv_saturated(h: i64) -> i64 {
        let waiting = core(h).is_some_and(|c| {
            let q = c.sh.q.lock().unwrap_or_else(|e| e.into_inner());
            // an event has waited for a worker for a while (not just a momentary burst)
            q.idle == 0 && q.items.front().is_some_and(|(t, _)| t.elapsed() > Duration::from_millis(5))
        });
        // more threads only help when the busy ones are blocked (database, sleep, I/O), not
        // when they compete for the CPUs
        static CPUS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        (waiting && crate::thread::running_count() < *CPUS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))) as i64
    }
    fn firefly_net_srv_free(h: i64) {
        CORES.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|m| m.remove(&h));
    }
    // [open connections, open WebSockets, accepted so far, queued events, stopping]
    fn firefly_net_srv_stats(h: i64) -> i64 {
        let l = firefly_list_new(1);
        if let Some(c) = core(h) {
            let q = c.sh.q.lock().unwrap_or_else(|e| e.into_inner()).items.len() as i64;
            for v in [c.sh.open.load(Ordering::Relaxed), c.sh.ws_open.load(Ordering::Relaxed), c.sh.accepted.load(Ordering::Relaxed), q, c.sh.stopping.load(Ordering::Relaxed) as i64, c.sh.rejected.load(Ordering::Relaxed)] {
                firefly_list_push(l, v);
            }
        }
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_parsing() {
        let cfg = Config::from(&[1000]);
        let raw = b"POST /x?a=1 HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext\r\npedia\r\n0\r\n\r\nGET / HTTP/1.1\r\n";
        let h = parse_head(raw, &cfg).unwrap().unwrap();
        assert_eq!(h.start[1], b"/x?a=1");
        assert!(h.length.is_none());
        let (body, end) = parse_chunked(raw, h.head_len, 1000).unwrap().unwrap();
        assert_eq!(body, b"Wikipedia");
        assert!(raw[end..].starts_with(b"GET /"));
        assert!(parse_chunked(&raw[..raw.len() - 25], h.head_len, 1000).unwrap().is_none());
        assert!(parse_head(b"GET / HTTP/1.1\r\nHost: x\r\n", &cfg).unwrap().is_none());
        assert_eq!(parse_head(b"BLAH\r\n\r\n", &cfg).err().unwrap().0, 400);
        assert_eq!(parse_head(b"POST / HTTP/1.1\r\nContent-Length: 5000\r\n\r\n", &cfg).err().unwrap().0, 413);
    }
}
