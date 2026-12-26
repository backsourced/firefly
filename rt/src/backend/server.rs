//! The event-driven I/O core of the HTTP server (`Server` in std/http.ffx).
//!
//! The connections of a server are spread over a few event loops (`Shard`, one per CPU at
//! most), each a `mio` poll (epoll / kqueue / IOCP) with its connections: it reads, does TLS
//! (rustls), parses HTTP/1.1 requests and WebSocket frames, enforces limits and timeouts and
//! writes responses. A loop never touches the Firefly heap.
//!
//! The loops have no threads of their own: a Firefly worker thread that has nothing to do
//! takes a free loop (`Shard::lp` is its lock) and runs it (`firefly_net_srv_next`). When a
//! request arrives the same thread leaves the loop, runs the handler and writes the response
//! itself, so a short request never changes threads. If the handler takes long, others step
//! in: another worker takes over the loop at once if recent handlers were slow, else the
//! `sentry` thread notices within a millisecond, wakes a worker, and looks after the loop
//! itself while every worker is busy. So thousands of idle keep-alive or WebSocket
//! connections cost a few kilobytes each and no thread.
//!
//! What other threads want from a loop (a WebSocket message, a broadcast) is done directly
//! when the loop is free, else handed over through its command list and a `mio::Waker`.
//!
//! Ordering: a connection has at most one event with the workers at a time (`busy`); the next
//! pipelined request or WebSocket message is parsed only after the worker answered (HTTP) or
//! reported `done` (WebSocket). Backpressure: when the queue is full, connections with a complete
//! request wait (and are not read further); at `max_conns` open connections the server stops
//! accepting. Not available on wasm32.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::thread::blocking;
use crate::backend::flow::Flow;
use crate::backend::h2::{self, H2};
use crate::backend::ws;
use mio::net::{TcpListener, TcpStream};
use mio::{Events, Interest, Poll, Token, Waker};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const LISTENER: Token = Token(0);
/// The sentry looks at the loops this often while requests are being handled...
const SENTRY_TICK: Duration = Duration::from_millis(1);
/// ...and sleeps after this many ticks without anything to look after.
const SENTRY_QUIET: u32 = 50;
/// A handler that takes longer than this is slow: the loop is handed on when it starts.
const SLOW_US: u64 = 200;
/// The low bits of a connection id are the number of its loop.
const SHARD_BITS: u32 = 8;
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
    workers: usize,
    http2: bool,
    /// largest streamed request body, 0 for no limit
    max_upload: usize,
    /// routes whose handler reads the body itself: method and parts of the path
    streamed: Vec<(String, Vec<String>)>,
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
            workers: g(12, 8) as usize,
            http2: v.get(13).is_none_or(|&x| x != 0),
            max_upload: g(14, 0) as usize,
            streamed: Vec::new(),
        }
    }

    /// Does the handler of this request want to read the body itself? (As `__route_match`.)
    fn streams(&self, method: &[u8], target: &[u8]) -> bool {
        self.streamed.iter().any(|(m, pat)| {
            let path = target.split(|&b| b == b'?').next().unwrap_or(b"");
            let mut segs = path.split(|&b| b == b'/').filter(|s| !s.is_empty());
            method.eq_ignore_ascii_case(m.as_bytes())
                && {
                    let mut rest = false;
                    pat.iter().all(|p| {
                        rest |= p.starts_with('*');
                        rest || segs.next().is_some_and(|s| p.starts_with(':') || p.as_bytes() == s)
                    }) && (rest || segs.next().is_none())
                }
        })
    }
}

/// An event for the Firefly workers.
enum Ev {
    Request { conn: u64, remote: Arc<str>, tls: bool, head: Vec<u8>, spans: Vec<Span>, body: Vec<u8>, streamed: bool },
    Msg { conn: u64, binary: bool, data: Vec<u8> },
    Close { conn: u64, code: u16, reason: String },
}

/// Part of a request head: start and end.
type Span = (u32, u32);

/// Commands to an event loop.
enum Cmd {
    /// A new connection (accepted by the first loop).
    Adopt { sock: TcpStream, addr: std::net::SocketAddr },
    Respond { conn: u64, data: Vec<u8>, keep: bool },
    /// An answer in pieces: its head (HTTP/1.1 without the empty line), data, the end.
    Begin { conn: u64, head: Vec<u8>, how: Framing },
    Data { conn: u64, data: Vec<u8> },
    End { conn: u64, keep: bool },
    /// The handler has read `n` bytes of the request body.
    Read { conn: u64, n: usize },
    Upgrade { conn: u64, data: Vec<u8> },
    Done { conn: u64 },
    Send { conn: u64, frame: Vec<u8> },
    Close { conn: u64, code: u16, reason: String },
    Broadcast { room: String, frame: Arc<Vec<u8>>, except: u64 },
    Stop,
}

/// How the end of a streamed answer shows in HTTP/1.1.
#[derive(Clone, Copy, PartialEq)]
enum Framing {
    /// by its length, which the head tells
    Plain,
    Chunked,
    /// no body at all (answer to HEAD)
    Nothing,
}

/// A request body that is handed on as it arrives.
struct Upload {
    flow: Arc<Flow>,
    /// Some(n): so many bytes to come; None: chunked
    left: Option<u64>,
    /// chunked: what is left of the current chunk, with its line end
    chunk: u64,
    /// chunked: the last chunk was there, now trailers
    tail: bool,
    /// all bytes so far, and how many there may be
    got: u64,
    max: u64,
    done: bool,
}

/// Don't begin the next request of a connection while more than this is waiting to be sent on it.
const OUT_AHEAD: usize = 256 << 10;

/// Stop reading a streamed body when the handler is this far behind.
const UPLOAD_AHEAD: usize = 256 << 10;

/// One event loop: its connections, the events they produced and what others want from it.
struct Shard {
    /// the loop; whoever holds the lock runs it
    lp: Mutex<Loop>,
    q: Mutex<VecDeque<(Instant, Ev)>>,
    cmds: Mutex<Vec<Cmd>>,
    has_cmds: AtomicBool,
    waker: Waker,
    /// whoever runs the loop is (about to be) blocked in poll
    sleeping: AtomicBool,
    /// when the loop was last left, in microseconds since the start of the server
    left: AtomicU64,
    /// recent handlers of this loop's requests were slow
    slow: AtomicBool,
    conns: AtomicUsize,
    done: AtomicBool,
}

struct Shared {
    shards: std::sync::OnceLock<Vec<Shard>>,
    start: Instant,
    /// events in all queues
    queued: AtomicUsize,
    cap: usize,
    /// workers that wait because every loop is taken
    idle: Mutex<()>,
    idle_n: AtomicUsize,
    cv: Condvar,
    sentry: std::sync::OnceLock<std::thread::Thread>,
    sentry_asleep: AtomicBool,
    rooms: Mutex<HashMap<String, BTreeSet<u64>>>,
    /// requests with a streamed body or answer
    flows: Mutex<HashMap<u64, Arc<Flow>>>,
    open: AtomicI64,
    ws_open: AtomicI64,
    accepted: AtomicI64,
    rejected: AtomicI64,
    /// loops still running
    live: AtomicUsize,
    /// all loops have ended: workers return once the queues are empty
    finished: AtomicBool,
    done: Mutex<bool>,
    done_cv: Condvar,
    stopping: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn try_lock<T>(m: &Mutex<T>) -> Option<std::sync::MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

impl Shared {
    fn new(cap: usize, n: usize) -> Shared {
        Shared {
            shards: std::sync::OnceLock::new(),
            start: Instant::now(),
            queued: AtomicUsize::new(0),
            cap,
            idle: Mutex::new(()),
            idle_n: AtomicUsize::new(0),
            cv: Condvar::new(),
            sentry: std::sync::OnceLock::new(),
            sentry_asleep: AtomicBool::new(false),
            rooms: Mutex::new(HashMap::new()),
            flows: Mutex::new(HashMap::new()),
            open: AtomicI64::new(0),
            ws_open: AtomicI64::new(0),
            accepted: AtomicI64::new(0),
            rejected: AtomicI64::new(0),
            live: AtomicUsize::new(n),
            finished: AtomicBool::new(false),
            done: Mutex::new(false),
            done_cv: Condvar::new(),
            stopping: AtomicBool::new(false),
        }
    }

