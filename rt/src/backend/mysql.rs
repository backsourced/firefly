//! The MySQL and MariaDB side of `Db` (std/db.ffx): the client/server protocol 4.1, written
//! directly; sql.rs has the pool and the functions for programs.
//!
//! * Logins: mysql_native_password, caching_sha2_password (its first login needs an encrypted
//!   connection, which servers offer unless told not to) and, encrypted only, clear text.
//! * Statements with parameters are prepared on the server and sent apart from their values; each
//!   connection keeps the last ones. Without parameters the text protocol is used.
//! * The session's time zone is UTC, so times read back as they were written.

use super::sql::{Answer, Cell, Fail, Params, Res, Tls, Wire};
use ring::digest;
use std::sync::Arc;

const CONNECT_WITH_DB: u32 = 8;
const SSL: u32 = 0x800;
const PLUGIN_AUTH: u32 = 0x80000;
const DEPRECATE_EOF: u32 = 0x100_0000;
/// long password, found rows (count the rows that match, as the other databases do), long flags,
/// protocol 4.1, transactions, secure connection, multi results
const CAPS: u32 = 1 | 2 | 4 | 0x200 | 0x2000 | 0x8000 | 0x20000 | 0x40000 | PLUGIN_AUTH;
/// Statements a connection keeps prepared.
const KEEP: usize = 64;

struct Stmt {
    sql: String,
    id: u32,
    params: usize,
}

pub(crate) struct Conn {
    s: Arc<crate::sock::Conn>,
    broken: bool,
    seq: u8,
    caps: u32,
    status: u16,
    /// the most recently used one last
    stmts: Vec<Stmt>,
}

struct Col {
    name: String,
    kind: u8,
    len: u32,
    flags: u16,
}

/// Reads a packet from the front; past its end it yields zeros.
struct Rd<'a>(&'a [u8]);
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (a, b) = self.0.split_at(n.min(self.0.len()));
        self.0 = b;
        a
    }
    fn int(&mut self, n: usize) -> u64 {
        self.take(n).iter().rev().fold(0, |v, &b| v << 8 | b as u64)
    }
    fn nul(&mut self) -> &'a [u8] {
        let n = self.0.iter().position(|&b| b == 0).unwrap_or(self.0.len());
        let r = self.take(n);
        self.take(1);
        r
    }
    fn lenenc(&mut self) -> u64 {
        match self.int(1) {
            0xfc => self.int(2),
            0xfd => self.int(3),
            0xfe => self.int(8),
            v => v,
        }
    }
    fn text(&mut self) -> &'a [u8] {
        let n = self.lenenc() as usize;
        self.take(n)
    }
}

fn put_lenenc(b: &mut Vec<u8>, n: usize) {
    match n {
        0..=250 => b.push(n as u8),
        251..=0xffff => {
            b.push(0xfc);
            b.extend_from_slice(&(n as u16).to_le_bytes());
        }
        0x10000..=0xff_ffff => {
            b.push(0xfd);
            b.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
        }
        _ => {
            b.push(0xfe);
            b.extend_from_slice(&(n as u64).to_le_bytes());
        }
    }
}

fn hash(a: &'static digest::Algorithm, parts: &[&[u8]]) -> Vec<u8> {
    let mut c = digest::Context::new(a);
    parts.iter().for_each(|p| c.update(p));
    c.finish().as_ref().to_vec()
}
fn xor(a: Vec<u8>, b: Vec<u8>) -> Vec<u8> {
    a.iter().zip(b).map(|(a, b)| a ^ b).collect()
}

