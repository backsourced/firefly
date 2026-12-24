//! The PostgreSQL side of `Db` (std/db.ffx): the frontend/backend wire protocol v3, written
//! directly; sql.rs has the pool and the functions for programs.
//!
//! * Authentication: trust, cleartext, MD5 and SCRAM-SHA-256 (the default since PostgreSQL 14).
//! * Queries use the extended protocol (Parse/Bind/Execute/Sync) with every parameter sent as
//!   text and typed by the server, so values are never spliced into SQL. `?` placeholders are
//!   rewritten to `$1, $2, ...` (outside quotes) so SQLite-style SQL works unchanged.
//! * Results come back in text format and are converted by column type.

use super::sql::{Answer, Cell, Fail, Params, Res, Tls, Wire};
use std::sync::Arc;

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

/// Reads a message from the front. The server (or somebody between) can send anything, so a
/// message that ends too early is an error, not a reason to stop the program.
struct Rd<'a>(&'a [u8]);

const WRONG: &str = "protocol error from the database server";
/// The most work a server may ask for at a login (they ask for 4096 rounds); without a limit it
/// could keep a program busy for minutes.
const MAX_ROUNDS: u32 = 10_000_000;

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(WRONG)?;
        self.0 = b;
        Ok(a)
    }
    fn i32(&mut self) -> Res<i32> {
        self.take(4).map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn text(&mut self) -> Res<&'a [u8]> {
        let n = self.0.iter().position(|&x| x == 0).ok_or(WRONG)?;
        let t = self.take(n)?;
        self.take(1)?;
        Ok(t)
    }
}

/// The names and types of the columns.
fn columns(b: &[u8], names: &mut Vec<String>, types: &mut Vec<u32>) -> Res<()> {
    let mut r = Rd(b);
    let n = r.take(2)?;
    for _ in 0..u16::from_be_bytes([n[0], n[1]]) {
        names.push(String::from_utf8_lossy(r.text()?).into_owned());
        r.take(6)?;
        types.push(r.i32()? as u32);
        r.take(8)?;
    }
    Ok(())
}

fn row(b: &[u8], types: &[u32], cells: &mut Vec<Cell>) -> Res<()> {
    let mut r = Rd(b);
    let n = r.take(2)?;
    if u16::from_be_bytes([n[0], n[1]]) as usize != types.len() {
        return Err(WRONG.into());
    }
    for &t in types {
        let len = r.i32()?;
        cells.push(if len < 0 { Cell::Null } else { cell(t, r.take(len as usize)?) });
    }
    Ok(())
}

fn server_error(body: &[u8]) -> Fail {
    let mut code = String::new();
    let mut text = String::new();
    let mut detail = String::new();
    for f in body.split(|&b| b == 0) {
        if f.is_empty() {
            continue;
        }
        let v = String::from_utf8_lossy(&f[1..]).into_owned();
        match f[0] {
            b'C' => code = v,
            b'M' => text = v,
            b'D' => detail = v,
            _ => {}
        }
    }
    if !detail.is_empty() {
        text.push_str(&format!(" ({detail})"));
    }
    let kind = match code.as_str() {
        "23505" => "unique",
        "23503" => "foreign_key",
        "23502" => "not_null",
        "23514" => "check",
        "40001" | "40P01" | "55P03" => "retry",
        "28P01" | "28000" => "login",
        c if c.starts_with("08") || c.starts_with("57P") => "connection",
        c if c.starts_with("42") => "sql",
        _ => "",
    };
    Fail { kind, code, text }
}

pub(crate) struct Conn {
    s: Arc<crate::sock::Conn>,
    broken: bool,
    /// transaction status from the last ReadyForQuery: b'I' idle, b'T' in a transaction, b'E' failed
    tx: u8,
}

impl Conn {
    fn lost(&mut self, e: std::io::Error) -> Fail {
        self.broken = true;
        Fail::lost(&e)
    }
    fn send(&mut self, data: &[u8]) -> Res<()> {
        self.s.write(data).map_err(|e| self.lost(e))
    }

    /// Next backend message (type, body).
    fn recv(&mut self) -> Res<(u8, Vec<u8>)> {
        let h = self.s.read_exact(5).map_err(|e| self.lost(e))?;
        let len = i32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize;
        if !(4..1 << 30).contains(&len) {
            self.broken = true;
            return Err(WRONG.into());
        }
        let body = self.s.read_exact(len - 4).map_err(|e| self.lost(e))?;
        Ok((h[0], body))
    }