    fn shards(&self) -> &[Shard] {
        self.shards.get().map_or(&[], |v| v.as_slice())
    }

    fn shard(&self, conn: u64) -> Option<&Shard> {
        self.shards().get((conn & ((1 << SHARD_BITS) - 1)) as usize)
    }

    fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    /// Have a loop carry out a command: right here if nobody runs it.
    fn cmd(&self, s: &Shard, c: Cmd) {
        {
            let mut v = lock(&s.cmds);
            v.push(c);
            s.has_cmds.store(true, Ordering::SeqCst);
        }
        self.drain(s);
    }

    fn to_conn(&self, conn: i64, c: Cmd) {
        if let Some(s) = self.shard(conn as u64) {
            self.cmd(s, c);
        }
    }

    /// Carry out waiting commands, or make sure that whoever has the loop does.
    fn drain(&self, s: &Shard) {
        while s.has_cmds.load(Ordering::SeqCst) {
            match try_lock(&s.lp) {
                Some(mut lp) => {
                    lp.commands();
                    self.leave(s);
                }
                None => {
                    // the holder looks again after leaving the loop; it only has to be woken
                    // when it sleeps
                    if s.sleeping.load(Ordering::SeqCst) {
                        let _ = s.waker.wake();
                    }
                    return;
                }
            }
        }
    }

    /// Note that a loop is (about to be) without a thread, so the sentry must be awake.
    fn leave(&self, s: &Shard) {
        s.left.store(self.now_us(), Ordering::SeqCst);
        if self.sentry_asleep.load(Ordering::SeqCst) {
            if let Some(t) = self.sentry.get() {
                t.unpark();
            }
        }
    }

    /// Get one more worker to look for work, if one is free.
    fn summon(&self) -> bool {
        if self.idle_n.load(Ordering::SeqCst) > 0 {
            let _g = lock(&self.idle);
            self.cv.notify_one();
            return true;
        }
        false
    }

    /// Like `summon`, but also fetches a worker that waits in some other loop.
    fn summon_any(&self) {
        if !self.summon() {
            if let Some(s) = self.shards().iter().find(|s| s.sleeping.load(Ordering::SeqCst)) {
                let _ = s.waker.wake();
            }
        }
    }

    fn pop(&self, s: &Shard) -> Option<Ev> {
        let (_, ev) = lock(&s.q).pop_front()?;
        let before = self.queued.fetch_sub(1, Ordering::SeqCst);
        if before >= self.cap {
            // loops may have connections waiting for room
            for s in self.shards() {
                let _ = s.waker.wake();
            }
        }
        Some(ev)
    }

    /// The next event for a worker whose last loop was `pref`; None: the server has ended.
    fn next(&self, pref: &mut usize) -> Option<(usize, Ev)> {
        let shards = self.shards();
        let n = shards.len();
        loop {
            if self.queued.load(Ordering::SeqCst) > 0 {
                for i in 0..n {
                    let k = (*pref + i) % n;
                    if let Some(ev) = self.pop(&shards[k]) {
                        *pref = k;
                        self.leave(&shards[k]);
                        if shards[k].slow.load(Ordering::Relaxed) {
                            // this one will take a while: somebody else goes on here
                            if self.queued.load(Ordering::SeqCst) > 0 {
                                self.summon_any();
                            } else {
                                self.summon();
                            }
                        }
                        return Some((k, ev));
                    }
                }
            }
            if self.finished.load(Ordering::SeqCst) {
                if self.queued.load(Ordering::SeqCst) == 0 {
                    return None;
                }
                continue;
            }
            let mut ran = false;
            for i in 0..n {
                let k = (*pref + i) % n;
                let s = &shards[k];
                if s.done.load(Ordering::SeqCst) {
                    continue;
                }
                if let Some(mut lp) = try_lock(&s.lp) {
                    lp.turn(s, Duration::from_millis(250));
                    drop(lp);
                    self.leave(s);
                    self.drain(s);
                    *pref = k;
                    ran = true;
                    break;
                }
            }
            if ran {
                continue;
            }
            let g = lock(&self.idle);
            self.idle_n.fetch_add(1, Ordering::SeqCst);
            if self.queued.load(Ordering::SeqCst) == 0 && !self.finished.load(Ordering::SeqCst) {
                drop(self.cv.wait(g).unwrap_or_else(|e| e.into_inner()));
            } else {
                drop(g);
            }
            self.idle_n.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// The sentry thread: looks after loops whose worker is still in a handler.
    fn watch(&self) {
        let _ = self.sentry.set(std::thread::current());
        let mut quiet = 0;
        let mut waited = false;
        while !self.finished.load(Ordering::SeqCst) {
            std::thread::sleep(SENTRY_TICK);
            let mut calm = !self.stopping.load(Ordering::SeqCst);
            for s in self.shards() {
                if s.done.load(Ordering::SeqCst) || s.sleeping.load(Ordering::SeqCst) {
                    continue;
                }
                if self.now_us().saturating_sub(s.left.load(Ordering::SeqCst)) < 500 {
                    calm = false;
                    continue;
                }
                if let Some(mut lp) = try_lock(&s.lp) {
                    calm = false;
                    lp.turn(s, Duration::ZERO);
                    drop(lp);
                    self.drain(s);
                    self.summon();
                }
            }
            let queued = self.queued.load(Ordering::SeqCst) > 0;
            if queued {
                calm = false;
                if waited {
                    self.summon_any();
                }
            }
            waited = queued;
            quiet = if calm { quiet + 1 } else { 0 };
            if quiet >= SENTRY_QUIET {
                quiet = 0;
                self.sentry_asleep.store(true, Ordering::SeqCst);
                let covered = self.shards().iter().all(|s| s.done.load(Ordering::SeqCst) || s.sleeping.load(Ordering::SeqCst));
                if covered && self.queued.load(Ordering::SeqCst) == 0 && !self.stopping.load(Ordering::SeqCst) {
                    std::thread::park();
                }
                self.sentry_asleep.store(false, Ordering::SeqCst);
            }
        }
        *lock(&self.done) = true;
        self.done_cv.notify_all();
    }
}

/// What arrived on a connection and was not worked off yet. Taking a few bytes off the front moves
/// a position; the rest is only copied down once as much was taken as is left. (Copying it every time
/// lets one client with many tiny messages in one send keep the loop, and so everybody, waiting.)
#[derive(Default)]
struct Inbuf {
    v: Vec<u8>,
    at: usize,
}

impl std::ops::Deref for Inbuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.v[self.at..]
    }
}

impl Inbuf {
    fn add(&mut self, b: &[u8]) {
        self.v.extend_from_slice(b);
    }
    fn consume(&mut self, n: usize) {
        self.at += n;
        if self.at >= self.v.len() {
            self.clear();
        } else if self.at >= 4096 && self.at >= self.v.len() - self.at {
            self.v.drain(..self.at);
            self.at = 0;
        }
    }
    fn clear(&mut self) {
        self.v.clear();
        self.at = 0;
    }
    /// Take out what lies between.
    fn cut(&mut self, a: usize, b: usize) {
        self.v.drain(self.at + a..self.at + b);
    }
    /// Everything, leaving nothing.
    fn take(&mut self) -> Vec<u8> {
        self.v.drain(..self.at);
        self.at = 0;
        std::mem::take(&mut self.v)
    }
}

/// A chunked body that is arriving: where the next chunk begins and what came before it.
struct Chunks {
    at: usize,
    body: Vec<u8>,
    /// the last chunk was there, now trailers: how many bytes of them
    tail: Option<usize>,
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Http,
    H2,
    Ws,
}

struct Head {
    /// method, target, version, then name and value of each header
    spans: Vec<Span>,
    head_len: usize,
    /// Some(n): Content-Length; None: chunked
    length: Option<usize>,
    expect_continue: bool,
    /// the handler reads the body
    streamed: bool,
}

struct Conn {
    sock: TcpStream,
    tls: Option<Box<rustls::ServerConnection>>,
    remote: Arc<str>,
    mode: Mode,
    inbuf: Inbuf,
    out: Vec<u8>,
    off: usize,
    /// an event is with the workers
    busy: bool,
    /// a complete event waiting for room in the queue
    waiting: Option<Ev>,
    head: Option<Head>,
    chunks: Option<Chunks>,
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
    h2: Option<Box<H2>>,
    upload: Option<Upload>,
    /// an answer in pieces
    answer: Option<(Arc<Flow>, Framing)>,
}

enum Parsed {
    More,
    Bad(u16, String),
    Req(Head, Vec<u8>, usize),
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    memchr::memmem::find(h, n)
}

fn header<'a>(buf: &'a [u8], spans: &[Span], name: &str) -> Option<&'a [u8]> {
    spans[3..].chunks_exact(2).find(|p| part(buf, p[0]).eq_ignore_ascii_case(name.as_bytes())).map(|p| part(buf, p[1]))
}