fn answer_to(plugin: &str, password: &str, nonce: &[u8], secret: bool) -> Res<Vec<u8>> {
    let pw = password.as_bytes();
    let nonce = &nonce[..nonce.len().min(20)];
    Ok(match plugin {
        _ if pw.is_empty() && plugin != "mysql_clear_password" => Vec::new(),
        "mysql_native_password" => {
            let sha1 = &digest::SHA1_FOR_LEGACY_USE_ONLY;
            let once = hash(sha1, &[pw]);
            let twice = hash(sha1, &[&once]);
            xor(once, hash(sha1, &[nonce, &twice]))
        }
        "caching_sha2_password" => {
            let once = hash(&digest::SHA256, &[pw]);
            let twice = hash(&digest::SHA256, &[&once]);
            xor(once, hash(&digest::SHA256, &[&twice, nonce]))
        }
        "mysql_clear_password" if secret => [pw, &[0]].concat(),
        "mysql_clear_password" => return Err("the server wants the password unencrypted; connect with sslmode=require".into()),
        p => return Err(format!("the server wants a login this Firefly does not know: {p}").into()),
    })
}

fn error_of(b: &[u8]) -> Fail {
    let mut r = Rd(&b[1..]);
    let code = r.int(2);
    if r.0.first() == Some(&b'#') {
        r.take(6);
    }
    let kind = match code {
        1062 | 1586 => "unique",
        1451 | 1452 | 1216 | 1217 => "foreign_key",
        1048 | 1364 => "not_null",
        3819 | 4025 => "check",
        1213 | 1205 => "retry",
        1045 | 1044 | 1698 => "login",
        1053 | 1927 | 4031 => "connection",
        1064 | 1146 | 1054 | 1049 | 1050 => "sql",
        _ => "",
    };
    Fail { kind, code: code.to_string(), text: String::from_utf8_lossy(r.0).into_owned() }
}

