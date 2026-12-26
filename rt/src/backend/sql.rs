//! Database servers for `Db` (std/db.ffx): addresses, the pool of connections, results, and the
//! functions programs call. The protocols are in pg.rs and mysql.rs.
//!
//! * A handle > 0 is a pool, usable from any number of threads and light tasks (each call borrows
//!   a connection); a handle < 0 is one connection taken out of a pool (for a transaction).
//! * Light tasks wait for the network and for a free connection without keeping a thread.
//! * Results go back as the same tape as for SQLite (see db.rs), with kind 4 = bool. Errors are
//!   `kind, code, message`, divided by a byte 1.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::wait::offload;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) struct Fail {
    /// unique, foreign_key, not_null, check, retry, login, connection, sql, or empty
    pub kind: &'static str,
    /// what the database calls it: an SQLSTATE or a number
    pub code: String,
    pub text: String,
}
pub(crate) type Res<T> = Result<T, Fail>;

impl From<String> for Fail {
    fn from(text: String) -> Fail {
        Fail { kind: "", code: String::new(), text }
    }
}
impl From<&str> for Fail {
    fn from(text: &str) -> Fail {
        text.to_string().into()
    }
}
impl Fail {
    pub(crate) fn lost(e: &std::io::Error) -> Fail {
        Fail { kind: "connection", code: String::new(), text: format!("the connection to the database is lost: {}", crate::sock::describe(e)) }
    }
    pub(crate) fn show(&self) -> String {
        format!("{}\u{1}{}\u{1}{}", self.kind, self.code, self.text)
    }
}

thread_local! {
    static ERR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// (id of the last row inserted, rows changed) by the last statement
    static LAST: std::cell::Cell<(i64, i64)> = const { std::cell::Cell::new((0, 0)) };
}

