//! PostgreSQL client for `Pg` (std/db.ffx): the frontend/backend wire protocol v3 over TCP,
//! written directly (no async runtime), with a connection pool shared by all threads.
//!
//! * Authentication: trust, cleartext, MD5 and SCRAM-SHA-256 (the default since PostgreSQL 14).
//! * Queries use the extended protocol (Parse/Bind/Execute/Sync) with every parameter sent as
//!   text and typed by the server, so values are never spliced into SQL. `?` placeholders are
//!   rewritten to `$1, $2, ...` (outside quotes) so SQLite-style SQL works unchanged.
//! * Results come back in text format and are converted by column type (int, float, bool,
//!   NULL, else text) into the same tape the SQLite binding uses (see db.rs), plus kind 4 = bool.
//! * A handle > 0 is a pool (each call borrows a connection); a handle < 0 is one connection
//!   checked out of a pool (for transactions).
//! No TLS to the database (sslmode=require is refused); use a local socket or a private network.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::thread::blocking;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

thread_local! {
    static PG_ERR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    static PG_CHANGES: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

fn set_err(s: impl Into<String>) {
    PG_ERR.with(|e| *e.borrow_mut() = s.into());
}

#[derive(Clone)]
struct Params {
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
    connect_timeout: Duration,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// postgres://user:password@host:port/database?connect_timeout=10
fn parse_url(u: &str) -> Result<Params, String> {
    let rest = u.strip_prefix("postgres://").or_else(|| u.strip_prefix("postgresql://")).ok_or_else(|| format!("unsupported database URL '{u}' (expected postgres://user:password@host:port/database)"))?;
    let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (auth_host, db) = main.split_once('/').unwrap_or((main, ""));
    let (auth, hostport) = match auth_host.rsplit_once('@') {
        Some((a, h)) => (a, h),
        None => ("", auth_host),
    };
    let (user, password) = match auth.split_once(':') {
        Some((u, p)) => (pct_decode(u), pct_decode(p)),
        None => (pct_decode(auth), String::new()),
    };
    let (host, port) = if let Some(r) = hostport.strip_prefix('[') {
        let close = r.find(']').ok_or("bad IPv6 address in the database URL")?;
        (r[..close].to_string(), r[close + 1..].strip_prefix(':').map(|s| s.to_string()))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.to_string())),
            None => (hostport.to_string(), None),
        }
    };
    let port = match port {
        Some(p) if !p.is_empty() => p.parse::<u16>().map_err(|_| format!("bad port in the database URL '{u}'"))?,
        _ => 5432,
    };
    let mut p = Params {
        host: if host.is_empty() { "localhost".into() } else { pct_decode(&host) },
        port,
        user: if user.is_empty() { std::env::var("USER").unwrap_or_else(|_| "postgres".into()) } else { user },
        password,
        database: String::new(),
        connect_timeout: Duration::from_secs(10),
    };
    p.database = if db.is_empty() { p.user.clone() } else { pct_decode(db) };
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        match k {
            "connect_timeout" => p.connect_timeout = Duration::from_secs(v.parse().unwrap_or(10)),
            "sslmode" if v != "disable" && v != "prefer" && v != "allow" => {
                return Err(format!("sslmode={v} is not supported (no TLS to PostgreSQL yet); use sslmode=disable on a trusted network"))
            }
            "password" => p.password = pct_decode(v),
            "user" => p.user = pct_decode(v),
            _ => {}
        }
    }
    Ok(p)
}

// ---------------------------------------------------------------- md5 (for MD5 auth only)

fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = input.to_vec();
    let bits = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f2 = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f2.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..].copy_from_slice(&d0.to_le_bytes());
    out
}

// ---------------------------------------------------------------- connection

struct Conn {
    s: TcpStream,
    buf: Vec<u8>,
    broken: bool,
    /// transaction status from the last ReadyForQuery: b'I' idle, b'T' in a transaction, b'E' failed
    tx: u8,
}

/// A decoded result: column names and types, cells (None = NULL), command tag.
struct QueryResult {
    cols: Vec<(String, u32)>,
    rows: Vec<Vec<Option<Vec<u8>>>>,
    tag: String,
}

fn cstr(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(s.as_bytes());
    b.push(0);
}

fn msg(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(body.len() + 5);
    m.push(kind);
    m.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
    m.extend_from_slice(body);
    m
}