impl Conn {
    fn lost(&mut self, e: std::io::Error) -> Fail {
        self.broken = true;
        Fail::lost(&e)
    }
    fn send(&mut self, body: &[u8]) -> Res<()> {
        let mut out = Vec::with_capacity(body.len() + 4);
        let mut rest = body;
        loop {
            let n = rest.len().min(0xff_ffff);
            out.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
            out.push(self.seq);
            self.seq = self.seq.wrapping_add(1);
            out.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if n < 0xff_ffff {
                break;
            }
        }
        self.s.write(&out).map_err(|e| self.lost(e))
    }
    /// Start a command.
    fn command(&mut self, kind: u8, body: &[u8]) -> Res<()> {
        self.seq = 0;
        self.send(&[&[kind], body].concat())
    }
    fn recv(&mut self) -> Res<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let h = self.s.read_exact(4).map_err(|e| self.lost(e))?;
            let n = Rd(&h).int(3) as usize;
            self.seq = h[3].wrapping_add(1);
            let part = self.s.read_exact(n).map_err(|e| self.lost(e))?;
            if out.is_empty() {
                out = part;
            } else {
                out.extend_from_slice(&part);
            }
            if n < 0xff_ffff {
                break;
            }
        }
        if out.is_empty() {
            self.broken = true;
            return Err("protocol error from the database server".into());
        }
        if out[0] == 0xff {
            return Err(error_of(&out));
        }
        Ok(out)
    }

    pub(crate) fn connect(p: &Params) -> Res<Conn> {
        let s = p.dial("MySQL")?;
        let mut c = Conn { s, broken: false, seq: 0, caps: 0, status: 0, stmts: Vec::new() };
        let hello = c.recv()?;
        let mut r = Rd(&hello);
        if r.int(1) != 10 {
            return Err("this is not a MySQL server, or a very old one".into());
        }
        r.nul();
        r.take(4);
        let mut nonce = r.take(8).to_vec();
        r.take(1);
        let mut caps = r.int(2) as u32;
        r.take(3);
        caps |= (r.int(2) as u32) << 16;
        let n = r.int(1) as usize;
        r.take(10);
        nonce.extend_from_slice(r.take(n.saturating_sub(8).max(13)));
        nonce.truncate(20);
        let mut plugin = String::from_utf8_lossy(r.nul()).into_owned();
        if plugin.is_empty() || !["mysql_native_password", "caching_sha2_password"].contains(&plugin.as_str()) {
            plugin = "mysql_native_password".into();
        }
        c.caps = CAPS | caps & DEPRECATE_EOF;
        if !p.database.is_empty() {
            c.caps |= CONNECT_WITH_DB;
        }
        let secret = p.tls != Tls::Off && caps & SSL != 0;
        if !secret && matches!(p.tls, Tls::Need | Tls::Check) {
            return Err("the MySQL server does not offer encryption (sslmode=disable connects without it)".into());
        }
        if secret {
            c.caps |= SSL;
        }
        let mut b = c.caps.to_le_bytes().to_vec();
        b.extend_from_slice(&(1u32 << 30).to_le_bytes());
        b.push(45); // utf8mb4
        b.extend_from_slice(&[0; 23]);
        if secret {
            c.send(&b)?;
            p.start_tls(&c.s)?;
        }
        b.extend_from_slice(p.user.as_bytes());
        b.push(0);
        let a = answer_to(&plugin, &p.password, &nonce, secret)?;
        b.push(a.len() as u8);
        b.extend_from_slice(&a);
        if !p.database.is_empty() {
            b.extend_from_slice(p.database.as_bytes());
            b.push(0);
        }
        b.extend_from_slice(plugin.as_bytes());
        b.push(0);
        c.send(&b)?;
        loop {
            let m = c.recv()?;
            match m[0] {
                0 => break,
                // another way to log in
                0xfe => {
                    let mut r = Rd(&m[1..]);
                    plugin = String::from_utf8_lossy(r.nul()).into_owned();
                    nonce = r.0.to_vec();
                    let a = answer_to(&plugin, &p.password, &nonce, secret)?;
                    c.send(&a)?;
                }
                // caching_sha2_password: 3 = the server knows the password, 4 = it wants to see it
                1 if m.get(1) == Some(&4) => {
                    if !secret {
                        return Err("the server wants an encrypted connection for this login (it is refused with sslmode=disable, or the server has none)".into());
                    }
                    c.send(&[p.password.as_bytes(), &[0]].concat())?;
                }
                1 => {}
                _ => return Err("unexpected answer to the login".into()),
            }
        }
        c.query("SET time_zone = '+00:00'", &[])?;
        Ok(c)
    }

    /// The fields of an OK packet behind its first byte.
    fn ok(&mut self, b: &[u8], a: &mut Answer) {
        let mut r = Rd(b);
        a.changes = r.lenenc() as i64;
        a.last_id = r.lenenc() as i64;
        self.status = r.int(2) as u16;
    }

    fn columns(&mut self, n: usize) -> Res<Vec<Col>> {
        let mut cols = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let m = self.recv()?;
            let mut r = Rd(&m);
            for _ in 0..4 {
                r.text();
            }
            let name = String::from_utf8_lossy(r.text()).into_owned();
            r.text();
            r.take(3);
            let len = r.int(4) as u32;
            let kind = r.int(1) as u8;
            cols.push(Col { name, kind, len, flags: r.int(2) as u16 });
        }
        if n > 0 && self.caps & DEPRECATE_EOF == 0 {
            self.recv()?;
        }
        Ok(cols)
    }

    /// The answers to a statement; the last one with rows counts.
    fn answers(&mut self, binary: bool) -> Res<Answer> {
        let mut out = Answer::default();
        loop {
            let m = self.recv()?;
            let mut a = Answer::default();
            match m[0] {
                0 => self.ok(&m[1..], &mut a),
                0xfb => {
                    // LOAD DATA LOCAL: send nothing
                    self.send(&[])?;
                    let _ = self.recv();
                    return Err("LOAD DATA LOCAL is not supported".into());
                }
                _ => {
                    let n = Rd(&m).lenenc() as usize;
                    let cols = self.columns(n)?;
                    loop {
                        let row = self.recv()?;
                        if row[0] == 0xfe && row.len() < 0xff_ffff && (self.caps & DEPRECATE_EOF != 0 || row.len() < 9) {
                            if self.caps & DEPRECATE_EOF != 0 {
                                self.ok(&row[1..], &mut a);
                            } else {
                                self.status = Rd(row.get(3..).unwrap_or(&[])).int(2) as u16;
                            }
                            break;
                        }
                        if binary {
                            binary_row(&row, &cols, &mut a.cells);
                        } else {
                            let mut r = Rd(&row);
                            for c in &cols {
                                if r.0.first() == Some(&0xfb) {
                                    r.take(1);
                                    a.cells.push(Cell::Null);
                                } else {
                                    a.cells.push(cell(c, r.text()));
                                }
                            }
                        }
                    }
                    a.cols = cols.into_iter().map(|c| c.name).collect();
                    a.changes = 0;
                }
            }
            if out.cols.is_empty() || !a.cols.is_empty() {
                out = a;
            }
            // more results follow (a script or a procedure)
            if self.status & 8 == 0 {
                return Ok(out);
            }
        }
    }

    fn prepare(&mut self, sql: &str) -> Res<Stmt> {
        if let Some(i) = self.stmts.iter().position(|s| s.sql == sql) {
            return Ok(self.stmts.remove(i));
        }
        if self.stmts.len() >= KEEP {
            let old = self.stmts.remove(0);
            self.command(0x19, &old.id.to_le_bytes())?;
        }
        self.command(0x16, sql.as_bytes())?;
        let m = self.recv()?;
        let mut r = Rd(&m[1..]);
        let id = r.int(4) as u32;
        let cols = r.int(2) as usize;
        let params = r.int(2) as usize;
        self.columns(params)?;
        self.columns(cols)?;
        Ok(Stmt { sql: sql.into(), id, params })
    }
}

