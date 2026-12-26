//! The HTTP(S) client of `std/http.ffx`: HTTP/1.1, with connections that are used again,
//! redirects, gzip and proxies. It waits like `sock::Conn` does, so other threads and light
//! tasks keep running; results are copied onto the Firefly heap only afterwards. Not
//! available on wasm32 (no sockets there).

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::sock::{set_err, Conn};

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    memchr::memmem::find(h, n)
}

// ------------------------------------------------------------------ HTTP framing

const MAX_HEAD: usize = 64 * 1024;

type Headers = Vec<(Vec<u8>, Vec<u8>)>;

/// An answer without its body.
struct Head {
    version: Vec<u8>,
    status: i64,
    headers: Headers,
}

enum ReadErr {
    /// the connection was closed before the answer started
    Eof,
    Bad(String),
}

/// How the end of a body is found, and how much is left.
enum Body {
    Length(u64),
    Chunk(u64),
    /// it ends with the connection
    ToEnd,
    Done,
}

fn fill<S: Read>(io: &mut S, buf: &mut Vec<u8>) -> std::io::Result<usize> {
    let at = buf.len();
    buf.resize(at + 65536, 0);
    let r = loop {
        match io.read(&mut buf[at..]) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            r => break r,
        }
    };
    buf.truncate(at + *r.as_ref().unwrap_or(&0));
    r
}

fn header<'a>(h: &'a [(Vec<u8>, Vec<u8>)], name: &str) -> Option<&'a [u8]> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name.as_bytes())).map(|(_, v)| v.as_slice())
}

/// Read the head of an answer from `io` (`buf` holds bytes already read), and how its body ends.
fn read_head<S: Read>(io: &mut S, buf: &mut Vec<u8>, no_body: bool) -> Result<(Head, Body), ReadErr> {
    let bad = |m: &str| Err(ReadErr::Bad(m.to_string()));
    loop {
        let end = loop {
            if let Some(p) = find(buf, b"\r\n\r\n") {
                break p;
            }
            if buf.len() > MAX_HEAD {
                return bad("its header is too large");
            }
            match fill(io, buf) {
                Ok(0) if buf.is_empty() => return Err(ReadErr::Eof),
                Ok(0) => return bad("the connection was closed in the middle of the header"),
                Ok(_) => {}
                Err(e) if buf.is_empty() && matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe) => return Err(ReadErr::Eof),
                Err(e) => return Err(ReadErr::Bad(crate::sock::describe(&e))),
            }
        };
        let head: Vec<u8> = buf.drain(..end + 4).collect();
        let mut lines = head[..end].split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let first = lines.next().unwrap_or(b"");
        let mut parts = first.splitn(3, |&b| b == b' ');
        let version = parts.next().unwrap_or(b"").to_vec();
        let code = parts.next().unwrap_or(b"");
        let status = std::str::from_utf8(code).ok().filter(|c| c.len() == 3).and_then(|c| c.parse::<i64>().ok());
        let Some(status) = status.filter(|_| version.starts_with(b"HTTP/")) else {
            return Err(ReadErr::Bad(format!("malformed status line: {}", String::from_utf8_lossy(first))));
        };
        let mut headers = Vec::new();
        for l in lines.filter(|l| !l.is_empty()) {
            let Some(colon) = memchr::memchr(b':', l) else { return bad("malformed header line") };
            headers.push((l[..colon].trim_ascii().to_vec(), l[colon + 1..].trim_ascii().to_vec()));
        }
        if status < 200 && status != 101 {
            continue; // "100 Continue" and other notes before the answer
        }
        let chunked = header(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().ends_with(b"chunked"));
        let body = if no_body || matches!(status, 101 | 204 | 304) {
            Body::Done
        } else if chunked {
            Body::Chunk(0)
        } else if let Some(v) = header(&headers, "content-length") {
            match crate::backend::server::decimal(v).map(|n| n as u64) {
                Some(0) => Body::Done,
                Some(n) => Body::Length(n),
                None => return bad("bad Content-Length"),
            }
        } else {
            Body::ToEnd
        };
        return Ok((Head { version, status, headers }, body));
    }
}