fn part(buf: &[u8], (a, b): Span) -> &[u8] {
    &buf[a as usize..b as usize]
}

/// Where `sub`, a part of `buf`, is.
fn span(buf: &[u8], sub: &[u8]) -> Span {
    let a = sub.as_ptr() as usize - buf.as_ptr() as usize;
    (a as u32, (a + sub.len()) as u32)
}

/// The size line of a chunk, `1a` or `1a;name=value`. Nothing else is accepted: when a proxy and
/// this server read a length differently, one request can be hidden in another.
pub fn chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line.split(|&b| b == b';').next()?.trim_ascii_end();
    if digits.is_empty() || digits.len() > 15 || !digits.iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

/// A length in decimal digits only (`parse` alone would take `+5` too).
pub fn decimal(v: &[u8]) -> Option<usize> {
    if v.is_empty() || !v.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    std::str::from_utf8(v).ok()?.parse().ok()
}

/// Names of headers and methods hold only these.
fn is_token(name: &[u8]) -> bool {
    !name.is_empty() && name.iter().all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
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
    let bad = |why: &str| Err((400, why.to_string()));
    if head.iter().enumerate().any(|(i, &b)| b == 0 || b == b'\n' && (i == 0 || head[i - 1] != b'\r') || b == b'\r' && head.get(i + 1) != Some(&b'\n')) {
        return bad("a control character or a line end that is not CR LF in the header");
    }
    let mut at = 0;
    let mut lines = memchr::memchr_iter(b'\n', head).chain(std::iter::once(head.len())).map(|e| {
        let l = &head[at..e];
        at = e + 1;
        l.strip_suffix(b"\r").unwrap_or(l)
    });
    let first = lines.next().unwrap_or(b"");
    let mut parts = first.splitn(3, |&b| b == b' ');
    let a = parts.next().unwrap_or(b"");
    let b = parts.next().unwrap_or(b"");
    let c = parts.next().unwrap_or(b"");
    // (the target goes into logs: no control characters, which can write to a terminal)
    if !is_token(a) || b.is_empty() || b.iter().any(|b| b.is_ascii_control()) || c != b"HTTP/1.1" && c != b"HTTP/1.0" {
        return Err((400, format!("malformed request line: {}", String::from_utf8_lossy(first))));
    }
    let mut spans = Vec::with_capacity(32);
    spans.extend([span(buf, a), span(buf, b), if c.is_empty() { (0, 0) } else { span(buf, c) }]);
    for l in lines {
        let Some(colon) = memchr::memchr(b':', l).filter(|&p| is_token(&l[..p])) else {
            return bad("malformed header line");
        };
        spans.push(span(buf, &l[..colon]));
        spans.push(span(buf, l[colon + 1..].trim_ascii()));
    }
    // what says where the body ends must be there once, and only one way of saying it
    let count = |name: &str| spans[3..].chunks_exact(2).filter(|p| part(buf, p[0]).eq_ignore_ascii_case(name.as_bytes())).count();
    let (hosts, lengths, encodings) = (count("host"), count("content-length"), count("transfer-encoding"));
    if hosts > 1 || hosts == 0 && c == b"HTTP/1.1" {
        return bad("a request needs one Host header");
    }
    if lengths + encodings > 1 {
        return bad("more than one length for the body");
    }
    let length = if encodings == 1 {
        if c == b"HTTP/1.0" {
            return bad("HTTP/1.0 has no Transfer-Encoding");
        }
        if !header(buf, &spans, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case(b"chunked")) {
            return Err((501, "the only Transfer-Encoding this server reads is chunked".into()));
        }
        None
    } else {
        match header(buf, &spans, "content-length").map(decimal) {
            Some(None) => return bad("bad Content-Length"),
            n => Some(n.flatten().unwrap_or(0)),
        }
    };
    let streamed = length != Some(0) && !cfg.streamed.is_empty() && cfg.streams(a, b);
    let max = if !streamed { cfg.max_body } else if cfg.max_upload == 0 { usize::MAX } else { cfg.max_upload };
    if length.is_some_and(|n| n > max) {
        return Err((413, "body too large".into()));
    }
    let expect_continue = header(buf, &spans, "expect").is_some_and(|v| v.eq_ignore_ascii_case(b"100-continue"));
    Ok(Some(Head { spans, head_len: end + 4, length, expect_continue, streamed }))
}

/// Bytes of trailers behind a chunked body. (Nothing here uses them.)
const MOST_TRAILERS: usize = 16 << 10;