fn set_err(e: Fail) {
    ERR.with(|x| *x.borrow_mut() = e.show());
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cell {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(Vec<u8>),
}

#[derive(Default)]
pub(crate) struct Answer {
    pub cols: Vec<String>,
    /// row after row
    pub cells: Vec<Cell>,
    pub changes: i64,
    pub last_id: i64,
}

/// One connection to a server.
pub(crate) trait Wire: Send {
    fn query(&mut self, sql: &str, params: &[Cell]) -> Res<Answer>;
    /// Several statements without parameters.
    fn script(&mut self, sql: &str) -> Res<()>;
    /// 0: no transaction, 1: in one, 2: in one that has failed
    fn tx(&self) -> u8;
    fn broken(&self) -> bool;
    fn socket(&self) -> &Arc<crate::sock::Conn>;
    fn quit(&mut self);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Tls {
    Off,
    /// encrypted if the server offers it
    Try,
    /// encrypted, whoever the server is
    Need,
    /// encrypted, and the certificate must be right for the host
    Check,
}

#[derive(Clone)]
pub(crate) struct Params {
    mysql: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
    pub tls: Tls,
    connect_timeout: Duration,
}

impl Params {
    pub(crate) fn dial(&self, what: &str) -> Res<Arc<crate::sock::Conn>> {
        let (host, port, t) = (self.host.clone(), self.port, self.connect_timeout);
        let s = crate::allow::connect(&host, Some(port)).and_then(|()| offload(move || crate::sock::dial(&host, port, Some(t)))).map_err(|e| Fail { kind: "connection", code: String::new(), text: format!("no connection to {what}: {e}") })?;
        let c = crate::sock::Conn::new(s);
        c.set_timeout(t.as_millis() as i64);
        Ok(c)
    }
    pub(crate) fn start_tls(&self, c: &Arc<crate::sock::Conn>) -> Res<()> {
        let fail = |text: String| Fail { kind: "connection", code: String::new(), text };
        let cfg = crate::net::tls_config(self.tls != Tls::Check)?;
        let name = rustls::pki_types::ServerName::try_from(self.host.clone()).map_err(|e| fail(format!("bad server name: {e}")))?;
        let t = rustls::ClientConnection::new(cfg, name).map_err(|e| fail(e.to_string()))?;
        c.start_tls(t.into()).map_err(|e| fail(format!("no encrypted connection to {}: {}", self.host, crate::sock::describe(&e))))
    }
    fn connect(&self) -> Res<Box<dyn Wire>> {
        let c: Box<dyn Wire> = if self.mysql { Box::new(super::mysql::Conn::connect(self)?) } else { Box::new(super::pg::Conn::connect(self)?) };
        // (a query may take as long as it needs)
        c.socket().set_timeout(0);
        Ok(c)
    }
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

/// postgres://user:password@host:port/database?sslmode=verify-full&connect_timeout=10, and the
/// same with mysql:// or mariadb://
fn parse_url(u: &str) -> Result<Params, String> {
    let (scheme, rest) = u.split_once("://").unwrap_or(("", u));
    let mysql = matches!(scheme, "mysql" | "mariadb");
    if !mysql && !matches!(scheme, "postgres" | "postgresql") {
        return Err("a database address looks like postgres://user:password@host:port/database or mysql://...".into());
    }
    let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (auth_host, db) = main.split_once('/').unwrap_or((main, ""));
    let (auth, hostport) = auth_host.rsplit_once('@').unwrap_or(("", auth_host));
    let (user, password) = auth.split_once(':').unwrap_or((auth, ""));
    let (host, port) = if let Some(r) = hostport.strip_prefix('[') {
        let close = r.find(']').ok_or("the database address has a [ without ]")?;
        (r[..close].to_string(), r[close + 1..].strip_prefix(':'))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (hostport.to_string(), None),
        }
    };
    let port = match port {
        Some(p) if !p.is_empty() => p.parse::<u16>().map_err(|_| format!("bad port '{p}' in the database address"))?,
        _ if mysql => 3306,
        _ => 5432,
    };
    let me = || std::env::var("USER").unwrap_or_else(|_| if mysql { "root" } else { "postgres" }.into());
    let mut p = Params {
        mysql,
        host: if host.is_empty() { "localhost".into() } else { pct_decode(&host) },
        port,
        user: if user.is_empty() { me() } else { pct_decode(user) },
        password: pct_decode(password),
        database: pct_decode(db),
        tls: Tls::Try,
        connect_timeout: Duration::from_secs(10),
    };
    if p.database.is_empty() && !mysql {
        p.database = p.user.clone();
    }
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        match k {
            "connect_timeout" => p.connect_timeout = Duration::from_secs(v.parse().ok().filter(|&n| n > 0).ok_or(format!("bad connect_timeout '{v}' in the database address"))?),
            "sslmode" | "ssl-mode" => {
                p.tls = match v.to_ascii_lowercase().replace('_', "-").as_str() {
                    "disable" | "disabled" => Tls::Off,
                    "prefer" | "preferred" | "allow" => Tls::Try,
                    "require" | "required" => Tls::Need,
                    "verify-full" | "verify-ca" | "verify-identity" => Tls::Check,
                    _ => return Err(format!("unknown sslmode '{v}': use disable, prefer, require or verify-full")),
                }
            }
            "password" => p.password = pct_decode(v),
            "user" => p.user = pct_decode(v),
            _ => {}
        }
    }
    Ok(p)
}

// ---------------------------------------------------------------- pool

struct Idle {
    conn: Box<dyn Wire>,
    since: Instant,
}

#[derive(Default)]
struct State {
    idle: Vec<Idle>,
    open: usize,
    /// light tasks that wait for a connection
    tasks: VecDeque<i64>,
}

struct Pool {
    params: Params,
    max: usize,
    state: Mutex<State>,
    cv: Condvar,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long a call waits for a free connection.
const PATIENCE: Duration = Duration::from_secs(30);

impl Pool {
    fn no_free(&self) -> Fail {
        Fail { kind: "connection", code: String::new(), text: format!("all {} connections to the database are busy (waited {} seconds; give Db.open a larger pool_size, or keep transactions short)", self.max, PATIENCE.as_secs()) }
    }
    /// An idle connection, `Some(None)` for the right to open one, or None: wait.
    fn take(&self, s: &mut State) -> Option<Option<Box<dyn Wire>>> {
        while let Some(i) = s.idle.pop() {
            // the server may have closed it in the meantime
            if i.since.elapsed() < Duration::from_secs(1) || i.conn.socket().still_open() {
                return Some(Some(i.conn));
            }
            s.open -= 1;
        }
        if s.open < self.max {
            s.open += 1;
            return Some(None);
        }
        None
    }
    fn wait(self: &Arc<Pool>) -> Option<Option<Box<dyn Wire>>> {
        let end = Instant::now() + PATIENCE;
        let id = crate::task::current();
        if id == 0 {
            if let Some(r) = self.take(&mut guard(&self.state)) {
                return Some(r);
            }
            return crate::thread::blocking(|| {
                let mut s = guard(&self.state);
                loop {
                    if let Some(r) = self.take(&mut s) {
                        return Some(r);
                    }
                    let left = end.checked_duration_since(Instant::now())?;
                    s = self.cv.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
                }
            });
        }
        loop {
            // a release after this is queued finds this task waiting: it needs the same lock
            let g = crate::thread::lock();
            let mut s = guard(&self.state);
            if let Some(r) = self.take(&mut s) {
                return Some(r);
            }
            if Instant::now() >= end {
                return None;
            }
            s.tasks.push_back(id);
            drop(s);
            crate::task::suspend(g, Some(end));
            guard(&self.state).tasks.retain(|&t| t != id);
        }
    }
    fn acquire(self: &Arc<Pool>) -> Res<Box<dyn Wire>> {
        match self.wait() {
            Some(Some(c)) => Ok(c),
            Some(None) => self.params.connect().inspect_err(|_| {
                guard(&self.state).open -= 1;
                self.wake();
            }),
            None => Err(self.no_free()),
        }
    }
    fn wake(&self) {
        let t = guard(&self.state).tasks.pop_front();
        match t {
            Some(id) => {
                crate::thread::lock().light.wake(id);
            }
            None => self.cv.notify_one(),
        }
    }
    fn release(&self, mut c: Box<dyn Wire>) {
        // a transaction left open (e.g. a panic): roll it back before reuse
        let good = !c.broken() && (c.tx() == 0 || c.script("ROLLBACK").is_ok());
        {
            let mut s = guard(&self.state);
            if good {
                s.idle.push(Idle { conn: c, since: Instant::now() });
            } else {
                s.open -= 1;
            }
        }
        self.wake();
    }
}

struct Checked {
    pool: Arc<Pool>,
    conn: Mutex<Option<Box<dyn Wire>>>,
}

static NEXT: AtomicI64 = AtomicI64::new(1);
static POOLS: Mutex<Option<HashMap<i64, Arc<Pool>>>> = Mutex::new(None);
static CHECKED: Mutex<Option<HashMap<i64, Arc<Checked>>>> = Mutex::new(None);

fn pool(h: i64) -> Option<Arc<Pool>> {
    guard(&POOLS).as_ref().and_then(|m| m.get(&h).cloned())
}

fn checked(h: i64) -> Option<Arc<Checked>> {
    guard(&CHECKED).as_ref().and_then(|m| m.get(&h).cloned())
}

/// Run `f` on a connection: one of the pool (h > 0) or one taken out of it (h < 0).
fn with_conn<R>(h: i64, f: impl FnOnce(&mut Box<dyn Wire>) -> Res<R>) -> Res<R> {
    if h > 0 {
        let p = pool(h).ok_or("the database is closed")?;
        let mut c = p.acquire()?;
        let r = f(&mut c);
        p.release(c);
        r
    } else {
        // (taken out while in use, so that a light task can wait without holding a lock)
        let ck = checked(-h).ok_or("the transaction is over")?;
        let mut c = guard(&ck.conn).take().ok_or("a transaction can't be used by two threads at once")?;
        let r = f(&mut c);
        *guard(&ck.conn) = Some(c);
        r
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

fn params(kinds: i64, vals: i64, strs: i64) -> Vec<Cell> {
    let (k, v, s) = unsafe { (list_raw(kinds), list_raw(vals), list_raw(strs)) };
    k.iter()
        .zip(v.iter())
        .map(|(&k, &v)| match k {
            1 => Cell::Int(v),
            2 => Cell::Float(f64::from_bits(v as u64)),
            3 => Cell::Text(s.get(v as usize).map(|&p| bytes(p).to_vec()).unwrap_or_default()),
            4 => Cell::Bool(v != 0),
            _ => Cell::Null,
        })
        .collect()
}

/// The tape (see db.rs) and string list for a result.
fn to_tape(r: &Answer, strs: i64) -> i64 {
    let tape = firefly_list_new(1);
    let n = r.cols.len();
    firefly_list_push(tape, n as i64);
    firefly_list_push(tape, r.cells.len().checked_div(n).unwrap_or(0) as i64);
    for name in &r.cols {
        firefly_list_push(strs, mk_string(name));
    }
    let mut ns = n as i64;
    for c in &r.cells {
        let (k, x) = match c {
            Cell::Null => (0, 0),
            Cell::Int(v) => (1, *v),
            Cell::Float(v) => (2, v.to_bits() as i64),
            Cell::Bool(v) => (4, *v as i64),
            Cell::Text(t) => {
                let s = mk_str(t);
                firefly_list_push(strs, s);
                ns += 1;
                (3, ns - 1)
            }
        };
        firefly_list_push(tape, k);
        firefly_list_push(tape, x);
    }
    tape
}

fn run(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64) -> Option<Answer> {
    let q = text(sql).into_owned();
    let ps = params(kinds, vals, strs);
    match with_conn(h, |c| c.query(&q, &ps)) {
        Ok(r) => {
            LAST.with(|c| c.set((r.last_id, r.changes)));
            Some(r)
        }
        Err(e) => {
            set_err(e);
            None
        }
    }
}

crate::rt_functions! { table_sql;
    fn firefly_sql_error() -> i64 {
        ERR.with(|e| mk_string(&e.borrow()))
    }
    // Open a pool of up to `size` connections; one is made at once to check the settings.
    fn firefly_sql_connect(url: i64, size: i64) -> i64 {
        let u = text(url).into_owned();
        let r = parse_url(&u).map_err(Fail::from).and_then(|p| {
            let c = p.connect()?;
            let state = State { idle: vec![Idle { conn: c, since: Instant::now() }], open: 1, tasks: VecDeque::new() };
            Ok(Pool { params: p, max: size.clamp(1, 1000) as usize, state: Mutex::new(state), cv: Condvar::new() })
        });
        match r {
            Ok(p) => {
                let id = NEXT.fetch_add(1, Ordering::SeqCst);
                guard(&POOLS).get_or_insert_with(HashMap::new).insert(id, Arc::new(p));
                id
            }
            Err(e) => {
                set_err(e);
                -1
            }
        }
    }
    fn firefly_sql_close(h: i64) {
        let p = guard(&POOLS).as_mut().and_then(|m| m.remove(&h));
        if let Some(p) = p {
            let idle = std::mem::take(&mut guard(&p.state).idle);
            for mut i in idle {
                i.conn.quit();
            }
        }
    }
    // Rows changed, or -1 on error.
    fn firefly_sql_exec(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64) -> i64 {
        run(h, sql, kinds, vals, strs).map_or(-1, |r| r.changes)
    }
    // Several statements without parameters.
    fn firefly_sql_script(h: i64, sql: i64) -> i64 {
        let q = text(sql).into_owned();
        match with_conn(h, |c| c.script(&q)) {
            Ok(_) => 1,
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    // Tape (see db.rs; kind 4 = bool) and strings, or [] on error.
    fn firefly_sql_query(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64, out: i64) -> i64 {
        match run(h, sql, kinds, vals, strs) {
            Some(r) => to_tape(&r, out),
            None => firefly_list_new(1),
        }
    }
    fn firefly_sql_changes() -> i64 {
        LAST.with(|c| c.get().1)
    }
    fn firefly_sql_last_id() -> i64 {
        LAST.with(|c| c.get().0)
    }
    // Take a connection out of the pool (for a transaction): a handle < 0, or 0 on error.
    fn firefly_sql_acquire(h: i64) -> i64 {
        let Some(p) = pool(h) else {
            set_err("the database is closed".into());
            return 0;
        };
        match p.acquire() {
            Ok(c) => {
                let id = NEXT.fetch_add(1, Ordering::SeqCst);
                guard(&CHECKED).get_or_insert_with(HashMap::new).insert(id, Arc::new(Checked { pool: p, conn: Mutex::new(Some(c)) }));
                -id
            }
            Err(e) => {
                set_err(e);
                0
            }
        }
    }
    fn firefly_sql_release(h: i64) {
        let ck = guard(&CHECKED).as_mut().and_then(|m| m.remove(&-h));
        if let Some(ck) = ck {
            let c = guard(&ck.conn).take();
            if let Some(c) = c {
                ck.pool.release(c);
            }
        }
    }
    // Transaction status of a connection taken out: 0 none, 1 in a transaction, 2 failed.
    fn firefly_sql_tx_status(h: i64) -> i64 {
        checked(-h).and_then(|ck| guard(&ck.conn).as_ref().map(|c| c.tx() as i64)).unwrap_or(0)
    }
    // [connections open, idle]
    fn firefly_sql_stats(h: i64) -> i64 {
        let l = firefly_list_new(1);
        if let Some(p) = pool(h) {
            let (open, idle) = { let s = guard(&p.state); (s.open as i64, s.idle.len() as i64) };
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
    fn addresses() {
        let p = parse_url("postgres://ada:p%40ss@db.local:6543/app?connect_timeout=3&sslmode=require").unwrap();
        assert_eq!((p.user.as_str(), p.password.as_str(), p.host.as_str(), p.port, p.database.as_str(), p.tls), ("ada", "p@ss", "db.local", 6543, "app", Tls::Need));
        let p = parse_url("mysql://root@[::1]/shop").unwrap();
        assert_eq!((p.host.as_str(), p.port, p.database.as_str(), p.mysql), ("::1", 3306, "shop", true));
        assert!(parse_url("postgres://x@h/db?sslmode=foo").is_err());
        assert!(parse_url("app.db").is_err());
    }
}