    pub(crate) fn connect(p: &Params) -> Res<Conn> {
        let s = p.dial("PostgreSQL")?;
        let mut c = Conn { s, broken: false, tx: b'I' };
        if p.tls != Tls::Off {
            let mut ask = 8i32.to_be_bytes().to_vec();
            ask.extend_from_slice(&80877103i32.to_be_bytes());
            c.send(&ask)?;
            match c.s.read_exact(1).map_err(|e| c.lost(e))?[0] {
                b'S' => p.start_tls(&c.s)?,
                _ if p.tls == Tls::Try => {}
                _ => return Err("the PostgreSQL server does not offer encryption (sslmode=disable connects without it)".into()),
            }
        }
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
        let mut proven = false;
        loop {
            let (k, b) = c.recv()?;
            match k {
                b'R' => {
                    let mut r = Rd(&b);
                    let code = r.i32()?;
                    match code {
                        // whoever has not shown that they know the password is not the server
                        0 if scram.is_some() && !proven => return Err("the database server did not prove who it is".into()),
                        0 => {}
                        3 => {
                            let mut m = Vec::new();
                            cstr(&mut m, &p.password);
                            c.send(&msg(b'p', &m))?;
                        }
                        5 => {
                            let inner = crate::backend::crypto::hex(&md5(format!("{}{}", p.password, p.user).as_bytes()));
                            let mut x = inner.into_bytes();
                            x.extend_from_slice(r.take(4)?);
                            let mut m = Vec::new();
                            cstr(&mut m, &format!("md5{}", crate::backend::crypto::hex(&md5(&x))));
                            c.send(&msg(b'p', &m))?;
                        }
                        10 => {
                            let mechs: Vec<String> = r.0.split(|&x| x == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
                            if !mechs.iter().any(|m| m == "SCRAM-SHA-256") {
                                return Err(format!("the server wants a login this Firefly does not know: {}", mechs.join(", ")).into());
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
                            let server_first = String::from_utf8_lossy(r.0).into_owned();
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
                            if !r.starts_with(&nonce) || !(1..=MAX_ROUNDS).contains(&iters) {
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
                            let fin = String::from_utf8_lossy(r.0).into_owned();
                            let v = fin.split(',').find_map(|x| x.strip_prefix("v=")).unwrap_or("");
                            let server_key = crate::backend::crypto::hmac_sha256(&salted, b"Server Key");
                            let want = crate::backend::crypto::b64_encode(&crate::backend::crypto::hmac_sha256(&server_key, auth.as_bytes()), false);
                            if v != want {
                                return Err("the database server's SCRAM signature does not match".into());
                            }
                            proven = true;
                        }
                        other => return Err(format!("the server wants a login this Firefly does not know ({other})").into()),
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

    /// Read until ReadyForQuery, collecting the (last) result and the first error.
    fn collect(&mut self) -> Res<Answer> {
        let mut res = Answer::default();
        let mut types: Vec<u32> = Vec::new();
        let mut err: Option<Fail> = None;
        loop {
            let (k, b) = self.recv()?;
            match k {
                b'T' => {
                    res = Answer::default();
                    types.clear();
                    columns(&b, &mut res.cols, &mut types).inspect_err(|_| self.broken = true)?;
                }
                b'D' => row(&b, &types, &mut res.cells).inspect_err(|_| self.broken = true)?,
                b'C' => res.changes = changes_of(&String::from_utf8_lossy(b.split(|&x| x == 0).next().unwrap_or(b""))),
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
                // COPY FROM STDIN: there is nothing to copy
                b'G' => self.send(&msg(b'f', b"COPY FROM STDIN is not supported\0"))?,
                _ => {} // ParseComplete, BindComplete, NoData, notices, ...
            }
        }
    }
}

/// Lengths are sent as 32-bit numbers. Without this, a value of more than 4 GB would get a small
/// length, and the server would read the rest of the value as commands of ours.
fn check_size(sql: &str, params: &[Cell]) -> Res<()> {
    if sql.contains('\0') {
        return Err("SQL cannot contain a zero byte; give the value as a parameter (`?`)".into());
    }
    let all: usize = sql.len() + params.iter().map(|p| if let Cell::Text(t) = p { t.len() + 4 } else { 32 }).sum::<usize>();
    if all > 1 << 30 {
        return Err("PostgreSQL takes at most 1 GB in one statement".into());
    }
    Ok(())
}

/// A value in text format as its type says.
fn cell(oid: u32, d: &[u8]) -> Cell {
    let t = std::str::from_utf8(d).unwrap_or("");
    let v = match oid {
        16 => Some(Cell::Bool(t == "t")),
        20 | 21 | 23 | 26 | 28 => t.parse().ok().map(Cell::Int),
        700 | 701 => t.parse().ok().map(Cell::Float),
        // numeric: exact as a float up to 15 digits, else text
        1700 if t.len() <= 15 => t.parse().ok().map(Cell::Float),
        _ => None,
    };
    v.unwrap_or_else(|| Cell::Text(d.to_vec()))
}

impl Wire for Conn {
    fn query(&mut self, sql: &str, params: &[Cell]) -> Res<Answer> {
        let sql = &rewrite_placeholders(sql);
        if params.len() > 65535 {
            return Err(format!("PostgreSQL takes at most 65535 values in one statement, not {}", params.len()).into());
        }
        check_size(sql, params)?;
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
        b.extend_from_slice(&(params.len() as u16).to_be_bytes());
        for v in params {
            let d = match v {
                Cell::Null => {
                    b.extend_from_slice(&(-1i32).to_be_bytes());
                    continue;
                }
                Cell::Int(i) => i.to_string().into_bytes(),
                Cell::Bool(x) => if *x { b"t".to_vec() } else { b"f".to_vec() },
                Cell::Float(f) if f.is_nan() => b"NaN".to_vec(),
                Cell::Float(f) if f.is_infinite() => if *f > 0.0 { b"Infinity".to_vec() } else { b"-Infinity".to_vec() },
                Cell::Float(f) => format!("{f:?}").into_bytes(),
                Cell::Text(t) => t.clone(),
            };
            b.extend_from_slice(&(d.len() as i32).to_be_bytes());
            b.extend_from_slice(&d);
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

    fn script(&mut self, sql: &str) -> Res<()> {
        check_size(sql, &[])?;
        let mut q = Vec::new();
        cstr(&mut q, sql);
        self.send(&msg(b'Q', &q))?;
        self.collect().map(|_| ())
    }
    fn tx(&self) -> u8 {
        match self.tx {
            b'T' => 1,
            b'E' => 2,
            _ => 0,
        }
    }
    fn broken(&self) -> bool {
        self.broken
    }
    fn socket(&self) -> &Arc<crate::sock::Conn> {
        &self.s
    }
    fn quit(&mut self) {
        let _ = self.send(&msg(b'X', &[]));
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn messages_that_end_too_early() {
        let good = [&1u16.to_be_bytes()[..], b"id\0", &[0; 6], &23i32.to_be_bytes(), &[0; 8]].concat();
        let (mut names, mut types) = (vec![], vec![]);
        columns(&good, &mut names, &mut types).unwrap();
        assert_eq!((names, types.clone()), (vec!["id".to_string()], vec![23]));
        for n in 0..good.len() {
            assert!(columns(&good[..n], &mut vec![], &mut vec![]).is_err(), "{n}");
        }
        let good = [&1u16.to_be_bytes()[..], &2i32.to_be_bytes(), b"42"].concat();
        let mut cells = vec![];
        row(&good, &types, &mut cells).unwrap();
        assert_eq!(cells, [Cell::Int(42)]);
        for n in 0..good.len() {
            assert!(row(&good[..n], &types, &mut vec![]).is_err(), "{n}");
        }
        assert!(row(&[0, 1, 0x7f, 0xff, 0xff, 0xff, 1], &types, &mut vec![]).is_err());
        // more values than columns
        assert!(row(&[0, 9], &types, &mut vec![]).is_err());
        assert!(check_size("SELECT 1\0", &[]).is_err());
    }
    #[test]
    fn helpers() {
        assert_eq!(crate::backend::crypto::hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(crate::backend::crypto::hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(rewrite_placeholders("SELECT * FROM t WHERE a = ? AND b = '?' AND c = ? -- ?\n"), "SELECT * FROM t WHERE a = $1 AND b = '?' AND c = $2 -- ?\n");
        assert_eq!(rewrite_placeholders("SELECT $1, ?"), "SELECT $1, ?");
        assert_eq!(changes_of("INSERT 0 3"), 3);
        assert_eq!(changes_of("CREATE TABLE"), 0);
    }
}