/// The next bytes of a body, empty at its end.
fn read_body<S: Read>(io: &mut S, buf: &mut Vec<u8>, body: &mut Body) -> Result<Vec<u8>, String> {
    let mut more = |buf: &mut Vec<u8>| match fill(io, buf) {
        Ok(0) => Err("the connection was closed before the whole answer arrived".to_string()),
        Ok(_) => Ok(()),
        Err(e) => Err(crate::sock::describe(&e)),
    };
    let take = |buf: &mut Vec<u8>, n: u64| {
        if buf.len() as u64 <= n { std::mem::take(buf) } else { buf.drain(..n as usize).collect::<Vec<u8>>() }
    };
    match body {
        Body::Done => Ok(Vec::new()),
        Body::Length(left) => {
            if buf.is_empty() {
                more(buf)?;
            }
            let b = take(buf, *left);
            *left -= b.len() as u64;
            if *left == 0 {
                *body = Body::Done;
            }
            Ok(b)
        }
        Body::Chunk(left) => {
            if *left == 0 {
                let line = read_line(buf, &mut more)?;
                *left = crate::backend::server::chunk_size(line.as_bytes()).ok_or_else(|| format!("bad chunk size '{}'", line.chars().take(40).collect::<String>()))?;
                if *left == 0 {
                    // trailers until an empty line
                    while !read_line(buf, &mut more)?.is_empty() {}
                    *body = Body::Done;
                    return Ok(Vec::new());
                }
            }
            if buf.is_empty() {
                more(buf)?;
            }
            let b = take(buf, *left);
            *left -= b.len() as u64;
            if *left == 0 && !read_line(buf, &mut more)?.is_empty() {
                return Err("bad chunk".into());
            }
            Ok(b)
        }
        Body::ToEnd => {
            if buf.is_empty() {
                match fill(io, buf) {
                    // (many servers close TLS connections without saying so first)
                    Ok(0) => *body = Body::Done,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => *body = Body::Done,
                    Err(e) => return Err(crate::sock::describe(&e)),
                }
            }
            Ok(std::mem::take(buf))
        }
    }
}

fn read_line(buf: &mut Vec<u8>, more: &mut impl FnMut(&mut Vec<u8>) -> Result<(), String>) -> Result<String, String> {
    loop {
        if let Some(p) = find(buf, b"\r\n") {
            let l: Vec<u8> = buf.drain(..p + 2).collect();
            return Ok(String::from_utf8_lossy(&l[..p]).into_owned());
        }
        if buf.len() > MAX_HEAD {
            return Err("a line of the answer is too long".into());
        }
        more(buf)?;
    }
}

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

// ------------------------------------------------------------------ client

/// A connection of the client. Threads and light tasks of the program use `Conn`; the
/// compiler and the threads behind `fetch` have no Firefly thread and use plain sockets.
enum Io {
    Task(Arc<Conn>),
    Tcp(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Io {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Io::Task(c) => c.read(b.len()).map(|v| {
                b[..v.len()].copy_from_slice(&v);
                v.len()
            }),
            Io::Tcp(s) => s.read(b),
            Io::Tls(s) => s.read(b),
        }
    }
}

impl Write for Io {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Io::Task(c) => c.write(b).map(|_| b.len()),
            Io::Tcp(s) => s.write(b),
            Io::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Io::Tls(s) => s.flush(),
            _ => Ok(()),
        }
    }
}

/// Connections that wait for the next request to the same place.
static IDLE: Mutex<BTreeMap<String, Vec<(Arc<Conn>, Instant)>>> = Mutex::new(BTreeMap::new());
const IDLE_PER_HOST: usize = 64;
const IDLE_TIME: Duration = Duration::from_secs(60);

fn idle_take(key: &str) -> Option<Arc<Conn>> {
    loop {
        let (c, since) = {
            let mut m = IDLE.lock().unwrap_or_else(|e| e.into_inner());
            let list = m.get_mut(key)?;
            let got = list.pop();
            if list.is_empty() {
                m.remove(key);
            }
            got?
        };
        if since.elapsed() < IDLE_TIME && c.still_open() {
            return Some(c);
        }
        c.close();
    }
}

fn idle_put(key: String, c: Arc<Conn>) {
    let old: Vec<_> = {
        let mut m = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        let list = m.entry(key).or_default();
        list.push((c, Instant::now()));
        let surplus = list.len().saturating_sub(IDLE_PER_HOST);
        let mut old: Vec<_> = list.drain(..surplus).collect();
        m.retain(|_, l| {
            let n = l.iter().take_while(|x| x.1.elapsed() > IDLE_TIME).count();
            old.extend(l.drain(..n));
            !l.is_empty()
        });
        old
    };
    for (c, _) in old {
        c.close();
    }
}

/// What to ask for.
struct Ask<'a> {
    method: &'a str,
    /// names and values in turn
    headers: &'a [Vec<u8>],
    timeout: Option<Duration>,
    /// for a Firefly thread or light task
    task: bool,
}

/// A request that is on its way, or its answer.
struct Call {
    io: Io,
    buf: Vec<u8>,
    body: Body,
    key: String,
    /// this connection served a request before
    used: bool,
    head_only: bool,
    /// the request body goes out in chunks
    chunked: bool,
    keep: bool,
    unzip: Option<flate2::write::MultiGzDecoder<Vec<u8>>>,
    url: String,
}

