//! SQLite (bundled through `rusqlite`) for `std/db.ffx`.
//!
//! Connections are integer handles. Parameters arrive as three parallel lists (kinds, int/float
//! bits, strings); query results go back as a tape of ints plus a list of strings:
//!   [ncols, nrows, (kind, payload) per cell...]   kinds: 0 null, 1 int, 2 float (bits), 3 text (string index)
//! The string list starts with the column names. Database calls run through
//! `crate::wait::offload`. Not available on wasm32.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use crate::wait::offload;
use rusqlite::types::{Value, ValueRef};
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::BTreeMap as HashMap;
use std::sync::{Arc, Mutex};

thread_local! {
    static DB_ERR: RefCell<String> = const { RefCell::new(String::new()) };
    /// (last insert rowid, changes) of this thread's last statement, captured while the
    /// connection was locked so other threads sharing the connection cannot interfere
    static LAST: std::cell::Cell<(i64, i64)> = const { std::cell::Cell::new((0, 0)) };
}

fn set_err(s: impl Into<String>) {
    DB_ERR.with(|e| *e.borrow_mut() = s.into());
}

/// `kind, code, message` (see backend/sql.rs)
fn show(e: &rusqlite::Error) -> String {
    let (code, text) = match e {
        rusqlite::Error::SqliteFailure(c, t) => (c.extended_code, t.clone().unwrap_or_else(|| e.to_string())),
        rusqlite::Error::SqlInputError { error, msg, .. } => (error.extended_code, msg.clone()),
        _ => (0, e.to_string()),
    };
    let kind = match code {
        2067 | 1555 | 2579 => "unique",
        787 => "foreign_key",
        1299 => "not_null",
        275 => "check",
        c if matches!(c & 255, 5 | 6) => "retry",
        1 => "sql",
        _ => "",
    };
    format!("{kind}\u{1}{code}\u{1}{text}")
}

type Handle = Arc<Mutex<Connection>>;

struct Table {
    next: i64,
    dbs: HashMap<i64, Handle>,
}

static DBS: Mutex<Table> = Mutex::new(Table { next: 1, dbs: HashMap::new() });

fn table() -> std::sync::MutexGuard<'static, Table> {
    DBS.lock().unwrap_or_else(|e| e.into_inner())
}

fn get(h: i64) -> Option<Handle> {
    let r = table().dbs.get(&h).cloned();
    if r.is_none() {
        set_err("database is closed");
    }
    r
}

unsafe fn list_raw(l: i64) -> Vec<i64> {
    if l == 0 {
        return Vec::new();
    }
    let n = *(l as *const i64);
    let data = *((l + 16) as *const i64) as *const i64;
    (0..n as usize).map(|i| *data.add(i)).collect()
}

fn params(kinds: i64, vals: i64, strs: i64) -> Vec<Value> {
    let (k, v, s) = unsafe { (list_raw(kinds), list_raw(vals), list_raw(strs)) };
    k.iter()
        .zip(v.iter())
        .map(|(&k, &v)| match k {
            1 | 4 => Value::Integer(v),
            2 => Value::Real(f64::from_bits(v as u64)),
            3 => {
                let b = s.get(v as usize).map(|&p| bytes(p).to_vec()).unwrap_or_default();
                match String::from_utf8(b) {
                    Ok(t) => Value::Text(t),
                    Err(e) => Value::Blob(e.into_bytes()),
                }
            }
            _ => Value::Null,
        })
        .collect()
}

fn lock(h: &Handle) -> std::sync::MutexGuard<'_, Connection> {
    h.lock().unwrap_or_else(|e| e.into_inner())
}

struct Rows {
    cols: Vec<String>,
    cells: Vec<Value>,
}

fn run_query(c: &Connection, sql: &str, ps: &[Value]) -> rusqlite::Result<Rows> {
    let mut st = c.prepare_cached(sql)?;
    let cols: Vec<String> = st.column_names().into_iter().map(|s| s.to_string()).collect();
    let n = cols.len();
    let mut rows = st.query(rusqlite::params_from_iter(ps.iter()))?;
    let mut cells = Vec::new();
    while let Some(r) = rows.next()? {
        for i in 0..n {
            cells.push(match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(x) => Value::Integer(x),
                ValueRef::Real(x) => Value::Real(x),
                ValueRef::Text(t) => Value::Blob(t.to_vec()),
                ValueRef::Blob(b) => Value::Blob(b.to_vec()),
            });
        }
    }
    Ok(Rows { cols, cells })
}

/// Open the database at `p`, or refuse to (see allow.rs).
fn open(p: &str) -> rusqlite::Result<Connection> {
    use rusqlite::{ffi, OpenFlags};
    if !crate::allow::limited() {
        return if p == ":memory:" { Connection::open_in_memory() } else { Connection::open(p) };
    }
    // a statement can name another file as well: ATTACH, VACUUM INTO
    unsafe extern "C" fn check(_: *mut std::ffi::c_void, what: i32, name: *const std::ffi::c_char, _: *const std::ffi::c_char, _: *const std::ffi::c_char, _: *const std::ffi::c_char) -> i32 {
        if what != ffi::SQLITE_ATTACH {
            return ffi::SQLITE_OK;
        }
        // (null: the name is only known later)
        let ok = !name.is_null() && std::ffi::CStr::from_ptr(name).to_str().is_ok_and(|n| matches!(n, "" | ":memory:") || (!n.starts_with("file:") && crate::allow::read_write(n).is_ok_and(|at| at == std::path::Path::new(n))));
        if ok { ffi::SQLITE_OK } else { ffi::SQLITE_DENY }
    }
    let c = if p == ":memory:" {
        Connection::open_in_memory()?
    } else {
        let fail = |e: std::io::Error| rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_CANTOPEN), Some(crate::sys::describe(&e)));
        let may = crate::allow::read(p).map_err(fail)?;
        let how = if crate::allow::write(p).is_ok() { OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
        // (without SQLITE_OPEN_URI: "file:..." is no way around the check)
        Connection::open_with_flags(may, how | OpenFlags::SQLITE_OPEN_NO_MUTEX)?
    };
    // SAFETY: `check` needs no data of its own, and the connection is open
    unsafe { ffi::sqlite3_set_authorizer(c.handle(), Some(check), std::ptr::null_mut()) };
    Ok(c)
}

