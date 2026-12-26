//! TCP connections (plain or TLS), listeners and UDP sockets, for `std/net.ffx`.
//!
//! Sockets are integer handles into a table. An ordinary thread that waits for a socket blocks
//! inside `thread::blocking`; a light task gives its carrier free (wait.rs), so thousands of
//! tasks can wait for as many connections. No lock is held while waiting: `Conn::buf` holds
//! what arrived and was not asked for yet, `Conn::out` what still has to be sent.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::wait::offload;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Res<T> = std::io::Result<T>;

thread_local! {
    static ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

pub(crate) fn set_err(s: impl Into<String>) {
    ERR.with(|e| *e.borrow_mut() = s.into());
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The message of an I/O error, without the number the system uses for it.
pub(crate) fn describe(e: &Error) -> String {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timed out".into(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => "the other side closed the connection".into(),
        ErrorKind::ConnectionRefused => "connection refused".into(),
        ErrorKind::AddrInUse => "the port is already in use".into(),
        _ => {
            let s = e.to_string();
            match s.find(" (os error") {
                Some(i) => s[..i].to_string(),
                None => s,
            }
        }
    }
}

#[derive(Default)]
struct Out {
    data: Vec<u8>,
    sending: bool,
}

pub(crate) struct Conn {
    /// (declared before `stream`: it must go before the socket is closed)
    #[cfg(unix)]
    ready: std::sync::OnceLock<Option<crate::wait::Ready>>,
    stream: TcpStream,
    buf: Mutex<Vec<u8>>,
    out: Mutex<Out>,
    tls: Mutex<Option<rustls::Connection>>,
    timeout_ms: AtomicI64,
}

impl Conn {
    pub(crate) fn new(stream: TcpStream) -> Arc<Conn> {
        let _ = stream.set_nodelay(true);
        Arc::new(Conn {
            #[cfg(unix)]
            ready: std::sync::OnceLock::new(),
            stream,
            buf: Mutex::default(),
            out: Mutex::default(),
            tls: Mutex::new(None),
            timeout_ms: AtomicI64::new(0),
        })
    }

    /// For a connection on which nothing is expected: false when the other side has closed it, or
    /// has sent something after all.
    pub(crate) fn still_open(&self) -> bool {
        if self.stream.set_nonblocking(true).is_err() {
            return false;
        }
        let r = self.stream.peek(&mut [0]);
        let _ = self.stream.set_nonblocking(false);
        matches!(r, Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    pub(crate) fn set_timeout(&self, ms: i64) {
        self.timeout_ms.store(ms.max(0), SeqCst);
        let t = (ms > 0).then(|| Duration::from_millis(ms as u64));
        let _ = self.stream.set_read_timeout(t);
        let _ = self.stream.set_write_timeout(t);
    }

    /// Run the socket call `f` until it does not answer "would block" (light tasks).
    #[cfg(unix)]
    fn in_task<R>(&self, write: bool, f: impl Fn(i32) -> isize, done: impl Fn(usize) -> R) -> Res<R> {
        use std::os::fd::AsRawFd;
        let fd = self.stream.as_raw_fd();
        let ms = self.timeout_ms.load(SeqCst);
        let limit = (ms > 0).then(|| Instant::now() + Duration::from_millis(ms as u64));
        loop {
            let n = f(fd);
            if n >= 0 {
                return Ok(done(n as usize));
            }
            let e = Error::last_os_error();
            match e.kind() {
                ErrorKind::Interrupted => continue,
                ErrorKind::WouldBlock => {}
                _ => return Err(e),
            }
            let Some(r) = self.ready.get_or_init(|| crate::wait::Ready::new(fd).ok()) else {
                return Err(Error::other("cannot watch the socket"));
            };
            if !r.wait(write, limit) {
                return Err(ErrorKind::TimedOut.into());
            }
        }
    }

    /// Bytes from the network, empty at the end of the connection.
    fn recv(self: &Arc<Conn>, max: usize) -> Res<Vec<u8>> {
        #[cfg(unix)]
        if crate::task::current() != 0 {
            let tmp = std::cell::UnsafeCell::new(vec![0u8; max]);
            let n = self.in_task(false, |fd| unsafe { libc::recv(fd, (*tmp.get()).as_mut_ptr().cast(), max, libc::MSG_DONTWAIT) }, |n| n)?;
            let mut tmp = tmp.into_inner();
            tmp.truncate(n);
            return Ok(tmp);
        }
        let c = self.clone();
        offload(move || {
            let mut tmp = vec![0u8; max];
            let n = loop {
                match (&c.stream).read(&mut tmp) {
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    r => break r?,
                }
            };
            tmp.truncate(n);
            Ok(tmp)
        })
    }

    fn send_now(self: &Arc<Conn>, data: Vec<u8>) -> Res<()> {
        #[cfg(unix)]
        if crate::task::current() != 0 {
            #[cfg(target_os = "macos")]
            const QUIET: i32 = 0; // (Rust's runtime ignores SIGPIPE)
            #[cfg(not(target_os = "macos"))]
            const QUIET: i32 = libc::MSG_NOSIGNAL;
            let mut at = 0;
            while at < data.len() {
                at += self.in_task(true, |fd| unsafe { libc::send(fd, data[at..].as_ptr().cast(), data.len() - at, libc::MSG_DONTWAIT | QUIET) }, |n| n)?;
            }
            return Ok(());
        }
        let c = self.clone();
        offload(move || (&c.stream).write_all(&data))
    }

    /// Send what is in `out`. While somebody else is sending, they take it along.
    fn flush(self: &Arc<Conn>) -> Res<()> {
        loop {
            let data = {
                let mut o = guard(&self.out);
                if o.sending || o.data.is_empty() {
                    return Ok(());
                }
                o.sending = true;
                std::mem::take(&mut o.data)
            };
            let r = self.send_now(data);
            guard(&self.out).sending = false;
            r?;
        }
    }

    /// Move what TLS wants to send into `out`.
    fn tls_out(&self, t: &mut rustls::Connection) {
        let mut o = guard(&self.out);
        while t.wants_write() {
            if t.write_tls(&mut o.data).is_err() {
                break;
            }
        }
    }

    /// Give bytes from the network to TLS; the plain text goes to `buf`.
    fn tls_in(&self, mut raw: &[u8]) -> Res<()> {
        let mut g = guard(&self.tls);
        let t = g.as_mut().expect("a TLS connection");
        let mut bad = None;
        if raw.is_empty() {
            let _ = t.read_tls(&mut raw);
        }
        while !raw.is_empty() {
            t.read_tls(&mut raw)?;
            match t.process_new_packets() {
                Ok(_) => {
                    let mut b = guard(&self.buf);
                    let _ = t.reader().read_to_end(&mut b);
                }
                Err(e) => {
                    bad = Some(Error::other(format!("TLS error: {e}")));
                    break;
                }
            }
        }
        self.tls_out(t);
        bad.map_or(Ok(()), Err)
    }

    pub(crate) fn start_tls(self: &Arc<Conn>, mut t: rustls::Connection) -> Res<()> {
        self.tls_out(&mut t);
        *guard(&self.tls) = Some(t);
        // (only bytes that arrived before the handshake would be here: they are not trusted)
        guard(&self.buf).clear();
        loop {
            self.flush()?;
            if !guard(&self.tls).as_ref().is_some_and(|t| t.is_handshaking()) {
                return Ok(());
            }
            let raw = self.recv(16384)?;
            if raw.is_empty() {
                return Err(Error::other("the connection was closed during the TLS handshake"));
            }
            let r = self.tls_in(&raw);
            if r.is_err() {
                let _ = self.flush(); // tell the other side why
            }
            r?;
        }
    }

    /// Wait for more bytes; false at the end of the connection.
    pub(crate) fn fill(self: &Arc<Conn>) -> Res<bool> {
        let had = guard(&self.buf).len();
        loop {
            let raw = self.recv(65536)?;
            if guard(&self.tls).is_none() {
                guard(&self.buf).extend_from_slice(&raw);
                return Ok(!raw.is_empty());
            }
            self.tls_in(&raw)?;
            self.flush()?;
            if guard(&self.buf).len() > had {
                return Ok(true);
            }
            if raw.is_empty() {
                return Ok(false);
            }
        }
    }

    pub(crate) fn read(self: &Arc<Conn>, max: usize) -> Res<Vec<u8>> {
        loop {
            {
                let mut b = guard(&self.buf);
                if !b.is_empty() {
                    let n = b.len().min(max);
                    return Ok(if n == b.len() { std::mem::take(&mut *b) } else { b.drain(..n).collect() });
                }
            }
            if !self.fill()? {
                return Ok(Vec::new());
            }
        }
    }

    pub(crate) fn read_exact(self: &Arc<Conn>, n: usize) -> Res<Vec<u8>> {
        while guard(&self.buf).len() < n {
            if !self.fill()? {
                return Err(Error::other("the connection ended too early"));
            }
        }
        Ok(guard(&self.buf).drain(..n).collect())
    }

    fn read_line(self: &Arc<Conn>, max: usize) -> Res<Option<Vec<u8>>> {
        let mut seen = 0;
        loop {
            {
                let mut b = guard(&self.buf);
                if let Some(p) = memchr::memchr(b'\n', &b[seen.min(b.len())..]) {
                    let mut line: Vec<u8> = b.drain(..seen + p + 1).collect();
                    line.pop();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(Some(line));
                }
                seen = b.len();
                if seen > max {
                    return Err(Error::other(format!("a line is longer than {max} bytes")));
                }
            }
            if !self.fill()? {
                let rest = std::mem::take(&mut *guard(&self.buf));
                return Ok((!rest.is_empty()).then_some(rest));
            }
        }
    }

    pub(crate) fn write(self: &Arc<Conn>, data: &[u8]) -> Res<()> {
        {
            let mut g = guard(&self.tls);
            match g.as_mut() {
                None => guard(&self.out).data.extend_from_slice(data),
                Some(t) => {
                    for part in data.chunks(16384) {
                        t.writer().write_all(part)?;
                        self.tls_out(t);
                    }
                }
            }
        }
        self.flush()
    }

    pub(crate) fn close(self: &Arc<Conn>) {
        let closing = guard(&self.tls).as_mut().map(|t| {
            t.send_close_notify();
            self.tls_out(t);
        });
        if closing.is_some() {
            let _ = self.flush();
        }
        let _ = self.stream.shutdown(Shutdown::Both);
        #[cfg(unix)]
        if let Some(Some(r)) = self.ready.get() {
            r.wake_all();
        }
    }
}

struct Listener {
    l: TcpListener,
    closed: AtomicBool,
    waiting: AtomicUsize,
}

impl Listener {
    fn accept(&self) -> Res<TcpStream> {
        self.waiting.fetch_add(1, SeqCst);
        let r = if self.closed.load(SeqCst) { Err(ErrorKind::NotConnected.into()) } else { self.l.accept() };
        self.waiting.fetch_sub(1, SeqCst);
        if self.closed.load(SeqCst) {
            self.wake();
            return Err(Error::other("the listener was closed"));
        }
        r.map(|(s, _)| s)
    }
    /// A thread in `accept` notices that the listener was closed when a connection arrives.
    fn wake(&self) {
        if self.waiting.load(SeqCst) == 0 {
            return;
        }
        if let Ok(mut a) = self.l.local_addr() {
            if a.ip().is_unspecified() {
                a.set_ip(if a.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
            }
            let _ = TcpStream::connect_timeout(&a, Duration::from_millis(500));
        }
    }
}

struct Udp {
    s: UdpSocket,
    closed: AtomicBool,
}

#[derive(Clone)]
enum Sock {
    Listener(Arc<Listener>),
    Stream(Arc<Conn>),
    Udp(Arc<Udp>),
}

static TABLE: Mutex<(i64, BTreeMap<i64, Sock>)> = Mutex::new((1, BTreeMap::new()));

fn insert(s: Sock) -> i64 {
    let mut t = guard(&TABLE);
    let id = t.0;
    t.0 += 1;
    t.1.insert(id, s);
    id
}

fn get(h: i64) -> Option<Sock> {
    guard(&TABLE).1.get(&h).cloned()
}

pub(crate) fn conn(h: i64) -> Option<Arc<Conn>> {
    match get(h) {
        Some(Sock::Stream(c)) => Some(c),
        _ => {
            set_err("the connection is closed");
            None
        }
    }
}

fn udp(h: i64) -> Option<Arc<Udp>> {
    match get(h) {
        Some(Sock::Udp(u)) => Some(u),
        _ => {
            set_err("the socket is closed");
            None
        }
    }
}

/// A duplicate of a listening socket (for the event-driven server core, server.rs).
pub(crate) fn take_listener(h: i64) -> Option<TcpListener> {
    match get(h) {
        Some(Sock::Listener(l)) => l.l.try_clone().ok(),
        _ => None,
    }
}

/// A connection to `host:port`, for a caller that may block.
pub(crate) fn dial(host: &str, port: u16, timeout: Option<Duration>) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(|e| format!("cannot find '{host}': {}", describe(&e)))?.collect();
    let mut last = format!("cannot find '{host}'");
    for a in addrs {
        let r = match timeout {
            Some(t) => TcpStream::connect_timeout(&a, t),
            None => TcpStream::connect(a),
        };
        match r {
            Ok(s) => return Ok(s),
            Err(e) => last = format!("cannot connect to {host}:{port}: {}", describe(&e)),
        }
    }
    Err(last)
}

fn list(items: &[&[u8]]) -> i64 {
    let l = firefly_list_new(1);
    for it in items {
        let s = mk_str(it);
        firefly_list_push(l, s);
    }
    l
}

fn port_of(p: i64) -> Option<u16> {
    let r = u16::try_from(p).ok();
    if r.is_none() {
        set_err(format!("{p} is not a port (0 to 65535)"));
    }
    r
}

/// null for an error, else the bytes as a string
fn answer(r: Res<Vec<u8>>) -> i64 {
    match r {
        Ok(v) => mk_str(&v),
        Err(e) => {
            set_err(describe(&e));
            0
        }
    }
}

fn ok(r: Res<()>) -> i64 {
    if let Err(e) = &r {
        set_err(describe(e));
    }
    r.is_ok() as i64
}

crate::rt_functions! { table_sock;
    fn firefly_net_error() -> i64 {
        ERR.with(|e| mk_string(&e.borrow()))
    }
    // Listen on host:port (port 0 = any free port). Returns a handle, or -1.
    fn firefly_net_listen(host: i64, port: i64) -> i64 {
        let Some(p) = port_of(port) else { return -1 };
        let h = text(host).into_owned();
        if let Err(e) = crate::allow::listen(p, false) {
            set_err(format!("cannot listen on {h}:{port}: {e}"));
            return -1;
        }
        match offload(move || TcpListener::bind((h.as_str(), p))) {
            Ok(l) => insert(Sock::Listener(Arc::new(Listener { l, closed: AtomicBool::new(false), waiting: AtomicUsize::new(0) }))),
            Err(e) => {
                set_err(format!("cannot listen on {}:{port}: {}", text(host), describe(&e)));
                -1
            }
        }
    }
    fn firefly_net_local_port(h: i64) -> i64 {
        let a = match get(h) {
            Some(Sock::Listener(l)) => l.l.local_addr(),
            Some(Sock::Stream(c)) => c.stream.local_addr(),
            Some(Sock::Udp(u)) => u.s.local_addr(),
            None => return -1,
        };
        a.map_or(-1, |a| a.port() as i64)
    }
    // Wait for a connection. Returns a connection handle, or -1.
    fn firefly_net_accept(h: i64) -> i64 {
        let Some(Sock::Listener(l)) = get(h) else {
            set_err("the listener was closed");
            return -1;
        };
        match offload(move || l.accept()) {
            Ok(s) => insert(Sock::Stream(Conn::new(s))),
            Err(e) => {
                set_err(describe(&e));
                -1
            }
        }
    }
    fn firefly_net_connect(host: i64, port: i64, timeout_ms: i64) -> i64 {
        let Some(p) = port_of(port) else { return -1 };
        let h = text(host).into_owned();
        if let Err(e) = crate::allow::connect(&h, Some(p)) {
            set_err(e);
            return -1;
        }
        let t = (timeout_ms > 0).then(|| Duration::from_millis(timeout_ms as u64));
        match offload(move || dial(&h, p, t)) {
            Ok(s) => insert(Sock::Stream(Conn::new(s))),
            Err(e) => {
                set_err(e);
                -1
            }
        }
    }
    // Encrypt the connection, as the client of `host`.
    fn firefly_net_tls_client(h: i64, host: i64) -> i64 {
        let Some(c) = conn(h) else { return 0 };
        let name = text(host).into_owned();
        let t = crate::net::tls_config(false).and_then(|cfg| {
            let n = rustls::pki_types::ServerName::try_from(name).map_err(|e| format!("bad server name: {e}"))?;
            rustls::ClientConnection::new(cfg, n).map_err(|e| e.to_string())
        });
        match t {
            Ok(t) => ok(c.start_tls(t.into())),
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    // Encrypt the connection, as the server; `cfg` is from firefly_net_srv_tls.
    fn firefly_net_tls_server(h: i64, cfg: i64) -> i64 {
        let Some(c) = conn(h) else { return 0 };
        let Some(cfg) = crate::backend::server::tls_server_config(cfg) else {
            set_err("no certificate");
            return 0;
        };
        match rustls::ServerConnection::new(cfg) {
            Ok(t) => ok(c.start_tls(t.into())),
            Err(e) => {
                set_err(e.to_string());
                0
            }
        }
    }
    fn firefly_net_set_timeout(h: i64, timeout_ms: i64) {
        match get(h) {
            Some(Sock::Stream(c)) => c.set_timeout(timeout_ms),
            Some(Sock::Udp(u)) => {
                let _ = u.s.set_write_timeout((timeout_ms > 0).then(|| Duration::from_millis(timeout_ms as u64)));
            }
            _ => {}
        }
    }
    fn firefly_net_peer(h: i64) -> i64 {
        let s = conn(h).and_then(|c| c.stream.peer_addr().ok()).map(|a| a.to_string()).unwrap_or_default();
        mk_string(&s)
    }
    // Read up to `max` bytes. "" means the peer closed the connection; null means an error.
    fn firefly_net_read(h: i64, max: i64) -> i64 {
        match conn(h) {
            Some(c) => answer(c.read(max.clamp(1, 1 << 30) as usize)),
            None => 0,
        }
    }
    fn firefly_net_read_exact(h: i64, n: i64) -> i64 {
        match conn(h) {
            Some(c) => answer(c.read_exact(n.clamp(0, 1 << 40) as usize)),
            None => 0,
        }
    }
    // Read one line (without the line ending). Null at the end of the connection (then
    // firefly_net_error is "") or on error.
    fn firefly_net_read_line(h: i64, max: i64) -> i64 {
        let Some(c) = conn(h) else { return 0 };
        match c.read_line(max.max(1) as usize) {
            Ok(Some(v)) => mk_str(&v),
            Ok(None) => {
                set_err("");
                0
            }
            Err(e) => {
                set_err(describe(&e));
                0
            }
        }
    }
    fn firefly_net_write(h: i64, data: i64) -> i64 {
        match conn(h) {
            Some(c) => ok(c.write(bytes(data))),
            None => 0,
        }
    }
    // Tell the other side that nothing more will be sent.
    fn firefly_net_finish(h: i64) {
        if let Some(c) = conn(h) {
            if let Some(t) = guard(&c.tls).as_mut() {
                t.send_close_notify();
                c.tls_out(t);
            }
            let _ = c.flush();
            let _ = c.stream.shutdown(Shutdown::Write);
        }
    }
    fn firefly_net_close(h: i64) {
        let s = guard(&TABLE).1.remove(&h);
        match s {
            Some(Sock::Stream(c)) => c.close(),
            Some(Sock::Listener(l)) => {
                l.closed.store(true, SeqCst);
                offload(move || l.wake());
            }
            Some(Sock::Udp(u)) => u.closed.store(true, SeqCst),
            None => {}
        }
    }
    fn firefly_net_lookup(host: i64) -> i64 {
        let h = text(host).into_owned();
        if let Err(e) = crate::allow::connect(&h, None) {
            set_err(e);
            return 0;
        }
        let r = offload(move || (h.as_str(), 0u16).to_socket_addrs().map(|a| a.map(|a| a.ip().to_string()).collect::<Vec<_>>()));
        match r {
            Ok(mut v) => {
                v.dedup();
                list(&v.iter().map(|s| s.as_bytes()).collect::<Vec<_>>())
            }
            Err(e) => {
                set_err(format!("cannot find '{}': {}", text(host), describe(&e)));
                0
            }
        }
    }
    fn firefly_net_udp_bind(host: i64, port: i64) -> i64 {
        let Some(p) = port_of(port) else { return -1 };
        let h = text(host).into_owned();
        if let Err(e) = crate::allow::listen(p, true) {
            set_err(format!("cannot listen on {h}:{port}: {e}"));
            return -1;
        }
        let r = UdpSocket::bind((h.as_str(), p)).and_then(|s| {
            s.set_broadcast(true)?;
            s.set_read_timeout(Some(Duration::from_millis(200)))?;
            Ok(s)
        });
        match r {
            Ok(s) => insert(Sock::Udp(Arc::new(Udp { s, closed: AtomicBool::new(false) }))),
            Err(e) => {
                set_err(format!("cannot listen on {h}:{port}: {}", describe(&e)));
                -1
            }
        }
    }
    fn firefly_net_udp_send(h: i64, host: i64, port: i64, data: i64) -> i64 {
        let Some(u) = udp(h) else { return 0 };
        let Some(p) = port_of(port) else { return 0 };
        let (to, d) = (text(host).into_owned(), bytes(data).to_vec());
        if let Err(e) = crate::allow::connect(&to, Some(p)) {
            return ok(Err(Error::other(e)));
        }
        ok(offload(move || {
            // an address of the same kind as the socket's own
            let v4 = u.s.local_addr()?.is_ipv4();
            let a = (to.as_str(), p).to_socket_addrs()?.find(|a| a.is_ipv4() == v4).ok_or_else(|| Error::other(format!("cannot find '{to}'")))?;
            u.s.send_to(&d, a).map(|_| ())
        }))
    }
    // [data, host, port]; [] when `timeout_ms` (0: none) ran out; null for an error.
    fn firefly_net_udp_recv(h: i64, timeout_ms: i64) -> i64 {
        let Some(u) = udp(h) else { return 0 };
        let r = offload(move || {
            let limit = (timeout_ms > 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
            let mut b = vec![0u8; 65536];
            loop {
                if u.closed.load(SeqCst) {
                    return Err(Error::other("the socket was closed"));
                }
                if let Some(l) = limit {
                    let left = l.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Ok(None);
                    }
                    u.s.set_read_timeout(Some(left.min(Duration::from_millis(200))))?;
                }
                match u.s.recv_from(&mut b) {
                    Ok((n, a)) => {
                        b.truncate(n);
                        return Ok(Some((b, a)));
                    }
                    // (ConnectionReset: Windows reports that an earlier packet did not arrive)
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted | ErrorKind::ConnectionReset) => {}
                    Err(e) => return Err(e),
                }
            }
        });
        match r {
            Ok(None) => firefly_list_new(1),
            Ok(Some((d, a))) => list(&[&d, a.ip().to_string().as_bytes(), a.port().to_string().as_bytes()]),
            Err(e) => {
                set_err(describe(&e));
                0
            }
        }
    }
}