/// A value in text form as its type says.
fn cell(c: &Col, d: &[u8]) -> Cell {
    let t = std::str::from_utf8(d).unwrap_or("");
    let v = match c.kind {
        1 if c.len == 1 => t.parse::<i64>().ok().map(|v| Cell::Bool(v != 0)),
        1 | 2 | 3 | 8 | 9 | 13 => t.parse().ok().map(Cell::Int),
        4 | 5 => t.parse().ok().map(Cell::Float),
        16 => Some(bits(c, d)),
        // decimal: exact as a float up to 15 digits, else text
        0 | 0xf6 if t.len() <= 15 => t.parse().ok().map(Cell::Float),
        _ => None,
    };
    v.unwrap_or_else(|| Cell::Text(d.to_vec()))
}

fn bits(c: &Col, d: &[u8]) -> Cell {
    let v = d.iter().fold(0i64, |v, &b| v << 8 | b as i64);
    if c.len == 1 { Cell::Bool(v != 0) } else { Cell::Int(v) }
}

fn binary_row(row: &[u8], cols: &[Col], out: &mut Vec<Cell>) {
    let mut r = Rd(&row[1..]);
    let nulls = r.take((cols.len() + 9) / 8);
    for (i, c) in cols.iter().enumerate() {
        if nulls.get((i + 2) / 8).is_some_and(|b| b >> ((i + 2) % 8) & 1 == 1) {
            out.push(Cell::Null);
            continue;
        }
        let unsigned = c.flags & 32 != 0;
        let mut int = |n: usize| {
            let v = r.int(n);
            let shift = 64 - 8 * n as u32;
            if unsigned { v as i64 } else { ((v << shift) as i64) >> shift }
        };
        out.push(match c.kind {
            1 => {
                let v = int(1);
                if c.len == 1 { Cell::Bool(v != 0) } else { Cell::Int(v) }
            }
            2 | 13 => Cell::Int(int(2)),
            3 | 9 => Cell::Int(int(4)),
            8 => match int(8) {
                v if unsigned && v < 0 => Cell::Text((v as u64).to_string().into_bytes()),
                v => Cell::Int(v),
            },
            4 => {
                // (the shortest text of the 32-bit number, read as a 64-bit one: 0.1 stays 0.1)
                let f = f32::from_bits(r.int(4) as u32);
                Cell::Float(f.to_string().parse().unwrap_or(f as f64))
            }
            5 => Cell::Float(f64::from_bits(r.int(8))),
            6 => Cell::Null,
            7 | 10 | 12 => {
                let n = r.int(1) as usize;
                let b = r.take(n);
                let mut d = Rd(b);
                let mut s = format!("{:04}-{:02}-{:02}", d.int(2), d.int(1), d.int(1));
                if c.kind != 10 {
                    s += &format!(" {:02}:{:02}:{:02}", d.int(1), d.int(1), d.int(1));
                    if n > 7 {
                        s += &format!(".{:06}", d.int(4));
                    }
                }
                Cell::Text(s.into_bytes())
            }
            11 => {
                let n = r.int(1) as usize;
                let mut d = Rd(r.take(n));
                let minus = d.int(1) == 1;
                let days = d.int(4);
                let mut s = format!("{}{:02}:{:02}:{:02}", if minus { "-" } else { "" }, days * 24 + d.int(1), d.int(1), d.int(1));
                if n > 8 {
                    s += &format!(".{:06}", d.int(4));
                }
                Cell::Text(s.into_bytes())
            }
            16 => bits(c, r.text()),
            _ => cell(c, r.text()),
        });
    }
}