/// The proxy for a URL that the environment names, as other programs understand it.
fn proxy_for(u: &Url) -> Option<String> {
    let env = |n: &str| std::env::var(n).or_else(|_| std::env::var(n.to_ascii_lowercase())).ok().filter(|v| !v.is_empty());
    let host = u.host.to_ascii_lowercase();
    if host == "localhost" || host == "::1" || host.starts_with("127.") {
        return None;
    }
    // (HTTP_PROXY in capitals could come from a request header in a CGI program)
    let p = if u.tls { env("HTTPS_PROXY") } else { std::env::var("http_proxy").ok().filter(|v| !v.is_empty()) }.or_else(|| env("ALL_PROXY"))?;
    let off = env("NO_PROXY").unwrap_or_default();
    let skip = off.split(',').map(|s| s.trim().trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase()).any(|s| s == "*" || (!s.is_empty() && (host == s || host.ends_with(&format!(".{s}")))));
    (!skip && !p.starts_with("socks")).then_some(p)
}

fn connect_url(u: &Url, a: &Ask, proxy: Option<&str>) -> Result<Io, String> {
    let wait = a.timeout.or(Some(Duration::from_secs(30)));
    let dial = {
        let (host, port, tls, proxy) = (u.host.clone(), u.port, u.tls, proxy.map(str::to_string));
        move || match proxy {
            Some(p) if tls => connect_through(&p, &host, port, wait),
            Some(p) => {
                let at = parse_url(&format!("http://{}", p.split("://").last().unwrap_or(&p).trim_end_matches('/'))).map_err(|e| format!("bad proxy address: {e}"))?;
                connect(&at.host, at.port, wait)
            }
            None => connect(&host, port, wait),
        }
    };
    let tls = || {
        let name = rustls::pki_types::ServerName::try_from(u.host.clone()).map_err(|e| format!("bad TLS server name: {e}"))?;
        rustls::ClientConnection::new(tls_config(false)?, name).map_err(|e| format!("TLS error: {e}"))
    };
    if a.task {
        let c = Conn::new(crate::wait::offload(dial)?);
        c.set_timeout(a.timeout.map_or(0, |t| t.as_millis() as i64));
        if u.tls {
            c.start_tls(tls()?.into()).map_err(|e| format!("no secure connection to {}: {}", u.host, crate::sock::describe(&e)))?;
        }
        return Ok(Io::Task(c));
    }
    let tcp = dial()?;
    let _ = tcp.set_read_timeout(a.timeout);
    let _ = tcp.set_write_timeout(a.timeout);
    let _ = tcp.set_nodelay(true);
    Ok(if u.tls { Io::Tls(Box::new(rustls::StreamOwned::new(tls()?, tcp))) } else { Io::Tcp(tcp) })
}

/// The characters of the names in HTTP.
fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

pub(crate) fn check_header(name: &[u8], value: &[u8]) -> Result<(), String> {
    if value.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(format!("the header '{}' contains a line end", String::from_utf8_lossy(name).trim()));
    }
    if name.is_empty() || !name.iter().all(|&b| is_token(b)) {
        return Err(format!("{:?} is not the name of a header", String::from_utf8_lossy(name)));
    }
    Ok(())
}

/// Send the head of a request. `length`: of the body; -1: not known.
fn open(a: &Ask, url: &str, length: i64, fresh: bool) -> Result<Call, String> {
    let u = parse_url(url)?;
    // here and not where it connects: a proxy, or a connection still open, is on the way there
    crate::allow::connect(&u.host, Some(u.port))?;
    if a.method.is_empty() || !a.method.bytes().all(is_token) {
        return Err(format!("{:?} is not a method of HTTP", a.method));
    }
    let proxy = proxy_for(&u);
    let through = proxy.as_deref().filter(|_| !u.tls);
    let mut req = Vec::new();
    let has = |n: &str| a.headers.chunks(2).any(|p| p[0].eq_ignore_ascii_case(n.as_bytes()));
    let shown = if u.host.contains(':') { format!("[{}]", u.host) } else { u.host.clone() };
    let place = if u.port == if u.tls { 443 } else { 80 } { shown } else { format!("{shown}:{}", u.port) };
    let whole = through.map_or(String::new(), |_| format!("http://{place}"));
    req.extend_from_slice(format!("{} {whole}{} HTTP/1.1\r\n", a.method, u.path).as_bytes());
    if !has("host") {
        req.extend_from_slice(format!("Host: {place}\r\n").as_bytes());
    }
    if !has("user-agent") {
        req.extend_from_slice(b"User-Agent: firefly-http\r\n");
    }
    if !has("accept") {
        req.extend_from_slice(b"Accept: */*\r\n");
    }
    let zip = !has("accept-encoding") && !has("range");
    if zip {
        req.extend_from_slice(b"Accept-Encoding: gzip\r\n");
    }
    for p in a.headers.chunks(2) {
        if p.len() == 2 && !["connection", "content-length", "transfer-encoding"].iter().any(|n| p[0].eq_ignore_ascii_case(n.as_bytes())) {
            check_header(&p[0], &p[1])?;
            req.extend_from_slice(&p[0]);
            req.extend_from_slice(b": ");
            req.extend_from_slice(&p[1]);
            req.extend_from_slice(b"\r\n");
        }
    }
    if let Some((login, _)) = through.and_then(|p| p.split("://").last()).and_then(|p| p.rsplit_once('@')) {
        req.extend_from_slice(format!("Proxy-Authorization: Basic {}\r\n", crate::backend::crypto::b64_encode(login.as_bytes(), false)).as_bytes());
    }
    if !a.task {
        req.extend_from_slice(b"Connection: close\r\n");
    }
    if length < 0 {
        req.extend_from_slice(b"Transfer-Encoding: chunked\r\n");
    } else if length > 0 || matches!(a.method, "POST" | "PUT" | "PATCH") {
        req.extend_from_slice(format!("Content-Length: {length}\r\n").as_bytes());
    }
    req.extend_from_slice(b"\r\n");
    let key = format!("{} {place} {}", u.tls, proxy.as_deref().unwrap_or(""));
    let old = if a.task && !fresh { idle_take(&key) } else { None };
    let used = old.is_some();
    let io = match old {
        Some(c) => {
            c.set_timeout(a.timeout.map_or(0, |t| t.as_millis() as i64));
            Io::Task(c)
        }
        None => connect_url(&u, a, proxy.as_deref())?,
    };
    let mut call = Call {
        io,
        buf: Vec::new(),
        body: Body::Done,
        key,
        used,
        head_only: a.method == "HEAD",
        chunked: length < 0,
        keep: false,
        unzip: zip.then(|| flate2::write::MultiGzDecoder::new(Vec::new())),
        url: url.to_string(),
    };
    // (if a kept connection breaks here, reading the answer shows it)
    let r = call.send_raw(&req);
    if !used {
        r?;
    }
    Ok(call)
}