crate::rt_functions! { table_db;
    fn firefly_db_error() -> i64 {
        DB_ERR.with(|e| mk_string(&e.borrow()))
    }
    // Open (or create) a database file; ":memory:" for a private in-memory database. -1 on error.
    fn firefly_db_open(path: i64) -> i64 {
        let p = text(path).into_owned();
        let r = offload(move || {
            let c = open(&p)?;
            c.busy_timeout(std::time::Duration::from_secs(5))?;
            c.execute_batch("PRAGMA foreign_keys = ON")?;
            Ok::<_, rusqlite::Error>(c)
        });
        match r {
            Ok(c) => {
                let mut t = table();
                let id = t.next;
                t.next += 1;
                t.dbs.insert(id, Arc::new(Mutex::new(c)));
                id
            }
            Err(e) => {
                set_err(format!("cannot open database '{}': {e}", text(path)));
                -1
            }
        }
    }
    fn firefly_db_close(h: i64) {
        let c = table().dbs.remove(&h);
        drop(c);
    }
    // Execute one statement with parameters; returns the number of rows changed, or -1.
    fn firefly_db_exec(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64) -> i64 {
        let Some(db) = get(h) else { return -1 };
        let q = text(sql).into_owned();
        let ps = params(kinds, vals, strs);
        let r: rusqlite::Result<(usize, i64)> = offload(move || {
            let c = lock(&db);
            let mut st = c.prepare_cached(&q)?;
            if st.readonly() && st.column_count() > 0 {
                // a SELECT run through exec: step through it, report 0 changes
                let mut rows = st.query(rusqlite::params_from_iter(ps.iter()))?;
                while rows.next()?.is_some() {}
                return Ok((0, c.last_insert_rowid()));
            }
            let n = st.execute(rusqlite::params_from_iter(ps.iter()))?;
            Ok((n, c.last_insert_rowid()))
        });
        match r {
            Ok((n, id)) => {
                LAST.with(|l| l.set((id, n as i64)));
                n as i64
            }
            Err(e) => {
                set_err(show(&e));
                -1
            }
        }
    }
    // Execute several statements separated by `;` (no parameters). 1 on success.
    fn firefly_db_exec_batch(h: i64, sql: i64) -> i64 {
        let Some(db) = get(h) else { return 0 };
        let q = text(sql).into_owned();
        match offload(move || lock(&db).execute_batch(&q)) {
            Ok(()) => 1,
            Err(e) => {
                set_err(show(&e));
                0
            }
        }
    }
    // Run a query; returns the result tape (see module docs) and fills `out_strs`. [] on error.
    fn firefly_db_query(h: i64, sql: i64, kinds: i64, vals: i64, strs: i64, out_strs: i64) -> i64 {
        let tape = firefly_list_new(0);
        let Some(db) = get(h) else { return tape };
        let q = text(sql).into_owned();
        let ps = params(kinds, vals, strs);
        let r = offload(move || run_query(&lock(&db), &q, &ps));
        match r {
            Ok(rows) => {
                let n = rows.cols.len();
                firefly_list_push(tape, n as i64);
                firefly_list_push(tape, if n == 0 { 0 } else { (rows.cells.len() / n) as i64 });
                for c in &rows.cols {
                    let s = mk_string(c);
                    firefly_list_push(out_strs, s);
                }
                let mut si = n as i64;
                for v in &rows.cells {
                    match v {
                        Value::Null => {
                            firefly_list_push(tape, 0);
                            firefly_list_push(tape, 0);
                        }
                        Value::Integer(x) => {
                            firefly_list_push(tape, 1);
                            firefly_list_push(tape, *x);
                        }
                        Value::Real(x) => {
                            firefly_list_push(tape, 2);
                            firefly_list_push(tape, x.to_bits() as i64);
                        }
                        Value::Text(t) => {
                            let s = mk_str(t.as_bytes());
                            firefly_list_push(out_strs, s);
                            firefly_list_push(tape, 3);
                            firefly_list_push(tape, si);
                            si += 1;
                        }
                        Value::Blob(b) => {
                            let s = mk_str(b);
                            firefly_list_push(out_strs, s);
                            firefly_list_push(tape, 3);
                            firefly_list_push(tape, si);
                            si += 1;
                        }
                    }
                }
            }
            Err(e) => set_err(show(&e)),
        }
        tape
    }
    fn firefly_db_last_insert_id(_h: i64) -> i64 {
        LAST.with(|l| l.get().0)
    }
    fn firefly_db_changes(_h: i64) -> i64 {
        LAST.with(|l| l.get().1)
    }
    fn firefly_db_in_transaction(h: i64) -> i64 {
        match get(h) {
            Some(db) => (!lock(&db).is_autocommit()) as i64,
            None => 0,
        }
    }
}