/// Go on reading a chunked body, from where the last call stopped: Ok(None) when it is not complete,
/// else where it ends.
fn read_chunks(buf: &[u8], c: &mut Chunks, max: usize) -> Result<Option<usize>, (u16, String)> {
    loop {
        let rest = &buf[c.at..];
        let Some(le) = find(rest, b"\r\n") else {
            if rest.len() > 4096 {
                return Err((400, "bad chunk header".into()));
            }
            return Ok(None);
        };
        if let Some(n) = &mut c.tail {
            // trailers until an empty line
            c.at += le + 2;
            if le == 0 {
                return Ok(Some(c.at));
            }
            *n += le + 2;
            if *n > MOST_TRAILERS {
                return Err((431, "the trailers of the body are too large".into()));
            }
            continue;
        }
        let Some(size) = chunk_size(&rest[..le]).and_then(|n| usize::try_from(n).ok()) else {
            return Err((400, "bad chunk size".into()));
        };
        if size == 0 {
            c.at += le + 2;
            c.tail = Some(0);
            continue;
        }
        if size > max - c.body.len() {
            return Err((413, "body too large".into()));
        }
        let data = &rest[le + 2..];
        if data.len() < size + 2 {
            return Ok(None);
        }
        if &data[size..size + 2] != b"\r\n" {
            return Err((400, "a chunk is longer than its size".into()));
        }
        c.body.extend_from_slice(&data[..size]);
        c.at += le + 2 + size + 2;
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
    let conn = match ev {
        Ev::Request { conn, .. } | Ev::Msg { conn, .. } | Ev::Close { conn, .. } => conn,
    };
    if let Some(s) = sh.shard(conn) {
        // count first: a worker that sees 0 may go to sleep
        sh.queued.fetch_add(1, Ordering::SeqCst);
        lock(&s.q).push_back((Instant::now(), ev));
    }
}

/// Hand an event to the workers, or park it while the queue is full.
fn dispatch(sh: &Shared, blocked: &mut VecDeque<u64>, c: &mut Conn, id: u64, ev: Ev) {
    let full = sh.queued.load(Ordering::SeqCst) >= sh.cap;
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
    /// number of this loop
    no: usize,
    events: Events,
    last_tick: Instant,
    poll: Poll,
    listener: Option<TcpListener>,
    tls: Option<Arc<rustls::ServerConfig>>,
    cfg: Config,
    sh: Arc<Shared>,
    conns: HashMap<u64, Conn>,
    next_id: u64,
    /// requests of HTTP/2 connections: their connection and stream
    parts: HashMap<u64, (u64, u32)>,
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
    /// Wait for something to happen (at most `wait`) and deal with it.
    fn turn(&mut self, s: &Shard, wait: Duration) {
        if s.done.load(Ordering::SeqCst) {
            return;
        }
        s.sleeping.store(true, Ordering::SeqCst);
        let pending = s.has_cmds.load(Ordering::SeqCst) || self.sh.queued.load(Ordering::SeqCst) > 0;
        let wait = if pending { Duration::ZERO } else if self.stopping.is_some() { wait.min(Duration::from_millis(50)) } else { wait };
        let mut events = std::mem::replace(&mut self.events, Events::with_capacity(0));
        let r = self.poll.poll(&mut events, Some(wait));
        s.sleeping.store(false, Ordering::SeqCst);
        if let Err(e) = r {
            if e.kind() != std::io::ErrorKind::Interrupted {
                eprintln!("error: server event loop: {e}");
                self.end(s);
                return;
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
                        self.pump_upload(id);
                    }
                    if ev.is_writable() {
                        self.flush(id);
                    }
                    self.advance(id);
                    self.finish_if_done(id);
                }
            }
        }
        self.events = events;
        self.commands();
        self.unblock();
        if self.accept_paused && self.open() < self.cfg.max_conns && self.stopping.is_none() {
            self.accept_paused = false;
            self.accept();
        }
        if self.last_tick.elapsed() >= Duration::from_millis(250) {
            self.last_tick = Instant::now();
            self.tick();
        }
        if let Some(t) = self.stopping {
            let busy = self.conns.values().any(|c| c.busy || c.h2.as_ref().is_some_and(|h| h.running > 0));
            if (self.conns.is_empty() && self.blocked.is_empty()) || (t.elapsed() > self.cfg.shutdown && !busy) || t.elapsed() > self.cfg.shutdown * 3 {
                self.end(s);
            }
        }
    }

    /// Tear down whatever is left; the last loop to end wakes everybody.
    fn end(&mut self, s: &Shard) {
        self.listener = None;
        let ids: Vec<u64> = self.conns.keys().copied().collect();
        for id in ids {
            self.kill(id, 1001, "server shutting down");
            self.conns.remove(&id);
        }
        s.done.store(true, Ordering::SeqCst);
        if self.sh.live.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.sh.finished.store(true, Ordering::SeqCst);
            let _g = lock(&self.sh.idle);
            self.sh.cv.notify_all();
        }
    }

    fn open(&self) -> usize {
        self.sh.open.load(Ordering::Relaxed).max(0) as usize
    }

    fn accept(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        loop {
            if self.open() >= self.cfg.max_conns {
                // backpressure: leave further connections in the kernel's backlog
                self.accept_paused = true;
                return;
            }
            let Some(l) = &self.listener else { return };
            match l.accept() {
                Ok((sock, addr)) => {
                    self.sh.open.fetch_add(1, Ordering::Relaxed);
                    self.sh.accepted.fetch_add(1, Ordering::Relaxed);
                    // to the loop with the fewest connections
                    let sh = self.sh.clone();
                    let best = (0..sh.shards().len()).min_by_key(|&k| (sh.shards()[k].conns.load(Ordering::Relaxed), k != self.no)).unwrap_or(self.no);
                    let s = &sh.shards()[best];
                    s.conns.fetch_add(1, Ordering::Relaxed);
                    if best == self.no {
                        self.adopt(sock, addr);
                    } else {
                        sh.cmd(s, Cmd::Adopt { sock, addr });
                    }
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

    /// Take in a new connection.
    fn adopt(&mut self, mut sock: TcpStream, addr: std::net::SocketAddr) {
        let _ = sock.set_nodelay(true);
        let id = (self.next_id << SHARD_BITS) | self.no as u64;
        self.next_id += 1;
        let tls = match &self.tls {
            Some(cfg) => rustls::ServerConnection::new(cfg.clone()).ok().map(|c| Some(Box::new(c))),
            None => Some(None),
        };
        let ok = self.stopping.is_none() && self.poll.registry().register(&mut sock, Token(id as usize), Interest::READABLE).is_ok();
        let Some(tls) = tls.filter(|_| ok) else {
            self.gone();
            return;
        };
        let now = Instant::now();
        self.conns.insert(
            id,
            Conn {
                sock,
                tls,
                remote: addr.to_string().into(),
                mode: Mode::Http,
                inbuf: Inbuf::default(),
                out: Vec::new(),
                off: 0,
                busy: false,
                waiting: None,
                head: None,
                chunks: None,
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
                h2: None,
                upload: None,
                answer: None,
            },
        );
    }

    /// One connection fewer.
    fn gone(&self) {
        self.sh.open.fetch_sub(1, Ordering::Relaxed);
        if let Some(s) = self.sh.shards().get(self.no) {
            s.conns.fetch_sub(1, Ordering::Relaxed);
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
            let behind = c.upload.as_ref().is_some_and(|u| !u.done && c.inbuf.len() + u.flow.unread() > UPLOAD_AHEAD);
            if c.inbuf.len() > limit || behind {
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
                            c.inbuf.add(&scratch[..k]);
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
                        c.inbuf.add(&scratch[..n]);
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
        if c.mode == Mode::Http && c.head.is_none() && !c.busy {
            let h2 = match &c.tls {
                Some(t) => t.alpn_protocol() == Some(b"h2") && !t.is_handshaking(),
                None => self.cfg.http2 && c.inbuf.starts_with(&h2::PREFACE[..16]),
            };
            if h2 {
                c.mode = Mode::H2;
                c.h2 = Some(Box::new(H2::new(&mut c.out, self.cfg.max_head)));
            }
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
            if c.off >= c.out.len() && !c.out.is_empty() {
                c.out.clear();
                c.off = 0;
            }
            if c.out.is_empty() {
                if let Some(h) = &mut c.h2 {
                    h.pump(&mut c.out);
                }
            }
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
        if let Some((f, _)) = &c.answer {
            f.waiting(c.out.len() - c.off);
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
        let mut data = data;
        if c.tls.is_none() && c.out.is_empty() {
            // usually all of it fits into the socket's buffer
            if let Ok(n) = c.sock.write(data) {
                data = &data[n..];
                if data.is_empty() {
                    return;
                }
            }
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
            let ws = c.mode == Mode::Ws;
            if let Some(u) = &c.upload {
                u.flow.ended(Some("the client closed the connection"));
            }
            if let Some((f, _)) = &c.answer {
                f.gone();
            }
            if let Some(h) = &c.h2 {
                for f in h.streams.values().filter_map(|s| s.flow.as_ref()) {
                    f.ended(Some("the client closed the connection"));
                    f.gone();
                }
                self.parts.retain(|_, p| p.0 != id);
            }
            self.gone();
            if ws {
                self.sh.ws_open.fetch_sub(1, Ordering::Relaxed);
                let mut rooms = self.sh.rooms.lock().unwrap_or_else(|e| e.into_inner());
                rooms.retain(|_, m| {
                    m.remove(&id);
                    !m.is_empty()
                });
            }
        }
        let Some(c) = self.conns.get_mut(&id) else { return };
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
            if self.sh.queued.load(Ordering::SeqCst) >= self.sh.cap {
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
        while self.step(id) {}
    }

    /// One round of `advance`: true when there is more to do now. It stops early when much is waiting
    /// to be sent; if all of that went out at once, no event of the socket would bring us back here.
    /// The same goes for input that was left in the socket when the buffer was full.
    fn step(&mut self, id: u64) -> bool {
        let held = self.work(id);
        let Some(c) = self.conns.get(&id) else { return false };
        if c.dead || c.busy || c.close_after_flush {
            return false;
        }
        if c.capped && c.upload.is_none() && c.inbuf.len() < UPLOAD_AHEAD {
            self.read(id);
            return true;
        }
        held && c.out.len() - c.off <= if c.mode == Mode::H2 { h2::MAX_OUT } else { OUT_AHEAD }
    }

    /// Returns whether it stopped because of what is waiting to be sent.
    fn work(&mut self, id: u64) -> bool {
        if self.conns.get(&id).is_some_and(|c| c.mode == Mode::H2) {
            return self.frames(id);
        }
        let mut kill: Option<(u16, String)> = None;
        let mut feed = false;
        let mut held = false;
        {
            let Loop { conns, sh, blocked, cfg, stopping, .. } = self;
            let Some(c) = conns.get_mut(&id) else { return false };
            loop {
                if c.dead || c.busy || c.close_after_flush {
                    break;
                }
                match c.mode {
                    // (see `frames`)
                    Mode::H2 => break,
                    Mode::Http => {
                        if c.inbuf.is_empty() {
                            c.req_start = None;
                            if c.peer_eof {
                                kill = Some((1006, "closed".into()));
                            }
                            break;
                        }
                        if c.out.len() - c.off > OUT_AHEAD {
                            // a client that asks for more without reading what it got waits until it
                            // has (`turn` comes back here after sending); its answers are not piled up
                            c.req_start = None;
                            held = true;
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
                                let head = if c.inbuf.len() == used && h.head_len == used {
                                    c.inbuf.take()
                                } else {
                                    let v = c.inbuf[..h.head_len].to_vec();
                                    c.inbuf.consume(used);
                                    v
                                };
                                c.sent_continue = false;
                                c.req_start = None;
                                if h.streamed {
                                    if h.expect_continue {
                                        c.out.extend_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
                                    }
                                    let flow = Arc::new(Flow::default());
                                    lock(&sh.flows).insert(id, flow.clone());
                                    let max = if cfg.max_upload == 0 { u64::MAX } else { cfg.max_upload as u64 };
                                    c.upload = Some(Upload { flow, left: h.length.map(|n| n as u64), chunk: 0, tail: false, got: 0, max, done: false });
                                }
                                let ev = Ev::Request { conn: id, remote: c.remote.clone(), tls: c.tls.is_some(), head, spans: h.spans, body, streamed: h.streamed };
                                dispatch(sh, blocked, c, id, ev);
                                feed = h.streamed;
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
                                c.inbuf.consume(used);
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
                            Ok(Some(ws::Msg::Ping(p))) => {
                                c.out.extend_from_slice(&ws::encode(ws::OP_PONG, &p, None));
                                if c.out.len() - c.off > cfg.max_out {
                                    kill = Some((1008, "client too slow".into()));
                                    break;
                                }
                            }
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
        if feed {
            self.pump_upload(id);
        }
        if let Some((code, why)) = kill {
            self.kill(id, code, &why);
        } else {
            self.flush(id);
        }
        held
    }

    /// Hand what arrived of a streamed request body to its handler.
    fn pump_upload(&mut self, id: u64) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        let Some(u) = c.upload.as_mut().filter(|u| !u.done) else { return };
        let mut at = 0;
        let mut bad = None;
        while !u.done {
            let b = &c.inbuf[at..];
            if let Some(left) = &mut u.left {
                let n = b.len().min(*left as usize);
                u.flow.arrived(&b[..n]);
                at += n;
                *left -= n as u64;
                u.done = *left == 0;
                break;
            }
            if u.chunk > 0 {
                // (the line end after the data counts, but is not handed on)
                let n = b.len().min(u.chunk as usize);
                if n == 0 {
                    break;
                }
                let data = n.min((u.chunk as usize).saturating_sub(2));
                let end = &b"\r\n"[2 - ((u.chunk - data as u64).min(2) as usize)..];
                if n > data && b[data..n] != end[..n - data] {
                    bad = Some("a chunk is longer than its size");
                    break;
                }
                u.flow.arrived(&b[..data]);
                u.got += data as u64;
                u.chunk -= n as u64;
                at += n;
                continue;
            }
            let Some(p) = find(b, b"\r\n") else {
                if b.len() > 4096 {
                    bad = Some("bad chunk header");
                }
                break;
            };
            at += p + 2;
            if u.tail {
                u.done = p == 0;
                continue;
            }
            match chunk_size(&b[..p]) {
                None => bad = Some("bad chunk size"),
                Some(n) if n > u.max - u.got.min(u.max) => bad = Some("body too large"),
                Some(0) => u.tail = true,
                Some(n) => u.chunk = n + 2,
            }
            if bad.is_some() {
                break;
            }
        }
        c.inbuf.consume(at);
        if u.done {
            u.flow.ended(None);
        } else if bad.is_some() || c.peer_eof {
            u.flow.ended(Some(bad.unwrap_or("the client closed the connection")));
            u.done = true;
            c.close_after_flush = true;
            c.inbuf.clear();
        }
    }

    /// Work off what arrived on an HTTP/2 connection.
    fn frames(&mut self, id: u64) -> bool {
        let mut ready = Vec::new();
        let Loop { conns, sh, cfg, parts, next_id, no, .. } = self;
        let Some(c) = conns.get_mut(&id) else { return false };
        if c.dead || c.close_after_flush {
            return false;
        }
        let Conn { h2, inbuf, out, .. } = c;
        let Some(h) = h2 else { return false };
        let (used, r) = h.input(inbuf, out, cfg.max_body, &mut ready);
        inbuf.consume(used);
        let held = out.len() > h2::MAX_OUT;
        for sid in ready {
            let whole = h.is_complete(sid);
            let Some(s) = h.streams.get_mut(&sid) else { continue };
            if s.given {
                continue;
            }
            let get = |n| h2::field(&s.head, n).unwrap_or(b"");
            let streamed = !cfg.streamed.is_empty() && !whole && cfg.streams(get(":method"), get(":path"));
            if !whole && !streamed {
                continue;
            }
            let vid = (*next_id << SHARD_BITS) | *no as u64;
            *next_id += 1;
            // the request in the form of HTTP/1.1
            let mut head = Vec::new();
            let mut spans = Vec::with_capacity(32);
            let mut put = |b: &[u8]| {
                spans.push((head.len() as u32, (head.len() + b.len()) as u32));
                head.extend_from_slice(b);
            };
            put(get(":method"));
            put(get(":path"));
            put(b"HTTP/2");
            if h2::field(&s.head, "host").is_none() {
                put(b"host");
                put(get(":authority"));
            }
            for (k, v) in s.head.iter().filter(|(k, _)| k[0] != b':') {
                put(k);
                put(v);
            }
            if streamed {
                let flow = Arc::new(Flow::default());
                lock(&sh.flows).insert(vid, flow.clone());
                flow.arrived(&std::mem::take(&mut s.body));
                s.flow = Some(flow);
                s.upload = true;
            }
            s.given = true;
            let ev = Ev::Request { conn: vid, remote: c.remote.clone(), tls: c.tls.is_some(), head, spans, body: std::mem::take(&mut s.body), streamed };
            parts.insert(vid, (id, sid));
            h.running += 1;
            push_event(sh, ev);
        }
        if let Err(h2::Fatal(code, why)) = r {
            h.goaway(code, why, out);
            c.close_after_flush = true;
            inbuf.clear();
        } else if c.peer_eof {
            self.kill(id, 1006, "closed");
            return false;
        } else if h.closing && h.idle() {
            c.close_after_flush = true;
        }
        self.flush(id);
        held
    }

    /// The HTTP/2 stream of a request, if it is one: runs `f` with it and sends what it wrote.
    fn stream(&mut self, vid: u64, last: bool, f: impl FnOnce(&mut H2, u32, &mut Vec<u8>)) {
        let part = if last { self.parts.remove(&vid) } else { self.parts.get(&vid).copied() };
        let Some((id, sid)) = part else { return };
        if let Some(c) = self.conns.get_mut(&id).filter(|c| !c.dead) {
            if let Some(h) = &mut c.h2 {
                f(h, sid, &mut c.out);
                c.close_after_flush |= h.closing && h.idle();
            }
        }
        self.flush(id);
        self.finish_if_done(id);
    }

    /// Is `conn` a request of an HTTP/2 connection, perhaps one that is gone?
    fn is_part(&self, conn: u64) -> bool {
        self.parts.contains_key(&conn) || !self.conns.contains_key(&conn)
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
            _ if h.streamed => {
                let used = h.head_len;
                Parsed::Req(c.head.take().unwrap(), Vec::new(), used)
            }
            Some(n) => {
                if c.inbuf.len() < h.head_len + n {
                    return Parsed::More;
                }
                let body = c.inbuf[h.head_len..h.head_len + n].to_vec();
                let used = h.head_len + n;
                Parsed::Req(c.head.take().unwrap(), body, used)
            }
            None => {
                let k = c.chunks.get_or_insert_with(|| Chunks { at: h.head_len, body: Vec::new(), tail: None });
                match read_chunks(&c.inbuf, k, cfg.max_body) {
                    Ok(None) => {
                        // the body is in `k` now: what was sent around it (a line of up to 4 KB
                        // before each byte, if somebody likes) is not kept until the end
                        if k.at - h.head_len > 64 << 10 {
                            c.inbuf.cut(h.head_len, k.at);
                            k.at = h.head_len;
                        }
                        Parsed::More
                    }
                    Ok(Some(used)) => Parsed::Req(c.head.take().unwrap(), c.chunks.take().unwrap().body, used),
                    Err((code, m)) => {
                        c.chunks = None;
                        Parsed::Bad(code, m)
                    }
                }
            }
        }
    }

    /// Close connections whose last response went out with `Connection: close`.
    fn finish_if_done(&mut self, id: u64) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        if c.dead || !c.close_after_flush || Self::pending_out(c) > 0 || c.lingering.is_some() {
            return;
        }
        if c.mode != Mode::Ws {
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
        let sh = self.sh.clone();
        let Some(s) = sh.shards().get(self.no) else { return };
        if !s.has_cmds.load(Ordering::SeqCst) {
            return;
        }
        let cmds = {
            let mut v = lock(&s.cmds);
            s.has_cmds.store(false, Ordering::SeqCst);
            std::mem::take(&mut *v)
        };
        for cmd in cmds {
            match cmd {
                Cmd::Adopt { sock, addr } => self.adopt(sock, addr),
                Cmd::Respond { conn, data, keep } => self.respond(conn, &data, keep),
                Cmd::Begin { conn, head, how } => self.begin(conn, &head, how),
                Cmd::Data { conn, data } => self.data(conn, &data),
                Cmd::End { conn, keep } => self.end_answer(conn, keep),
                Cmd::Read { conn, n } => self.was_read(conn, n),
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

    /// The handler has read `n` bytes of the request body: let more come.
    fn was_read(&mut self, conn: u64, n: usize) {
        if self.is_part(conn) {
            return self.stream(conn, false, |h, sid, out| h.consumed(sid, n, out));
        }
        if self.conns.get(&conn).is_some_and(|c| c.capped && !c.dead) {
            self.read(conn);
            self.pump_upload(conn);
        }
    }

    /// Start an answer that comes in pieces.
    fn begin(&mut self, conn: u64, head: &[u8], how: Framing) {
        let flow = lock(&self.sh.flows).get(&conn).cloned();
        if self.is_part(conn) {
            if !self.parts.contains_key(&conn) {
                if let Some(f) = flow {
                    f.gone();
                }
                return;
            }
            return self.stream(conn, false, |h, sid, out| {
                if let Some(s) = h.streams.get_mut(&sid) {
                    s.flow = flow;
                }
                h.answer(sid, head, b"", false, out);
            });
        }
        let Some(c) = self.conns.get_mut(&conn) else { return };
        if let Some(f) = flow {
            if c.dead {
                f.gone();
            }
            c.answer = Some((f, how));
        }
        let mut data = head.to_vec();
        data.extend_from_slice(b"\r\n\r\n");
        self.write(conn, &data);
    }

    fn data(&mut self, conn: u64, data: &[u8]) {
        if let Some(f) = lock(&self.sh.flows).get(&conn) {
            f.taken(data.len());
        }
        if self.is_part(conn) {
            return self.stream(conn, false, |h, sid, out| h.data(sid, data, false, out));
        }
        let Some(c) = self.conns.get(&conn) else { return };
        match c.answer {
            Some((_, Framing::Chunked)) if !data.is_empty() => {
                let mut b = format!("{:x}\r\n", data.len()).into_bytes();
                b.extend_from_slice(data);
                b.extend_from_slice(b"\r\n");
                self.write(conn, &b);
            }
            Some((_, Framing::Plain)) => self.write(conn, data),
            _ => {}
        }
        if let Some(c) = self.conns.get(&conn) {
            if let Some((f, _)) = &c.answer {
                f.waiting(c.out.len() - c.off);
            }
        }
    }

    fn end_answer(&mut self, conn: u64, keep: bool) {
        lock(&self.sh.flows).remove(&conn);
        if self.is_part(conn) {
            self.one_less(conn);
            return self.stream(conn, true, |h, sid, out| {
                if keep { h.data(sid, b"", true, out) } else { h.reset(sid, out) }
            });
        }
        let how = self.conns.get_mut(&conn).and_then(|c| c.answer.take());
        let end: &[u8] = if keep && how.is_some_and(|h| h.1 == Framing::Chunked) { b"0\r\n\r\n" } else { b"" };
        self.respond(conn, end, keep);
    }

    /// A worker is done with an HTTP/2 request.
    fn one_less(&mut self, vid: u64) {
        if let Some((id, _)) = self.parts.get(&vid) {
            if let Some(h) = self.conns.get_mut(id).and_then(|c| c.h2.as_mut()) {
                h.running = h.running.saturating_sub(1);
            }
        }
    }

    fn respond(&mut self, conn: u64, data: &[u8], keep: bool) {
        if self.is_part(conn) {
            lock(&self.sh.flows).remove(&conn);
            self.one_less(conn);
            let cut = find(data, b"\r\n\r\n").unwrap_or(data.len());
            let stop = !keep && !self.sh.stopping.load(Ordering::Relaxed);
            return self.stream(conn, true, |h, sid, out| {
                h.answer(sid, &data[..cut], data.get(cut + 4..).unwrap_or(b""), true, out);
                if stop {
                    h.goaway(h2::NO_ERROR, "", out);
                }
            });
        }
        let up = self.conns.get_mut(&conn).and_then(|c| c.upload.take());
        if up.is_some() {
            lock(&self.sh.flows).remove(&conn);
        }
        // a body that was not read to its end: the next request can't be found
        let keep = keep && up.is_none_or(|u| u.done);
        let Some(c) = self.conns.get_mut(&conn) else { return };
        if !c.busy {
            // it has its answer already
            return;
        }
        c.busy = false;
        if c.dead {
            self.conns.remove(&conn);
            return;
        }
        if !keep || self.stopping.is_some() {
            c.close_after_flush = true;
        }
        self.write(conn, data);
        if self.conns.get(&conn).is_some_and(|c| c.capped) {
            self.read(conn);
        }
        self.advance(conn);
        self.finish_if_done(conn);
    }

    fn begin_stop(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        self.stopping = Some(Instant::now());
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
                Mode::H2 => {
                    if let Some(h) = &mut c.h2 {
                        h.goaway(h2::NO_ERROR, "", &mut c.out);
                        c.close_after_flush = h.idle();
                        self.flush(id);
                        self.finish_if_done(id);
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
            if let Some(u) = c.upload.as_ref().filter(|u| !u.done && u.flow.unread() == 0) {
                if now.duration_since(c.last_io) > cfg.body {
                    u.flow.ended(Some("timed out"));
                    kill.push((id, 1000, "request timeout", None));
                    continue;
                }
            }
            if c.busy {
                continue;
            }
            match c.mode {
                Mode::H2 => {
                    let quiet = now.duration_since(c.last_io);
                    let Some(h) = &c.h2 else { continue };
                    let half = h.streams.values().any(|s| !s.given || s.upload && s.flow.as_ref().is_some_and(|f| f.unread() == 0)) && h.streams.values().any(|s| !s.given || s.upload);
                    if (h.idle() && quiet > cfg.idle && now.duration_since(c.last_write) > cfg.idle) || (half && quiet > cfg.body) || h.overdue(now, cfg.body) || (h.stuck() && quiet > cfg.write && now.duration_since(c.last_write) > cfg.write) {
                        kill.push((id, 1000, "idle", None));
                    }
                }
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
    /// the loop this worker was last with, and when it got its last event
    static WORK: std::cell::Cell<(usize, Option<Instant>)> = const { std::cell::Cell::new((0, None)) };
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

/// The settings behind a handle of `firefly_net_srv_tls`.
pub(crate) fn tls_server_config(handle: i64) -> Option<Arc<rustls::ServerConfig>> {
    let i = usize::try_from(handle).ok()?.checked_sub(1)?;
    TLS_CFGS.lock().unwrap_or_else(|e| e.into_inner()).get(i).cloned()
}

fn load_tls(cert: &str, key: &str) -> Result<rustls::ServerConfig, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let may = |what: &str, p: &str| crate::allow::read(p).map_err(|e| format!("cannot read {what} file '{p}': {}", crate::sys::describe(&e)));
    let (cert_at, key_at) = (may("certificate", cert)?, may("key", key)?);
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_at)
        .map_err(|e| format!("cannot read certificate file '{cert}': {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("bad certificate file '{cert}': {e}"))?;
    if certs.is_empty() {
        return Err(format!("no certificate in '{cert}'"));
    }
    let key = PrivateKeyDer::from_pem_file(key_at).map_err(|e| format!("cannot read private key file '{key}': {e}"))?;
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
        Ev::Request { conn, remote, tls, head, spans, body, streamed } => {
            push(match (tls, streamed) {
                (false, false) => b"R",
                (true, false) => b"S",
                (false, true) => b"r",
                (true, true) => b"s",
            });
            push(conn.to_string().as_bytes());
            push(remote.as_bytes());
            for &p in &spans {
                push(part(&head, p));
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
    fn firefly_net_srv_start(listener: i64, tls: i64, cfg: i64, streamed: i64) -> i64 {
        let mut cfg = Config::from(&unsafe { list_raw(cfg) });
        // [method, path, method, path, ...]
        let routes: Vec<String> = crate::net::list_strings_pub(streamed).into_iter().map(|b| String::from_utf8_lossy(&b).into_owned()).collect();
        cfg.streamed = routes.chunks_exact(2).map(|p| (p[0].clone(), p[1].split('/').filter(|s| !s.is_empty()).map(str::to_string).collect())).collect();
        let Some(std_l) = crate::sock::take_listener(listener) else {
            set_err("not a listening socket");
            return -1;
        };
        let tls_cfg = if tls > 0 { TLS_CFGS.lock().unwrap_or_else(|e| e.into_inner()).get(tls as usize - 1).cloned() } else { None };
        let tls_cfg = tls_cfg.map(|c| {
            let mut c = (*c).clone();
            if cfg.http2 {
                c.alpn_protocols.insert(0, b"h2".to_vec());
            }
            Arc::new(c)
        });
        // no more loops than half the workers, so that loops keep a thread while others work
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let n = cpus.min(cfg.workers.div_ceil(2)).clamp(1, 1 << SHARD_BITS);
        let sh = Arc::new(Shared::new(cfg.max_queue, n));
        let made = (|| -> std::io::Result<Vec<Shard>> {
            std_l.set_nonblocking(true)?;
            let mut listener = Some(TcpListener::from_std(std_l));
            let mut v = Vec::new();
            for no in 0..n {
                let poll = Poll::new()?;
                let mut listener = listener.take();
                if let Some(l) = &mut listener {
                    poll.registry().register(l, LISTENER, Interest::READABLE)?;
                }
                let waker = Waker::new(poll.registry(), WAKER)?;
                let lp = Loop {
                    no,
                    events: Events::with_capacity(256),
                    last_tick: Instant::now(),
                    poll,
                    listener,
                    tls: tls_cfg.clone(),
                    cfg: cfg.clone(),
                    sh: sh.clone(),
                    conns: HashMap::new(),
                    next_id: 1,
                    parts: HashMap::new(),
                    blocked: VecDeque::new(),
                    accept_paused: false,
                    stopping: None,
                    scratch: Vec::new(),
                };
                v.push(Shard {
                    lp: Mutex::new(lp),
                    q: Mutex::new(VecDeque::new()),
                    cmds: Mutex::new(Vec::new()),
                    has_cmds: AtomicBool::new(false),
                    waker,
                    sleeping: AtomicBool::new(false),
                    left: AtomicU64::new(0),
                    slow: AtomicBool::new(false),
                    conns: AtomicUsize::new(0),
                    done: AtomicBool::new(false),
                });
            }
            Ok(v)
        })();
        match made {
            Ok(v) => {
                let _ = sh.shards.set(v);
            }
            Err(e) => {
                set_err(format!("cannot start the server: {e}"));
                return -1;
            }
        }
        let sh2 = sh.clone();
        let t = match std::thread::Builder::new().name("firefly-http".into()).stack_size(256 << 10).spawn(move || sh2.watch()) {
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
        let ev = WORK.with(|w| {
            let (mut pref, taken) = w.get();
            if let Some(t) = taken {
                // how long the last event took decides who looks after the loop next time
                if let Some(s) = c.sh.shards().get(pref) {
                    s.slow.store(t.elapsed() > Duration::from_micros(SLOW_US), Ordering::Relaxed);
                }
            }
            let r = blocking(|| c.sh.next(&mut pref));
            w.set((pref, r.as_ref().map(|_| Instant::now())));
            r.map(|(_, ev)| ev)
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
            let Some(s) = c.sh.shard(conn as u64) else { return };
            let (data, keep) = (bytes(data), keep != 0);
            blocking(|| match try_lock(&s.lp) {
                Some(mut lp) => {
                    lp.commands();
                    lp.respond(conn as u64, data, keep);
                    drop(lp);
                    c.sh.leave(s);
                    c.sh.drain(s);
                }
                None => c.sh.cmd(s, Cmd::Respond { conn: conn as u64, data: data.to_vec(), keep }),
            });
        }
    }
    // Start an answer in pieces with `head` (no empty line at its end); `how`: 0 the head tells
    // the length, 1 it does not, 2 there is no body.
    fn firefly_net_srv_begin(h: i64, conn: i64, head: i64, how: i64) {
        if let Some(c) = core(h) {
            lock(&c.sh.flows).entry(conn as u64).or_default();
            let how = [Framing::Plain, Framing::Chunked, Framing::Nothing][how.clamp(0, 2) as usize];
            c.sh.to_conn(conn, Cmd::Begin { conn: conn as u64, head: bytes(head).to_vec(), how });
        }
    }
    // The next piece. Waits while the client is behind; false when it is gone.
    fn firefly_net_srv_data(h: i64, conn: i64, data: i64) -> i64 {
        let data = bytes(data).to_vec();
        let Some(c) = core(h) else { return 0 };
        let Some(f) = lock(&c.sh.flows).get(&(conn as u64)).cloned() else { return 0 };
        if !f.room(data.len()) {
            return 0;
        }
        if !data.is_empty() {
            c.sh.to_conn(conn, Cmd::Data { conn: conn as u64, data });
        }
        !f.is_gone() as i64
    }
    // The end of the answer; `keep` false: it broke off, the client must notice.
    fn firefly_net_srv_end(h: i64, conn: i64, keep: i64) {
        if let Some(c) = core(h) {
            c.sh.to_conn(conn, Cmd::End { conn: conn as u64, keep: keep != 0 });
        }
    }
    // The next piece of a streamed request body: [] at its end, ["", message] on failure.
    fn firefly_net_srv_read(h: i64, conn: i64) -> i64 {
        let Some(c) = core(h) else { return firefly_list_new(1) };
        let Some(f) = lock(&c.sh.flows).get(&(conn as u64)).cloned() else { return firefly_list_new(1) };
        let got = f.read();
        let l = firefly_list_new(1);
        let push = |b: &[u8]| {
            let s = mk_str(b);
            firefly_list_push(l, s);
        };
        match got {
            Ok(b) if b.is_empty() => {}
            Ok(b) => {
                c.sh.to_conn(conn, Cmd::Read { conn: conn as u64, n: b.len() });
                push(&b);
            }
            Err(e) => {
                push(b"");
                push(e.as_bytes());
            }
        }
        l
    }
    // Switch a connection to WebSocket after writing `data` (the 101 response). The worker
    // keeps the connection until firefly_net_srv_done.
    fn firefly_net_srv_upgrade(h: i64, conn: i64, data: i64) {
        if let Some(c) = core(h) {
            c.sh.to_conn(conn, Cmd::Upgrade { conn: conn as u64, data: bytes(data).to_vec() });
        }
    }
    fn firefly_net_srv_done(h: i64, conn: i64) {
        if let Some(c) = core(h) {
            c.sh.to_conn(conn, Cmd::Done { conn: conn as u64 });
        }
    }
    fn firefly_net_srv_ws_accept(key: i64) -> i64 {
        mk_string(&ws::accept_key(&text(key)))
    }
    fn firefly_net_srv_ws_send(h: i64, conn: i64, data: i64, binary: i64) {
        if let Some(c) = core(h) {
            let f = ws::encode(if binary != 0 { ws::OP_BINARY } else { ws::OP_TEXT }, bytes(data), None);
            c.sh.to_conn(conn, Cmd::Send { conn: conn as u64, frame: f });
        }
    }
    fn firefly_net_srv_ws_ping(h: i64, conn: i64) {
        if let Some(c) = core(h) {
            c.sh.to_conn(conn, Cmd::Send { conn: conn as u64, frame: ws::encode(ws::OP_PING, b"", None) });
        }
    }
    fn firefly_net_srv_ws_close(h: i64, conn: i64, code: i64, reason: i64) {
        if let Some(c) = core(h) {
            c.sh.to_conn(conn, Cmd::Close { conn: conn as u64, code: code.clamp(1000, 4999) as u16, reason: text(reason).into_owned() });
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
            let (f, room) = (Arc::new(f), text(room).into_owned());
            for s in c.sh.shards() {
                c.sh.cmd(s, Cmd::Broadcast { room: room.clone(), frame: f.clone(), except: except as u64 });
            }
        }
    }
    // Graceful stop: no new connections; idle ones close; requests in progress finish (up to
    // the shutdown timeout); WebSockets get a 1001 close.
    fn firefly_net_srv_stop(h: i64) {
        if let Some(c) = core(h) {
            c.sh.stopping.store(true, Ordering::SeqCst);
            for s in c.sh.shards() {
                c.sh.cmd(s, Cmd::Stop);
            }
            c.sh.leave(&c.sh.shards()[0]);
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
            // an event has waited for a worker for a while (not just a momentary burst)
            c.sh.queued.load(Ordering::SeqCst) > 0
                && c.sh.idle_n.load(Ordering::SeqCst) == 0
                && c.sh.shards().iter().any(|s| lock(&s.q).front().is_some_and(|(t, _)| t.elapsed() > Duration::from_millis(5)))
        });
        // more threads only help when the busy ones are blocked (database, sleep, I/O), not
        // when they compete for the CPUs
        static CPUS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        (waiting && crate::thread::running_count() < *CPUS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))) as i64
    }
    fn firefly_net_srv_free(h: i64) {
        let c = CORES.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.remove(&h));
        if let Some(c) = c {
            // the loops refer to the shared state and it to them
            for s in c.sh.shards() {
                lock(&s.lp).sh = Arc::new(Shared::new(0, 0));
            }
        }
    }
    // [open connections, open WebSockets, accepted so far, queued events, stopping]
    fn firefly_net_srv_stats(h: i64) -> i64 {
        let l = firefly_list_new(1);
        if let Some(c) = core(h) {
            let q = c.sh.queued.load(Ordering::SeqCst) as i64;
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

    /// A chunked body that begins at `at`: the body and where it ends.
    fn chunked(raw: &[u8], at: usize) -> Result<Option<(Vec<u8>, usize)>, (u16, String)> {
        let mut c = Chunks { at, body: Vec::new(), tail: None };
        Ok(read_chunks(raw, &mut c, 1000)?.map(|end| (c.body, end)))
    }

    #[test]
    fn chunks_that_arrive_byte_by_byte() {
        let raw = b"4\r\nWiki\r\n1;x=y\r\np\r\n0\r\nTrailer: 1\r\n\r\nrest";
        let mut c = Chunks { at: 0, body: Vec::new(), tail: None };
        let mut end = None;
        for n in 0..raw.len() {
            let before = c.at;
            end = read_chunks(&raw[..n], &mut c, 5).unwrap();
            assert!(c.at >= before, "what was read is not read again");
            if end.is_some() {
                break;
            }
        }
        assert_eq!((end, &c.body[..]), (Some(raw.len() - 4), &b"Wikip"[..]));
        let mut c = Chunks { at: 0, body: Vec::new(), tail: None };
        assert_eq!(read_chunks(raw, &mut c, 4).unwrap_err().0, 413);
    }

    #[test]
    fn endless_trailers_are_refused() {
        let mut c = Chunks { at: 0, body: Vec::new(), tail: None };
        let raw = [&b"0\r\n"[..], &b"X: y\r\n".repeat(4000)].concat();
        assert_eq!(read_chunks(&raw, &mut c, 1000).unwrap_err().0, 431);
        let mut b = Inbuf::default();
        b.add(b"..head-gone-rest");
        b.consume(2);
        b.cut(4, 9);
        assert_eq!(&b[..], b"head-rest");
    }

    #[test]
    fn many_small_messages_are_not_copied_again_and_again() {
        let mut b = Inbuf::default();
        b.add(&vec![7; 32 << 20]);
        b.add(b"end");
        let start = Instant::now();
        while b.len() > 3 {
            b.consume(1);
        }
        assert_eq!(&b[..], b"end");
        b.add(b"!");
        b.consume(1);
        assert_eq!(b.take(), b"nd!");
        assert!(b.is_empty());
        // (copying the rest each time would take hours)
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn request_parsing() {
        let cfg = Config::from(&[1000]);
        // what a proxy might read in another way
        for (head, code) in [
            ("Content-Length: 5\r\nTransfer-Encoding: chunked", 400),
            ("Content-Length: 5\r\nContent-Length: 6", 400),
            ("Content-Length: +5", 400),
            ("Content-Length: 5, 5", 400),
            ("Content-Length: ", 400),
            ("Transfer-Encoding: xchunked", 501),
            ("Transfer-Encoding: chunked, identity", 501),
            ("Transfer-Encoding : chunked", 400),
            (" folded: x", 400),
            ("A: b\nContent-Length: 5", 400),
            ("A: b\rContent-Length: 5", 400),
            ("A: b\0", 400),
            ("Host: other", 400),
            ("A\u{e9}: b", 400),
        ] {
            let raw = format!("POST / HTTP/1.1\r\nHost: h\r\n{head}\r\n\r\n");
            assert_eq!(parse_head(raw.as_bytes(), &cfg).err().map(|e| e.0), Some(code), "{head:?}");
        }
        for first in ["GET / HTTP/1.1x", "GET / HTTP/1.", "G\tT / HTTP/1.1", "GET / x HTTP/1.1", " / HTTP/1.1"] {
            assert_eq!(parse_head(format!("{first}\r\nHost: h\r\n\r\n").as_bytes(), &cfg).err().map(|e| e.0), Some(400), "{first:?}");
        }
        assert!(parse_head(b"GET / HTTP/1.1\r\n\r\n", &cfg).is_err());
        assert!(parse_head(b"GET / HTTP/1.0\r\n\r\n", &cfg).is_ok());
        for body in ["+4\r\nWiki\r\n0\r\n\r\n", "4\r\nWikipedia\r\n0\r\n\r\n", "2\r\nab\r\nffffffffffffffff\r\n\r\n", "\r\n\r\n", "0x1\r\na\r\n"] {
            assert!(chunked(body.as_bytes(), 0).is_err(), "{body:?}");
        }
        let raw = b"POST /x?a=1 HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext\r\npedia\r\n0\r\n\r\nGET / HTTP/1.1\r\n";
        let h = parse_head(raw, &cfg).unwrap().unwrap();
        assert_eq!(part(raw, h.spans[1]), b"/x?a=1");
        assert_eq!(header(raw, &h.spans, "host"), Some(&b"h"[..]));
        assert!(h.length.is_none());
        let (body, end) = chunked(raw, h.head_len).unwrap().unwrap();
        assert_eq!(body, b"Wikipedia");
        assert!(raw[end..].starts_with(b"GET /"));
        assert!(chunked(&raw[..raw.len() - 25], h.head_len).unwrap().is_none());
        assert!(parse_head(b"GET / HTTP/1.1\r\nHost: x\r\n", &cfg).unwrap().is_none());
        assert_eq!(parse_head(b"BLAH\r\n\r\n", &cfg).err().unwrap().0, 400);
        assert_eq!(parse_head(b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5000\r\n\r\n", &cfg).err().unwrap().0, 413);
    }
}