impl Call {
    fn send_raw(&mut self, b: &[u8]) -> Result<(), String> {
        self.io.write_all(b).and_then(|_| self.io.flush()).map_err(|e| format!("cannot send the request: {}", crate::sock::describe(&e)))
    }

    /// A piece of the request body.
    fn send(&mut self, b: &[u8]) -> Result<(), String> {
        if !self.chunked {
            return self.send_raw(b);
        }
        if b.is_empty() {
            return Ok(());
        }
        let mut c = format!("{:x}\r\n", b.len()).into_bytes();
        c.extend_from_slice(b);
        c.extend_from_slice(b"\r\n");
        self.send_raw(&c)
    }

    /// The request is complete: wait for the head of the answer.
    fn answer(&mut self) -> Result<Head, ReadErr> {
        if std::mem::take(&mut self.chunked) {
            // (the server may have answered already and not want the rest)
            let _ = self.send_raw(b"0\r\n\r\n");
        }
        let (mut head, body) = read_head(&mut self.io, &mut self.buf, self.head_only)?;
        self.body = body;
        let says = |w: &[u8]| header(&head.headers, "connection").is_some_and(|v| v.eq_ignore_ascii_case(w));
        self.keep = (head.version == b"HTTP/1.1" && !says(b"close") || says(b"keep-alive")) && !matches!(self.body, Body::ToEnd) && head.status != 101;
        if header(&head.headers, "content-encoding").is_none_or(|v| !v.eq_ignore_ascii_case(b"gzip")) || matches!(self.body, Body::Done) {
            self.unzip = None;
        }
        if self.unzip.is_some() {
            head.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(b"content-encoding") && !k.eq_ignore_ascii_case(b"content-length"));
        }
        Ok(head)
    }

    /// The next piece of the answer's body, empty at its end.
    fn read(&mut self) -> Result<Vec<u8>, String> {
        loop {
            let b = read_body(&mut self.io, &mut self.buf, &mut self.body)?;
            let Some(z) = &mut self.unzip else {
                if b.is_empty() && !matches!(self.body, Body::Done) {
                    continue;
                }
                return Ok(b);
            };
            let bad = |e: std::io::Error| format!("the answer is damaged (gzip): {e}");
            z.write_all(&b).map_err(bad)?;
            let ended = b.is_empty() && matches!(self.body, Body::Done);
            if ended {
                z.try_finish().map_err(bad)?;
            }
            let out = std::mem::take(z.get_mut());
            if ended {
                self.unzip = None;
            }
            if !out.is_empty() || ended {
                return Ok(out);
            }
        }
    }

    /// Done with it: the connection can serve again if the answer was read to its end.
    fn finish(self) {
        if let Io::Task(c) = self.io {
            if self.keep && matches!(self.body, Body::Done) && self.buf.is_empty() {
                idle_put(self.key, c);
            } else {
                c.close();
            }
        }
    }
}