fn server_error(body: &[u8]) -> String {
    let mut sev = String::new();
    let mut code = String::new();
    let mut text = String::new();
    let mut detail = String::new();
    for f in body.split(|&b| b == 0) {
        if f.is_empty() {
            continue;
        }
        let v = String::from_utf8_lossy(&f[1..]).into_owned();
        match f[0] {
            b'S' => sev = v,
            b'C' => code = v,
            b'M' => text = v,
            b'D' => detail = v,
            _ => {}
        }
    }
    let mut s = format!("{sev} {code}: {text}");
    if !detail.is_empty() {
        s.push_str(&format!(" ({detail})"));
    }
    s
}

impl Conn {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.s.write_all(data).map_err(|e| {
            self.broken = true;
            format!("database connection lost: {e}")
        })
    }

    /// Next backend message (type, body).
    fn recv(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            if self.buf.len() >= 5 {
                let len = i32::from_be_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]) as usize;
                if len < 4 {
                    self.broken = true;
                    return Err("protocol error from the database server".into());
                }
                if self.buf.len() >= len + 1 {
                    let kind = self.buf[0];
                    let body = self.buf[5..len + 1].to_vec();
                    self.buf.drain(..len + 1);
                    return Ok((kind, body));
                }
            }
            let mut tmp = [0u8; 65536];
            match self.s.read(&mut tmp) {
                Ok(0) => {
                    self.broken = true;
                    return Err("the database server closed the connection".into());
                }
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.broken = true;
                    return Err(format!("database connection lost: {e}"));
                }
            }
        }
    }

    fn connect(p: &Params) -> Result<Conn, String> {
        let s = crate::net::connect_pub(&p.host, p.port, Some(p.connect_timeout)).map_err(|e| format!("cannot connect to PostgreSQL: {e}"))?;
        let _ = s.set_nodelay(true);
        let mut c = Conn { s, buf: Vec::new(), broken: false, tx: b'I' };
        let mut body = Vec::new();
        body.extend_from_slice(&196608i32.to_be_bytes());
        for (k, v) in [("user", p.user.as_str()), ("database", p.database.as_str()), ("client_encoding", "UTF8"), ("application_name", "firefly")] {
            cstr(&mut body, k);
            cstr(&mut body, v);
        }
        body.push(0);
        let mut start = ((body.len() + 4) as i32).to_be_bytes().to_vec();
        start.extend_from_slice(&body);
        c.send(&start)?;
        let mut scram: Option<(String, String)> = None; // (client nonce, client-first-bare)
        let mut scram_salted: Option<(Vec<u8>, String)> = None; // (salted password, auth message)
        loop {
            let (k, b) = c.recv()?;
            match k {
                b'R' => {
                    let code = i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                    match code {
                        0 => {}
                        3 => {
                            let mut m = Vec::new();
                            cstr(&mut m, &p.password);
                            c.send(&msg(b'p', &m))?;
                        }
                        5 => {
                            let inner = crate::backend::crypto::hex(&md5(format!("{}{}", p.password, p.user).as_bytes()));
                            let mut x = inner.into_bytes();
                            x.extend_from_slice(&b[4..8]);
                            let mut m = Vec::new();
                            cstr(&mut m, &format!("md5{}", crate::backend::crypto::hex(&md5(&x))));
                            c.send(&msg(b'p', &m))?;
                        }
                        10 => {
                            let mechs: Vec<String> = b[4..].split(|&x| x == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
                            if !mechs.iter().any(|m| m == "SCRAM-SHA-256") {
                                return Err(format!("unsupported SASL mechanisms: {}", mechs.join(", ")));
                            }
                            let nonce = crate::backend::crypto::b64_encode(&crate::backend::crypto::random(18), false);
                            let bare = format!("n=,r={nonce}");
                            let first = format!("n,,{bare}");
                            let mut m = Vec::new();
                            cstr(&mut m, "SCRAM-SHA-256");
                            m.extend_from_slice(&(first.len() as i32).to_be_bytes());
                            m.extend_from_slice(first.as_bytes());
                            c.send(&msg(b'p', &m))?;
                            scram = Some((nonce, bare));
                        }
                        11 => {
                            let (nonce, bare) = scram.clone().ok_or("unexpected SASL continue")?;
                            let server_first = String::from_utf8_lossy(&b[4..]).into_owned();
                            let mut r = "";
                            let mut salt = "";
                            let mut iters = 0u32;
                            for part in server_first.split(',') {
                                if let Some(v) = part.strip_prefix("r=") {
                                    r = v;
                                } else if let Some(v) = part.strip_prefix("s=") {
                                    salt = v;
                                } else if let Some(v) = part.strip_prefix("i=") {
                                    iters = v.parse().unwrap_or(0);
                                }
                            }
                            if !r.starts_with(&nonce) || iters == 0 {
                                return Err("bad SCRAM challenge from the server".into());
                            }
                            let salt = crate::backend::crypto::b64_decode(salt.as_bytes()).ok_or("bad SCRAM salt")?;
                            let mut salted = [0u8; 32];
                            ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, std::num::NonZeroU32::new(iters).unwrap(), &salt, p.password.as_bytes(), &mut salted);
                            let client_key = crate::backend::crypto::hmac_sha256(&salted, b"Client Key");
                            let stored = crate::backend::crypto::sha256(&client_key);
                            let without_proof = format!("c=biws,r={r}");
                            let auth = format!("{bare},{server_first},{without_proof}");
                            let sig = crate::backend::crypto::hmac_sha256(&stored, auth.as_bytes());
                            let proof: Vec<u8> = client_key.iter().zip(sig.iter()).map(|(a, b)| a ^ b).collect();
                            let fin = format!("{without_proof},p={}", crate::backend::crypto::b64_encode(&proof, false));
                            c.send(&msg(b'p', fin.as_bytes()))?;
                            scram_salted = Some((salted.to_vec(), auth));
                        }
                        12 => {
                            // verify the server's signature (it proves the server knows the password too)
                            let (salted, auth) = scram_salted.clone().ok_or("unexpected SASL final")?;
                            let fin = String::from_utf8_lossy(&b[4..]).into_owned();
                            let v = fin.split(',').find_map(|x| x.strip_prefix("v=")).unwrap_or("");
                            let server_key = crate::backend::crypto::hmac_sha256(&salted, b"Server Key");
                            let want = crate::backend::crypto::b64_encode(&crate::backend::crypto::hmac_sha256(&server_key, auth.as_bytes()), false);
                            if v != want {
                                return Err("the database server's SCRAM signature does not match".into());
                            }
                        }
                        other => return Err(format!("unsupported PostgreSQL authentication method ({other})")),
                    }
                }
                b'E' => return Err(server_error(&b)),
                b'Z' => {
                    c.tx = b.first().copied().unwrap_or(b'I');
                    return Ok(c);
                }
                _ => {} // ParameterStatus, BackendKeyData, notices
            }
        }
    }

    /// Read until ReadyForQuery, collecting the (first) result and error.
    fn collect(&mut self) -> Result<QueryResult, String> {
        let mut res = QueryResult { cols: Vec::new(), rows: Vec::new(), tag: String::new() };
        let mut err: Option<String> = None;
        loop {
            let (k, b) = self.recv()?;
            match k {
                b'T' => {
                    let n = u16::from_be_bytes([b[0], b[1]]) as usize;
                    let mut at = 2;
                    res.cols.clear();
                    for _ in 0..n {
                        let end = at + b[at..].iter().position(|&x| x == 0).unwrap_or(0);
                        let name = String::from_utf8_lossy(&b[at..end]).into_owned();
                        at = end + 1;
                        let oid = u32::from_be_bytes([b[at + 6], b[at + 7], b[at + 8], b[at + 9]]);
                        at += 18;
                        res.cols.push((name, oid));
                    }
                }
                b'D' => {
                    let n = u16::from_be_bytes([b[0], b[1]]) as usize;
                    let mut at = 2;
                    let mut row = Vec::with_capacity(n);
                    for _ in 0..n {
                        let len = i32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
                        at += 4;
                        if len < 0 {
                            row.push(None);
                        } else {
                            row.push(Some(b[at..at + len as usize].to_vec()));
                            at += len as usize;
                        }
                    }
                    res.rows.push(row);
                }
                b'C' => res.tag = String::from_utf8_lossy(b.split(|&x| x == 0).next().unwrap_or(b"")).into_owned(),
                b'E' => {
                    if err.is_none() {
                        err = Some(server_error(&b));
                    }
                }
                b'Z' => {
                    self.tx = b.first().copied().unwrap_or(b'I');
                    return match err {
                        Some(e) => Err(e),
                        None => Ok(res),
                    };
                }
                _ => {} // ParseComplete, BindComplete, NoData, notices, ...
            }
        }
    }

    fn query(&mut self, sql: &str, params: &[Option<Vec<u8>>]) -> Result<QueryResult, String> {
        let mut out = Vec::new();
        let mut p = Vec::new();
        cstr(&mut p, "");
        cstr(&mut p, sql);
        p.extend_from_slice(&0i16.to_be_bytes());
        out.extend(msg(b'P', &p));
        let mut b = Vec::new();
        cstr(&mut b, "");
        cstr(&mut b, "");
        b.extend_from_slice(&0i16.to_be_bytes()); // all parameters in text format
        b.extend_from_slice(&(params.len() as i16).to_be_bytes());
        for v in params {
            match v {
                None => b.extend_from_slice(&(-1i32).to_be_bytes()),
                Some(d) => {
                    b.extend_from_slice(&(d.len() as i32).to_be_bytes());
                    b.extend_from_slice(d);
                }
            }
        }
        b.extend_from_slice(&1i16.to_be_bytes());
        b.extend_from_slice(&0i16.to_be_bytes()); // results in text format
        out.extend(msg(b'B', &b));
        out.extend(msg(b'D', b"P\0"));
        out.extend(msg(b'E', &[0, 0, 0, 0, 0]));
        out.extend(msg(b'S', &[]));
        self.send(&out)?;
        self.collect()
    }

    fn simple(&mut self, sql: &str) -> Result<QueryResult, String> {
        let mut q = Vec::new();
        cstr(&mut q, sql);
        self.send(&msg(b'Q', &q))?;
        self.collect()
    }
}