impl Wire for Conn {
    fn query(&mut self, sql: &str, params: &[Cell]) -> Res<Answer> {
        if params.is_empty() {
            self.command(3, sql.as_bytes())?;
            return self.answers(false);
        }
        let st = self.prepare(sql)?;
        if st.params != params.len() {
            let (want, id) = (st.params, st.id);
            self.command(0x19, &id.to_le_bytes())?;
            return Err(format!("the statement has {want} placeholders, but {} values were given", params.len()).into());
        }
        let mut b = st.id.to_le_bytes().to_vec();
        b.push(0);
        b.extend_from_slice(&1u32.to_le_bytes());
        let mut nulls = vec![0u8; params.len().div_ceil(8)];
        let (mut types, mut vals) = (Vec::new(), Vec::new());
        for (i, p) in params.iter().enumerate() {
            let t = match p {
                Cell::Null => {
                    nulls[i / 8] |= 1 << (i % 8);
                    6
                }
                Cell::Int(v) => {
                    vals.extend_from_slice(&v.to_le_bytes());
                    8
                }
                Cell::Bool(v) => {
                    vals.push(*v as u8);
                    1
                }
                Cell::Float(v) => {
                    vals.extend_from_slice(&v.to_le_bytes());
                    5
                }
                Cell::Text(t) => {
                    put_lenenc(&mut vals, t.len());
                    vals.extend_from_slice(t);
                    if std::str::from_utf8(t).is_ok() { 0xfd } else { 0xfc }
                }
            };
            types.extend_from_slice(&[t, 0]);
        }
        b.extend_from_slice(&nulls);
        b.push(1);
        b.extend_from_slice(&types);
        b.extend_from_slice(&vals);
        self.command(0x17, &b)?;
        let r = self.answers(true);
        self.stmts.push(st);
        r
    }
    fn script(&mut self, sql: &str) -> Res<()> {
        // several statements in one text are allowed only here
        self.command(0x1b, &[0, 0])?;
        self.recv()?;
        self.command(3, sql.as_bytes())?;
        let r = self.answers(false);
        if !self.broken {
            self.command(0x1b, &[1, 0])?;
            self.recv()?;
        }
        r.map(|_| ())
    }
    fn tx(&self) -> u8 {
        (self.status & 1) as u8
    }
    fn broken(&self) -> bool {
        self.broken
    }
    fn socket(&self) -> &Arc<crate::sock::Conn> {
        &self.s
    }
    fn quit(&mut self) {
        let _ = self.command(1, &[]);
    }
}