/// A request whose body is at hand, until the head of the answer; follows up to `redirects`.
fn whole(a: &Ask, url: &str, body: &[u8], mut redirects: i64) -> Result<(Head, Call), String> {
    let mut url = url.to_string();
    let mut method = a.method.to_string();
    let mut headers = a.headers.to_vec();
    let mut body = body;
    loop {
        let ask = Ask { method: &method, headers: &headers, timeout: a.timeout, task: a.task };
        let mut fresh = false;
        let (head, call) = loop {
            let mut call = open(&ask, &url, body.len() as i64, fresh)?;
            let sent = call.send_raw(body);
            match call.answer() {
                Ok(h) => break (h, call),
                // a connection kept from an earlier request, which the server closed just now
                Err(ReadErr::Eof) if call.used => fresh = true,
                Err(ReadErr::Eof) => return Err(sent.err().unwrap_or("the server closed the connection without an answer".into())),
                Err(ReadErr::Bad(m)) if m == "timed out" => return Err("no answer in time".into()),
                Err(ReadErr::Bad(m)) => return Err(format!("bad answer: {m}")),
            }
        };
        let to = header(&head.headers, "location").map(|v| String::from_utf8_lossy(v).into_owned());
        let Some(to) = to.filter(|_| redirects != 0 && matches!(head.status, 301 | 302 | 303 | 307 | 308)) else {
            return Ok((head, call));
        };
        if redirects == 1 {
            return Err(format!("too many redirects at {url}"));
        }
        redirects -= 1;
        let mut call = call;
        // (a short text usually: reading it keeps the connection)
        while matches!(call.body, Body::Length(n) if n < 65536) && call.read()?.len() > 0 {}
        call.finish();
        let next = join_url(&url, &to)?;
        let (from, new) = (parse_url(&url)?, parse_url(&next)?);
        if from.tls && !new.tls {
            return Err(format!("{url} redirects to an address that is not secure: {next}"));
        }
        if (&from.host, from.port) != (&new.host, new.port) {
            // what is meant for one server is not told to another
            headers = headers.chunks(2).filter(|p| !["authorization", "cookie", "host", "proxy-authorization"].iter().any(|n| p[0].eq_ignore_ascii_case(n.as_bytes()))).flatten().cloned().collect();
        }
        if head.status == 303 || (matches!(head.status, 301 | 302) && method == "POST") {
            if method != "HEAD" {
                method = "GET".into();
            }
            body = &[];
            headers = headers.chunks(2).filter(|p| !p[0].to_ascii_lowercase().starts_with(b"content-")).flatten().cloned().collect();
        }
        url = next;
    }
}

/// The address `to` in a page at `base`.
fn join_url(base: &str, to: &str) -> Result<String, String> {
    let to = to.split('#').next().unwrap_or("");
    if to.starts_with("http://") || to.starts_with("https://") {
        return Ok(to.to_string());
    }
    let scheme = base.find("://").map_or(0, |i| i + 3);
    if let Some(rest) = to.strip_prefix("//") {
        return Ok(format!("{}{rest}", &base[..scheme]));
    }
    if to.contains("://") {
        return Err(format!("a redirect to '{to}' is not possible"));
    }
    let root = base[scheme..].find(['/', '?']).map_or(base.len(), |i| scheme + i);
    if to.starts_with('/') {
        return Ok(format!("{}{to}", &base[..root]));
    }
    let path = base[root..].split('?').next().unwrap_or("");
    let folder = if to.starts_with('?') { path } else { &path[..path.rfind('/').map_or(0, |i| i + 1)] };
    // `..` and `.`
    let mut parts: Vec<&str> = Vec::new();
    let (p, q) = to.split_once('?').map_or((to, None), |(p, q)| (p, Some(q)));
    let all = format!("{}{p}", if folder.is_empty() { "/" } else { folder });
    for s in all[1..].split('/') {
        match s {
            ".." => drop(parts.pop()),
            "." => {}
            s => parts.push(s),
        }
    }
    if all.ends_with("/..") || all.ends_with("/.") {
        parts.push("");
    }
    Ok(format!("{}/{}{}", &base[..root], parts.join("/"), q.map_or(String::new(), |q| format!("?{q}"))))
}

/// A whole request; the body of the answer may have up to `max` bytes.
fn fetch(a: &Ask, url: &str, body: &[u8], redirects: i64) -> Result<(Head, Vec<u8>, String), String> {
    let (head, mut call) = whole(a, url, body, redirects)?;
    let mut all = Vec::new();
    loop {
        let b = call.read().map_err(|m| if m == "timed out" { "no answer in time".to_string() } else { format!("bad answer: {m}") })?;
        if b.is_empty() {
            break;
        }
        if all.len() + b.len() > MAX_WHOLE {
            return Err("the answer is larger than 1 GB: use HttpClient.stream or download".into());
        }
        if all.is_empty() { all = b } else { all.extend_from_slice(&b) }
    }
    let url = std::mem::take(&mut call.url);
    call.finish();
    Ok((head, all, url))
}

const MAX_WHOLE: usize = 1 << 30;

/// A complete client request for the non-blocking `fetch` API (rt/src/fetch.rs):
/// (status, headers, body) or an error message.
#[allow(clippy::type_complexity)]
pub(crate) fn client_fetch(method: &str, url: &str, headers: &[Vec<u8>], body: &[u8], timeout: Option<Duration>) -> Result<(i64, Headers, Vec<u8>), String> {
    let (h, b, _) = fetch(&Ask { method, headers, timeout, task: false }, url, body, 11)?;
    Ok((h.status, h.headers, b))
}