/// `?` placeholders -> `$n` (outside quotes and comments), unless the SQL already uses `$1`.
fn rewrite_placeholders(sql: &str) -> String {
    if sql.contains("$1") || !sql.contains('?') {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 8);
    let mut i = 0;
    let mut n = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'\'' || c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() {
                if b[i] == c {
                    if i + 1 < b.len() && b[i + 1] == c {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.push_str(&sql[start..i]);
            continue;
        }
        if c == b'-' && i + 1 < b.len() && b[i + 1] == b'-' {
            let end = sql[i..].find('\n').map_or(b.len(), |p| i + p);
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }
        if c == b'?' {
            n += 1;
            out.push_str(&format!("${n}"));
            i += 1;
            continue;
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn changes_of(tag: &str) -> i64 {
    // "INSERT 0 3", "UPDATE 2", "DELETE 1", "SELECT 5", "CREATE TABLE"
    tag.rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

// ---------------------------------------------------------------- pool

struct Pool {
    params: Params,
    max: usize,
    state: Mutex<(Vec<Conn>, usize)>, // (idle connections, total open)
    cv: Condvar,
}

impl Pool {
    fn acquire(&self) -> Result<Conn, String> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(c) = g.0.pop() {
                return Ok(c);
            }
            if g.1 < self.max {
                g.1 += 1;
                drop(g);
                return Conn::connect(&self.params).inspect_err(|_| {
                    self.state.lock().unwrap_or_else(|e| e.into_inner()).1 -= 1;
                    self.cv.notify_one();
                });
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn release(&self, mut c: Conn) {
        if !c.broken && c.tx != b'I' {
            // a transaction left open (e.g. a panic): roll it back before reuse
            if c.simple("ROLLBACK").is_err() {
                c.broken = true;
            }
        }
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if c.broken {
            g.1 -= 1;
        } else {
            g.0.push(c);
        }
        drop(g);
        self.cv.notify_one();
    }
}

struct Checked {
    pool: Arc<Pool>,
    conn: Mutex<Option<Conn>>,
}

static NEXT: AtomicI64 = AtomicI64::new(1);
static POOLS: Mutex<Option<HashMap<i64, Arc<Pool>>>> = Mutex::new(None);
static CHECKED: Mutex<Option<HashMap<i64, Arc<Checked>>>> = Mutex::new(None);

fn pool(h: i64) -> Option<Arc<Pool>> {
    POOLS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&h).cloned())
}

fn checked(h: i64) -> Option<Arc<Checked>> {
    CHECKED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&h).cloned())
}

/// Run `f` on a connection: a pooled one (h > 0) or a checked-out one (h < 0).
fn with_conn<R>(h: i64, f: impl FnOnce(&mut Conn) -> Result<R, String>) -> Result<R, String> {
    if h > 0 {
        let p = pool(h).ok_or("the database pool is closed")?;
        let mut c = p.acquire()?;
        let r = f(&mut c);
        p.release(c);
        r
    } else {
        let ck = checked(-h).ok_or("the database connection was released")?;
        let mut g = ck.conn.lock().unwrap_or_else(|e| e.into_inner());
        let c = g.as_mut().ok_or("the database connection was released")?;
        f(c)
    }
}

unsafe fn list_raw(l: i64) -> Vec<i64> {
    if l == 0 {
        return Vec::new();
    }
    let n = *(l as *const i64);
    let data = *((l + 16) as *const i64) as *const i64;
    (0..n as usize).map(|i| *data.add(i)).collect()
}

fn params(kinds: i64, vals: i64, strs: i64) -> Vec<Option<Vec<u8>>> {
    let (k, v, s) = unsafe { (list_raw(kinds), list_raw(vals), list_raw(strs)) };
    k.iter()
        .zip(v.iter())
        .map(|(&k, &v)| match k {
            1 => Some(v.to_string().into_bytes()),
            2 => {
                let f = f64::from_bits(v as u64);
                Some(if f.is_nan() { "NaN".into() } else if f.is_infinite() { if f > 0.0 { "Infinity".into() } else { "-Infinity".into() } } else { format!("{f:?}") }.into_bytes())
            }
            3 => Some(s.get(v as usize).map(|&p| bytes(p).to_vec()).unwrap_or_default()),
            _ => None,
        })
        .collect()
}

/// The tape (see db.rs) and string list for a result.
fn to_tape(r: &QueryResult, strs: i64) -> i64 {
    let tape = firefly_list_new(1);
    firefly_list_push(tape, r.cols.len() as i64);
    firefly_list_push(tape, r.rows.len() as i64);
    let mut ns = 0i64;
    for (name, _) in &r.cols {
        let s = mk_string(name);
        firefly_list_push(strs, s);
        ns += 1;
    }
    for row in &r.rows {
        for (i, cell) in row.iter().enumerate() {
            let oid = r.cols.get(i).map_or(25, |c| c.1);
            let (k, x) = match cell {
                None => (0, 0),
                Some(d) => {
                    let t = std::str::from_utf8(d).unwrap_or("");
                    match oid {
                        16 => (4, (t == "t") as i64),
                        20 | 21 | 23 | 26 | 28 => match t.parse::<i64>() {
                            Ok(v) => (1, v),
                            Err(_) => (5, 0),
                        },
                        700 | 701 | 1700 => match t.parse::<f64>() {
                            Ok(v) if oid != 1700 || t.len() <= 15 => (2, v.to_bits() as i64),
                            _ => (5, 0),
                        },
                        _ => (5, 0),
                    }
                }
            };
            if k == 5 {
                let s = mk_str(cell.as_deref().unwrap_or(b""));
                firefly_list_push(strs, s);
                firefly_list_push(tape, 3);
                firefly_list_push(tape, ns);
                ns += 1;
            } else {
                firefly_list_push(tape, k);
                firefly_list_push(tape, x);
            }
        }
    }
    tape
}

crate::rt_functions! { table_pg;
    fn firefly_db_pg_error() -> i64 {
        PG_ERR.with(|e| mk_string(&e.borrow()))
    }
    // Open a pool of up to `size` connections; one is made at once to check the settings.
    fn firefly_db_pg_connect(url: i64, size: i64) -> i64 {
        let u = text(url).into_owned();
        let r = blocking(|| -> Result<Pool, String> {
            let p = parse_url(&u)?;
            let c = Conn::connect(&p)?;
            Ok(Pool { params: p, max: size.clamp(1, 1000) as usize, state: Mutex::new((vec![c], 1)), cv: Condvar::new() })
        });
        match r {
            Ok(p) => {
                let id = NEXT.fetch_add(1, Ordering::SeqCst);
                POOLS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id, Arc::new(p));
                id
            }
            Err(e) => {
                set_err(e);
                -1
            }
        }
    }
    fn firefly_db_pg_close(h: i64) {
        let p = POOLS.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.remove(&h));
        if let Some(p) = p {
            let idle = std::mem::take(&mut p.state.lock().unwrap_or_else(|e| e.into_inner()).0);
            blocking(move || {
                for mut c in idle {
                    let _ = c.send(&msg(b'X', &[]));
                }
            });
        }
    }
    // Rows changed, or -1 on error.
    fn firefly_db_pg_exec(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64) -> i64 {
        let q = rewrite_placeholders(&text(sql));
        let ps = params(kinds, vals, strs);
        match blocking(|| with_conn(h, |c| c.query(&q, &ps))) {
            Ok(r) => {
                let n = changes_of(&r.tag);
                PG_CHANGES.with(|c| c.set(n));
                n
            }
            Err(e) => {
                set_err(e);
                -1
            }
        }
    }
    // Several statements without parameters (simple query protocol).
    fn firefly_db_pg_script(h: i64, sql: i64) -> i64 {
        let q = text(sql).into_owned();
        match blocking(|| with_conn(h, |c| c.simple(&q))) {
            Ok(_) => 1,
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    // Tape (see db.rs; kind 4 = bool) and strings, or [] on error.
    fn firefly_db_pg_query(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64, out: i64) -> i64 {
        let q = rewrite_placeholders(&text(sql));
        let ps = params(kinds, vals, strs);
        match blocking(|| with_conn(h, |c| c.query(&q, &ps))) {
            Ok(r) => {
                PG_CHANGES.with(|c| c.set(changes_of(&r.tag)));
                to_tape(&r, out)
            }
            Err(e) => {
                set_err(e);
                firefly_list_new(1)
            }
        }
    }
    fn firefly_db_pg_changes() -> i64 {
        PG_CHANGES.with(|c| c.get())
    }
    // Take a connection out of the pool (for a transaction): a handle < 0, or 0 on error.
    fn firefly_db_pg_acquire(h: i64) -> i64 {
        let Some(p) = pool(h) else {
            set_err("the database pool is closed");
            return 0;
        };
        match blocking(|| p.acquire()) {
            Ok(c) => {
                let id = NEXT.fetch_add(1, Ordering::SeqCst);
                CHECKED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id, Arc::new(Checked { pool: p, conn: Mutex::new(Some(c)) }));
                -id
            }
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    fn firefly_db_pg_release(h: i64) {
        let ck = CHECKED.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.remove(&-h));
        if let Some(ck) = ck {
            let c = ck.conn.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(c) = c {
                blocking(|| ck.pool.release(c));
            }
        }
    }
    // Transaction status of a checked-out connection: 0 idle, 1 in a transaction, 2 failed.
    fn firefly_db_pg_tx_status(h: i64) -> i64 {
        checked(-h).and_then(|ck| ck.conn.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|c| match c.tx { b'T' => 1, b'E' => 2, _ => 0 })).unwrap_or(0)
    }
    // [connections open, idle]
    fn firefly_db_pg_stats(h: i64) -> i64 {
        let l = firefly_list_new(1);
        if let Some(p) = pool(h) {
            let g = p.state.lock().unwrap_or_else(|e| e.into_inner());
            let (open, idle) = (g.1 as i64, g.0.len() as i64);
            drop(g);
            firefly_list_push(l, open);
            firefly_list_push(l, idle);
        }
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helpers() {
        assert_eq!(crate::backend::crypto::hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(crate::backend::crypto::hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(rewrite_placeholders("SELECT * FROM t WHERE a = ? AND b = '?' AND c = ? -- ?\n"), "SELECT * FROM t WHERE a = $1 AND b = '?' AND c = $2 -- ?\n");
        assert_eq!(rewrite_placeholders("SELECT $1, ?"), "SELECT $1, ?");
        let p = parse_url("postgres://ada:p%40ss@db.local:6543/app?connect_timeout=3").unwrap();
        assert_eq!((p.user.as_str(), p.password.as_str(), p.host.as_str(), p.port, p.database.as_str()), ("ada", "p@ss", "db.local", 6543, "app"));
        assert!(parse_url("postgres://x@h/db?sslmode=require").is_err());
        assert_eq!(changes_of("INSERT 0 3"), 3);
        assert_eq!(changes_of("CREATE TABLE"), 0);
    }
}