/// GET a file for `firefly upgrade`: follows redirects, and goes through the proxy the
/// environment names. Returns (status, body).
pub fn download(url: &str) -> Result<(i64, Vec<u8>), String> {
    let (h, b, _) = fetch(&Ask { method: "GET", headers: &[], timeout: Some(Duration::from_secs(60)), task: false }, url, &[], 11)?;
    Ok((h.status, b))
}

/// Requests whose body, or whose answer, goes in pieces. A call in use is out of the table.
static CALLS: Mutex<(i64, BTreeMap<i64, Option<Call>>)> = Mutex::new((1, BTreeMap::new()));

fn calls() -> std::sync::MutexGuard<'static, (i64, BTreeMap<i64, Option<Call>>)> {
    CALLS.lock().unwrap_or_else(|e| e.into_inner())
}

fn with_call<R>(h: i64, f: impl FnOnce(&mut Call) -> Result<R, String>) -> Result<R, String> {
    let taken = calls().1.get_mut(&h).map(|c| c.take());
    let mut c = match taken {
        None => return Err("the request was closed".into()),
        Some(None) => return Err("the request is in use by another thread".into()),
        Some(Some(c)) => c,
    };
    let r = f(&mut c);
    if let Some(slot) = calls().1.get_mut(&h) {
        *slot = Some(c);
    }
    r
}

fn keep_call(c: Call) -> i64 {
    let mut t = calls();
    let id = t.0;
    t.0 += 1;
    t.1.insert(id, Some(c));
    id
}

/// [version, status, address, name, value, ..., body]
fn answer_list(h: &Head, url: &str, body: &[u8]) -> i64 {
    let l = firefly_list_new(1);
    let push = |b: &[u8]| {
        let s = mk_str(b);
        firefly_list_push(l, s);
    };
    push(&h.version);
    push(h.status.to_string().as_bytes());
    push(url.as_bytes());
    for (k, v) in &h.headers {
        push(k);
        push(v);
    }
    push(body);
    l
}

/// Open a tunnel to `host:port` through the HTTP proxy at `proxy`.
fn connect_through(proxy: &str, host: &str, port: u16, timeout: Option<Duration>) -> Result<TcpStream, String> {
    let at = proxy.split("://").last().unwrap_or(proxy).trim_end_matches('/');
    let (login, at) = at.rsplit_once('@').map_or((None, at), |(l, a)| (Some(l), a));
    let p = parse_url(&format!("http://{at}")).map_err(|e| format!("bad proxy address: {e}"))?;
    let mut s = connect(&p.host, p.port, timeout)?;
    let _ = s.set_read_timeout(timeout);
    let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(l) = login {
        req += &format!("Proxy-Authorization: Basic {}\r\n", crate::backend::crypto::b64_encode(l.as_bytes(), false));
    }
    s.write_all((req + "\r\n").as_bytes()).map_err(|e| format!("proxy {at}: {e}"))?;
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    // byte by byte: what follows the answer belongs to the tunnel
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 << 10 || s.read(&mut b).map_err(|e| format!("proxy {at}: {e}"))? == 0 {
            return Err(format!("proxy {at} closed the connection"));
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
    if line.split(' ').nth(1) != Some("200") {
        return Err(format!("proxy {at} refused to connect to {host}: {line}"));
    }
    Ok(s)
}

struct Url {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(u: &str) -> Result<Url, String> {
    let (tls, rest) = if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else {
        return Err(format!("unsupported URL '{u}' (expected http:// or https://)"));
    };
    // What stands here goes into the request as it is: a line end would add headers of somebody
    // else's, or a whole second request.
    if let Some(c) = rest.chars().find(|c| c.is_control()) {
        return Err(format!("the URL {u:?} contains the character {c:?}"));
    }
    let (auth, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let path = if path.starts_with('?') { format!("/{path}") } else { path };
    let path = if path.starts_with('#') { "/".to_string() } else { path.split('#').next().unwrap_or("/").replace(' ', "%20") };
    // `http://good.example\\@other.example`: browsers go to the first of these, others to the second
    if auth.contains(['\\', ' ', '<', '>', '"', '^', '`', '{', '|', '}']) {
        return Err(format!("the host in the URL {u:?} is not a host"));
    }
    let auth = auth.rsplit('@').next().unwrap_or(auth);
    let (host, port) = if let Some(r) = auth.strip_prefix('[') {
        let close = r.find(']').ok_or("bad IPv6 address in URL")?;
        let h = &r[..close];
        let p = r[close + 1..].strip_prefix(':');
        (h.to_string(), p)
    } else {
        match auth.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (auth.to_string(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| format!("bad port in URL '{u}'"))?,
        None => {
            if tls {
                443
            } else {
                80
            }
        }
    };
    if host.is_empty() {
        return Err(format!("missing host in URL '{u}'"));
    }
    Ok(Url { tls, host, port, path })
}

use crate::sock::dial as connect;

/// Accepts any certificate: for connections that are only to be encrypted, not checked.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS settings for clients. Trusted are the certificate authorities of Mozilla's list, those
/// of the operating system (so a company's own work) and those in the PEM file FIREFLY_CA_FILE.
/// `any`: accept every certificate.
pub(crate) fn tls_config(any: bool) -> Result<Arc<rustls::ClientConfig>, String> {
    static CFG: [OnceLock<Result<Arc<rustls::ClientConfig>, String>>; 2] = [const { OnceLock::new() }; 2];
    CFG[any as usize]
        .get_or_init(|| {
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let b = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
            if any {
                return Ok(Arc::new(b.dangerous().with_custom_certificate_verifier(Arc::new(AnyCert(provider))).with_no_client_auth()));
            }
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            // (it reads SSL_CERT_FILE too)
            for c in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(c);
            }
            if let Ok(path) = std::env::var("FIREFLY_CA_FILE") {
                use rustls::pki_types::pem::PemObject;
                let it = rustls::pki_types::CertificateDer::pem_file_iter(&path).map_err(|e| format!("cannot read FIREFLY_CA_FILE={path}: {e}"))?;
                for c in it.flatten() {
                    let _ = roots.add(c);
                }
            }
            Ok(Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
        })
        .clone()
}

/// (host, port, path) of an http(s) URL, for the WebSocket client.
pub(crate) fn parse_url_pub(u: &str) -> Result<(String, u16, String), String> {
    parse_url(u).map(|u| (u.host, u.port, u.path))
}
pub(crate) fn connect_pub(host: &str, port: u16, timeout: Option<Duration>) -> Result<TcpStream, String> {
    connect(host, port, timeout)
}
pub(crate) fn tls_config_pub() -> Result<Arc<rustls::ClientConfig>, String> {
    tls_config(false)
}
pub(crate) fn list_strings_pub(l: i64) -> Vec<Vec<u8>> {
    list_strings(l)
}

// ------------------------------------------------------------------ dates

/// RFC 7231 date ("Sun, 06 Nov 1994 08:49:37 GMT") for a Unix time in seconds.
pub fn http_date(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mn = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(mo - 1) as usize];
    format!("{wd}, {d:02} {mn} {y} {h:02}:{m:02}:{s:02} GMT")
}

fn millis(ms: i64) -> Option<Duration> {
    (ms > 0).then(|| Duration::from_millis(ms as u64))
}

crate::rt_functions! { table_net;
    // Perform an HTTP(S) request: [version, status, address, name, value, ..., body] or [] on
    // failure (message in `__net_error()`).
    fn firefly_http_fetch(method: i64, url: i64, headers: i64, body: i64, timeout_ms: i64, redirects: i64) -> i64 {
        let m = text(method).to_ascii_uppercase();
        let hs = list_strings(headers);
        let a = Ask { method: &m, headers: &hs, timeout: millis(timeout_ms), task: true };
        match fetch(&a, &text(url).into_owned(), &bytes(body).to_vec(), if redirects > 0 { redirects + 1 } else { 0 }) {
            Ok((h, b, url)) => answer_list(&h, &url, &b),
            Err(e) => {
                set_err(e);
                firefly_list_new(1)
            }
        }
    }
    // Send the head of a request whose body comes with firefly_http_send (`length` bytes, -1:
    // not known). Returns a handle, 0 on failure.
    fn firefly_http_open(method: i64, url: i64, headers: i64, length: i64, timeout_ms: i64) -> i64 {
        let m = text(method).to_ascii_uppercase();
        let hs = list_strings(headers);
        let a = Ask { method: &m, headers: &hs, timeout: millis(timeout_ms), task: true };
        match open(&a, &text(url).into_owned(), length, false) {
            Ok(c) => keep_call(c),
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    fn firefly_http_send(h: i64, data: i64) -> i64 {
        let data = bytes(data).to_vec();
        match with_call(h, |c| c.send(&data)) {
            Ok(()) => 1,
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    // The head of the answer, as from firefly_http_fetch; [] on failure.
    fn firefly_http_answer(h: i64) -> i64 {
        let r = with_call(h, |c| match c.answer() {
            Ok(h) => Ok((h, c.url.clone())),
            Err(ReadErr::Eof) => Err("the server closed the connection without an answer".into()),
            Err(ReadErr::Bad(m)) if m == "timed out" => Err("no answer in time".into()),
            Err(ReadErr::Bad(m)) => Err(format!("bad answer: {m}")),
        });
        match r {
            Ok((h, url)) => answer_list(&h, &url, b""),
            Err(e) => {
                set_err(e);
                firefly_list_new(1)
            }
        }
    }
    // A request with its whole body; the answer's body is read in pieces. The list of
    // firefly_http_fetch with the handle as the body, or [].
    fn firefly_http_stream(method: i64, url: i64, headers: i64, body: i64, timeout_ms: i64, redirects: i64) -> i64 {
        let m = text(method).to_ascii_uppercase();
        let hs = list_strings(headers);
        let a = Ask { method: &m, headers: &hs, timeout: millis(timeout_ms), task: true };
        match whole(&a, &text(url).into_owned(), &bytes(body).to_vec(), if redirects > 0 { redirects + 1 } else { 0 }) {
            Ok((h, c)) => {
                let url = c.url.clone();
                let id = keep_call(c);
                answer_list(&h, &url, id.to_string().as_bytes())
            }
            Err(e) => {
                set_err(e);
                firefly_list_new(1)
            }
        }
    }
    // The next piece of an answer's body: [] at its end, ["", message] on failure.
    fn firefly_http_read(h: i64) -> i64 {
        let r = with_call(h, |c| c.read());
        let l = firefly_list_new(1);
        let push = |b: &[u8]| {
            let s = mk_str(b);
            firefly_list_push(l, s);
        };
        match r {
            Ok(b) if b.is_empty() => {}
            Ok(b) => push(&b),
            Err(e) => {
                push(b"");
                push(e.as_bytes());
            }
        }
        l
    }
    fn firefly_http_close(h: i64) {
        let c = calls().1.remove(&h);
        if let Some(Some(c)) = c {
            c.finish();
        }
    }
    fn firefly_join_url(base: i64, to: i64) -> i64 {
        mk_string(&join_url(&text(base), &text(to)).unwrap_or_default())
    }
    fn firefly_http_date() -> i64 {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        mk_string(&http_date(secs))
    }
    fn firefly_eprint(s: i64) {
        let b = bytes(s).to_vec();
        let mut e = std::io::stderr().lock();
        let _ = e.write_all(&b);
        let _ = e.write_all(b"\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates_and_urls() {
        assert_eq!(http_date(784111777), "Sun, 06 Nov 1994 08:49:37 GMT");
        let u = parse_url("http://example.com:8080/a/b?x=1#frag").unwrap();
        assert_eq!((u.tls, u.host.as_str(), u.port, u.path.as_str()), (false, "example.com", 8080, "/a/b?x=1"));
        let u = parse_url("https://[::1]?q").unwrap();
        assert_eq!((u.tls, u.host.as_str(), u.port, u.path.as_str()), (true, "::1", 443, "/?q"));
        assert!(parse_url("ftp://x").is_err());
        let to = |u: &str| parse_url(u).map(|u| (u.host, u.path));
        assert_eq!(to("http://a.example#@b.example/x").unwrap(), ("a.example".into(), "/".into()));
        assert_eq!(to("http://a.example/x y?q=1 2").unwrap().1, "/x%20y?q=1%202");
        for bad in ["http://a.example/\r\nX: y", "http://a.example\r\n/", "http://a.example/\0", "http://a.example\\@b.example/", "http://a b/"] {
            assert!(to(bad).is_err(), "{bad:?}");
        }
        assert!(check_header(b"X-One", b"two").is_ok());
        for (n, v) in [("X", "a\r\nY: b"), ("X\r\nY", "b"), ("X Y", "b"), ("X:", "b"), ("", "b")] {
            assert!(check_header(n.as_bytes(), v.as_bytes()).is_err(), "{n:?}");
        }
    }
    #[test]
    fn relative_addresses() {
        let j = |to: &str| join_url("https://h.org:81/a/b?q=1", to).unwrap();
        assert_eq!(j("/x?y"), "https://h.org:81/x?y");
        assert_eq!(j("c"), "https://h.org:81/a/c");
        assert_eq!(j("../c#p"), "https://h.org:81/c");
        assert_eq!(j("?z"), "https://h.org:81/a/b?z");
        assert_eq!(j("//o.net/k"), "https://o.net/k");
        assert_eq!(j("http://o.net"), "http://o.net");
        assert!(join_url("http://h", "ftp://x").is_err());
        assert_eq!(join_url("http://h", "k").unwrap(), "http://h/k");
    }
    #[test]
    fn framing() {
        // a few bytes at a time, to exercise buffering
        struct Slow(std::io::Cursor<Vec<u8>>);
        impl Read for Slow {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                let n = b.len().min(7);
                self.0.read(&mut b[..n])
            }
        }
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext\r\npedia\r\n0\r\nT: x\r\n\r\nHTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\nhiHTTP/1.0 200 OK\r\n\r\nthe rest";
        let mut io = Slow(std::io::Cursor::new(raw.to_vec()));
        let mut buf = Vec::new();
        for (status, text) in [(200, "Wikipedia"), (404, "hi"), (200, "the rest")] {
            let (h, mut body) = read_head(&mut io, &mut buf, false).ok().unwrap();
            assert_eq!(h.status, status);
            let mut all = Vec::new();
            while !matches!(body, Body::Done) {
                all.extend(read_body(&mut io, &mut buf, &mut body).unwrap());
            }
            assert_eq!(all, text.as_bytes());
        }
        assert!(matches!(read_head(&mut io, &mut buf, false), Err(ReadErr::Eof)));
    }
}
