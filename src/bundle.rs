//! Portable single-file programs.
//!
//! * `.ffb`  – a bundle of every source file of the program (it carries **source code**, not
//!   machine code); runs anywhere Firefly is installed (`firefly app.ffb`, or `./app.ffb` on
//!   Unix thanks to the `#!/usr/bin/env firefly` line). Format `FFX2`: a SHA-256 of the
//!   payload is checked before running, so a truncated or corrupted file is refused (this is
//!   integrity, not authenticity: anyone can edit a bundle and recompute the hash).
//!   `--strip` removes comments, doc comments and indentation (identifiers are never renamed;
//!   line breaks are kept so error line numbers match; a file whose token stream would change
//!   is kept as written).
//! * `--exe` – a native executable compiled by the C backend (see main.rs). Only when no C
//!   compiler is available (or with `--embed-compiler`) is the old form used: this Firefly
//!   executable itself with the bundle appended, which compiles the program at startup.

use crate::driver::{self, MemSource};
use crate::project;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC_V1: &[u8] = b"FFX1\n";
const MAGIC: &[u8] = b"FFX2\n";
const TRAILER: &[u8; 8] = b"FFXEXE01";

pub struct Bundle {
    pub entry: String,
    pub search: Vec<String>,
    pub files: Vec<(String, String)>,
    /// the files the program embeds (see embed.rs)
    pub embeds: Vec<(String, Vec<u8>)>,
}

/// Remove comments (including doc comments) and indentation from every file.
/// A file is only replaced when its token stream is unchanged by this.
pub fn strip(b: &mut Bundle) -> (usize, usize) {
    let (mut before, mut after) = (0, 0);
    for (_, src) in b.files.iter_mut() {
        before += src.len();
        let s = strip_source(src);
        if same_tokens(src, &s) {
            *src = s;
        }
        after += src.len();
    }
    (before, after)
}

fn same_tokens(a: &str, b: &str) -> bool {
    use crate::lexer::{lex, InterpTok, Tok};
    let norm = |t: &Tok| -> Tok {
        match t {
            Tok::Interp(xs) => Tok::Interp(
                xs.iter()
                    .map(|x| match x {
                        InterpTok::Expr { src, .. } => InterpTok::Expr { src: strip_source(src).trim().to_string(), line: 0, col: 0 },
                        o => o.clone(),
                    })
                    .collect(),
            ),
            o => o.clone(),
        }
    };
    match (lex(a, 0), lex(b, 0)) {
        // (the first token's newline flag only records leading comments/blank lines)
        (Ok(x), Ok(y)) => x.len() == y.len() && x.iter().zip(&y).enumerate().all(|(i, (p, q))| (i == 0 || p.nl_before == q.nl_before) && norm(&p.tok) == norm(&q.tok)),
        _ => false,
    }
}

/// Comment/whitespace stripping that understands strings (with `{...}` interpolation, which
/// may contain strings) and char literals.
pub fn strip_source(src: &str) -> String {
    let cs: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    fn string(cs: &[char], i: &mut usize, out: &mut String) {
        // at the opening quote
        out.push('"');
        *i += 1;
        while *i < cs.len() {
            let c = cs[*i];
            out.push(c);
            *i += 1;
            match c {
                '\\' if *i < cs.len() => {
                    out.push(cs[*i]);
                    *i += 1;
                }
                '"' => return,
                '{' => {
                    // interpolated expression: copy up to the matching brace, strings included
                    let mut depth = 1;
                    while *i < cs.len() && depth > 0 {
                        let d = cs[*i];
                        if d == '"' {
                            string(cs, i, out);
                            continue;
                        }
                        if d == '{' {
                            depth += 1;
                        } else if d == '}' {
                            depth -= 1;
                        }
                        out.push(d);
                        *i += 1;
                    }
                }
                _ => {}
            }
        }
    }
    while i < cs.len() {
        let c = cs[i];
        match c {
            '"' => string(&cs, &mut i, &mut out),
            '\'' => {
                // char literal: copy through the closing quote
                out.push(c);
                i += 1;
                if i < cs.len() && cs[i] == '\\' {
                    out.push(cs[i]);
                    i += 1;
                }
                while i < cs.len() && cs[i] != '\'' && cs[i] != '\n' {
                    out.push(cs[i]);
                    i += 1;
                }
                if i < cs.len() && cs[i] == '\'' {
                    out.push('\'');
                    i += 1;
                }
            }
            '/' if cs.get(i + 1) == Some(&'/') => {
                while i < cs.len() && cs[i] != '\n' {
                    i += 1;
                }
            }
            '/' if cs.get(i + 1) == Some(&'*') => {
                let mut nl = false;
                i += 2;
                while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                    nl |= cs[i] == '\n';
                    i += 1;
                }
                i += 2;
                out.push(if nl { '\n' } else { ' ' });
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    // keep every line (possibly empty) so line numbers in errors and `$line` stay the same
    let mut res = String::with_capacity(out.len());
    for l in out.lines() {
        res.push_str(l.trim());
        res.push('\n');
    }
    let n = res.trim_end().len();
    res.truncate(n);
    res.push('\n');
    res
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// SHA-256 (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
        0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for t in 0..16 {
            w[t] = u32::from_be_bytes(chunk[4 * t..4 * t + 4].try_into().unwrap());
        }
        for t in 16..64 {
            let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
            let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16].wrapping_add(s0).wrapping_add(w[t - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for t in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[t]).wrapping_add(w[t]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for k in 0..8 {
            h[k] = h[k].wrapping_add(v[k]);
        }
    }
    let mut out = [0u8; 32];
    for k in 0..8 {
        out[4 * k..4 * k + 4].copy_from_slice(&h[k].to_be_bytes());
    }
    out
}

pub fn make(entry: &Path) -> Result<Bundle, String> {
    let l = driver::load_file(entry)?;
    // type-check now so broken programs are never bundled
    let sources = l.sources.clone();
    driver::check_loaded(l)?;
    let key = sources[0].0.clone();
    let mut files = vec![(key.clone(), sources[0].1.clone())];
    for (k, s) in sources.iter().skip(2) {
        files.push((k.clone(), s.clone()));
    }
    let dirs = project::search_dirs(entry);
    let mut search: Vec<String> = dirs.iter().map(|p| driver::display_path(p)).collect();
    // packages (`import mathx`) travel as `name=dir` entries
    search.extend(project::packages_in(&dirs).into_iter().map(|(n, d)| format!("{n}={d}")));
    let mut b = Bundle { entry: key, search, files, embeds: crate::embed::used() };
    leave_out_folders(&mut b);
    Ok(b)
}

/// The folder that holds all of a bundle's files gets the name `/app`: where it is on the
/// computer of whoever made the bundle (often with their name in it) is nobody else's business.
fn leave_out_folders(b: &mut Bundle) {
    let within = |p: &str, dir: &str| p == dir || p.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
    let dir_of = |s: &str| s.split_once('=').map_or(s, |(_, d)| d).to_string();
    // (a folder without any file of the program finds nothing, and need not be there)
    b.search.retain(|s| b.files.iter().any(|(k, _)| within(k, &dir_of(s))));
    let folders = b.files.iter().filter_map(|(k, _)| k.rsplit_once('/').map(|x| x.0.to_string())).chain(b.embeds.iter().filter_map(|(k, _)| k.rsplit_once('/').map(|x| x.0.to_string()))).chain(b.search.iter().map(|s| dir_of(s)));
    let Some(all) = folders.reduce(|a, d| a.split('/').zip(d.split('/')).take_while(|(x, y)| x == y).map(|x| x.0).collect::<Vec<_>>().join("/")) else { return };
    // none in common: files on different drives of Windows
    if all.is_empty() {
        return;
    }
    let short = |p: &str| if within(p, &all) { format!("/app{}", &p[all.len()..]) } else { p.to_string() };
    b.entry = short(&b.entry);
    b.files.iter_mut().for_each(|(k, _)| *k = short(k));
    b.embeds.iter_mut().for_each(|(k, _)| *k = short(k));
    b.search.iter_mut().for_each(|s| *s = match s.split_once('=') {
        Some((n, d)) => format!("{n}={}", short(d)),
        None => short(s),
    });
}

pub fn serialize(b: &Bundle) -> Vec<u8> {
    let body = serialize_body(b);
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(format!("sha256 {}\n", hex(&sha256(&body))).as_bytes());
    out.extend(body);
    out
}

fn serialize_body(b: &Bundle) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("entry {}\n", b.entry).as_bytes());
    for s in &b.search {
        out.extend_from_slice(format!("search {s}\n").as_bytes());
    }
    let files = b.files.iter().map(|(k, c)| ("file", k, c.as_bytes()));
    for (what, k, c) in files.chain(b.embeds.iter().map(|(k, c)| ("embed", k, &c[..]))) {
        out.extend_from_slice(format!("{what} {} {}\n", k.len(), c.len()).as_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(c);
        out.push(b'\n');
    }
    out
}

/// Does this file hold a bundle (recognised by its header, whatever the file is called)?
pub fn is_bundle(mut data: &[u8]) -> bool {
    if data.starts_with(b"#!") {
        match data.iter().position(|&c| c == b'\n') {
            Some(nl) => data = &data[nl + 1..],
            None => return false,
        }
    }
    data.starts_with(MAGIC) || data.starts_with(MAGIC_V1)
}

pub fn parse(mut data: &[u8]) -> Result<Bundle, String> {
    // an asset pack appended by `bundle` (crate::webassets) is not part of the bundle
    if data.len() >= 24 && &data[data.len() - 8..] == b"FFASSET1" {
        let start = u64::from_le_bytes(data[data.len() - 24..data.len() - 16].try_into().unwrap()) as usize;
        if start <= data.len() {
            data = &data[..start];
        }
    }
    if data.starts_with(b"#!") {
        let nl = data.iter().position(|&c| c == b'\n').ok_or("corrupt bundle")?;
        data = &data[nl + 1..];
    }
    let line = |d: &mut &[u8]| -> Result<String, String> {
        let nl = d.iter().position(|&c| c == b'\n').ok_or("corrupt bundle")?;
        let s = String::from_utf8_lossy(&d[..nl]).into_owned();
        *d = &d[nl + 1..];
        Ok(s)
    };
    if data.starts_with(MAGIC) {
        data = &data[MAGIC.len()..];
        let h = line(&mut data)?;
        let want = h.strip_prefix("sha256 ").ok_or("corrupt bundle: missing checksum")?;
        if hex(&sha256(data)) != want {
            return Err("corrupt bundle: checksum mismatch (the file was truncated or modified)".into());
        }
    } else if data.starts_with(MAGIC_V1) {
        data = &data[MAGIC_V1.len()..];
    } else {
        return Err("not a Firefly bundle (bad header)".into());
    }
    let (mut entry, mut search, mut files, mut embeds) = (String::new(), Vec::new(), Vec::new(), Vec::new());
    while !data.is_empty() {
        let l = line(&mut data)?;
        if let Some(e) = l.strip_prefix("entry ") {
            entry = e.to_string();
        } else if let Some(s) = l.strip_prefix("search ") {
            search.push(s.to_string());
        } else if let Some((what @ ("file" | "embed"), h)) = l.split_once(' ') {
            let mut it = h.split(' ');
            let kl: usize = it.next().and_then(|x| x.parse().ok()).ok_or("corrupt bundle")?;
            let cl: usize = it.next().and_then(|x| x.parse().ok()).ok_or("corrupt bundle")?;
            let all = kl.checked_add(cl).and_then(|n| n.checked_add(1)).ok_or("corrupt bundle")?;
            if data.len() < all {
                return Err("truncated bundle".into());
            }
            let k = String::from_utf8_lossy(&data[..kl]).into_owned();
            let c = &data[kl..kl + cl];
            if what == "file" {
                files.push((k, String::from_utf8_lossy(c).into_owned()));
            } else {
                embeds.push((k, c.to_vec()));
            }
            data = &data[kl + cl + 1..];
        } else {
            return Err(format!("corrupt bundle: unexpected line '{l}'"));
        }
    }
    if entry.is_empty() {
        return Err("corrupt bundle: no entry point".into());
    }
    Ok(Bundle { entry, search, files, embeds })
}

pub fn write_ffx(b: &Bundle, out: &Path) -> Result<(), String> {
    let mut data = b"#!/usr/bin/env firefly\n".to_vec();
    data.extend(serialize(b));
    std::fs::write(out, data).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    make_executable(out);
    Ok(())
}

pub fn write_exe(b: &Bundle, out: &Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut data = std::fs::read(&me).map_err(|e| format!("cannot read {}: {e}", me.display()))?;
    // never stack bundles on top of each other
    if let Some(n) = payload_len(&data) {
        data.truncate(data.len() - 16 - n);
    }
    let payload = serialize(b);
    data.extend_from_slice(&payload);
    data.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    data.extend_from_slice(TRAILER);
    std::fs::write(out, data).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    make_executable(out);
    Ok(())
}

fn payload_len(data: &[u8]) -> Option<usize> {
    if data.len() < 16 || &data[data.len() - 8..] != TRAILER {
        return None;
    }
    let n = u64::from_le_bytes(data[data.len() - 16..data.len() - 8].try_into().ok()?) as usize;
    (n + 16 <= data.len()).then_some(n)
}

/// If this executable carries an appended program, return it.
pub fn embedded() -> Option<Vec<u8>> {
    let me = std::env::current_exe().ok()?;
    let mut f = std::fs::File::open(me).ok()?;
    let len = f.metadata().ok()?.len();
    if len < 16 {
        return None;
    }
    f.seek(SeekFrom::Start(len - 16)).ok()?;
    let mut tail = [0u8; 16];
    f.read_exact(&mut tail).ok()?;
    if &tail[8..] != TRAILER {
        return None;
    }
    let n = u64::from_le_bytes(tail[..8].try_into().ok()?);
    if n + 16 > len {
        return None;
    }
    f.seek(SeekFrom::Start(len - 16 - n)).ok()?;
    let mut buf = vec![0u8; n as usize];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Where natively compiled bundles are kept: `$FIREFLY_CACHE`, else the user's cache folder.
fn app_cache_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("FIREFLY_CACHE") {
        return Some(PathBuf::from(d).join("apps"));
    }
    #[cfg(windows)]
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(d).join("firefly").join("apps"));
    }
    if let Some(d) = std::env::var_os("XDG_CACHE_HOME") {
        return Some(PathBuf::from(d).join("firefly").join("apps"));
    }
    #[cfg(target_os = "macos")]
    if let Some(h) = std::env::var_os("HOME") {
        return Some(PathBuf::from(h).join("Library/Caches/firefly/apps"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/firefly/apps"))
}

/// The cached native executable for this bundle on this machine (bundle contents, Firefly
/// version, OS and CPU all go into the name, so any change gets a fresh build).
pub fn cached_exe(data: &[u8]) -> Option<PathBuf> {
    let mut key = Vec::from(data);
    key.extend_from_slice(env!("CARGO_PKG_VERSION").as_bytes());
    key.extend_from_slice(std::env::consts::OS.as_bytes());
    key.extend_from_slice(std::env::consts::ARCH.as_bytes());
    let h = hex(&sha256(&key));
    let name = if cfg!(windows) { format!("{}.exe", &h[..32]) } else { h[..32].to_string() };
    app_cache_dir().map(|d| d.join(name))
}

/// `firefly app.ffb`: a bundle carries portable source; the first run compiles it in memory
/// (JIT) and meanwhile builds a native executable in the background into the cache; later
/// runs start that executable directly (full native speed, no compile time).
/// `FIREFLY_APP_CACHE=0` turns the cache off.
pub fn run(data: &[u8], args: Vec<String>) -> Result<i32, String> {
    let use_cache = std::env::var("FIREFLY_APP_CACHE").map(|v| v != "0").unwrap_or(true) && !firefly_rt::allow::limited(); // (compiling checks for `unsafe`)
    if use_cache {
        if let Some(exe) = cached_exe(data) {
            if exe.is_file() {
                match std::process::Command::new(&exe).args(&args).status() {
                    Ok(st) => return Ok(st.code().unwrap_or(1)),
                    Err(_) => {
                        let _ = std::fs::remove_file(&exe); // unusable: rebuild below
                    }
                }
            }
            // build it in the background with this same Firefly, for the next run
            if let (Ok(me), Some(src)) = (std::env::current_exe(), std::env::var_os("FIREFLY_ASSET_PACK")) {
                let _ = std::process::Command::new(me)
                    .arg("__cache-build")
                    .arg(&src)
                    .arg(&exe)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
        }
    }
    run_jit(data, args)
}

/// `firefly __cache-build app.ffb out`: compile a bundle to a native executable (C backend),
/// atomically: built under a temporary name, then renamed into place.
pub fn cache_build(bundle_path: &Path, out: &Path) -> Result<(), String> {
    let data = std::fs::read(bundle_path).map_err(|e| e.to_string())?;
    let b = parse(&data)?;
    let entry_src = b.files.iter().find(|(k, _)| *k == b.entry).map(|(_, s)| s.clone()).ok_or("corrupt bundle: missing entry file")?;
    let files: HashMap<String, String> = b.files.into_iter().collect();
    let fs = MemSource { files, search: b.search, embeds: b.embeds.into_iter().collect() };
    let prog = driver::compile(&b.entry, entry_src, &fs)?;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = out.with_extension(format!("tmp{}", std::process::id()));
    let r = driver::build_program(&prog, &tmp, driver::Backend::C, false);
    match r {
        Ok(()) => std::fs::rename(&tmp, out).map_err(|e| e.to_string()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn run_jit(data: &[u8], args: Vec<String>) -> Result<i32, String> {
    let b = parse(data)?;
    let entry_src = b.files.iter().find(|(k, _)| *k == b.entry).map(|(_, s)| s.clone()).ok_or("corrupt bundle: missing entry file")?;
    let files: HashMap<String, String> = b.files.into_iter().collect();
    let fs = MemSource { files, search: b.search, embeds: b.embeds.into_iter().collect() };
    let prog = driver::compile(&b.entry, entry_src, &fs)?;
    driver::run_program(&prog, args)
}

#[cfg(unix)]
fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = std::fs::metadata(p) {
        let mut perm = m.permissions();
        perm.set_mode(perm.mode() | 0o755);
        let _ = std::fs::set_permissions(p, perm);
    }
}
#[cfg(not(unix))]
fn make_executable(_p: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundles_do_not_say_where_they_were_made() {
        let file = |k: &str| (k.to_string(), String::new());
        let mut b = Bundle {
            entry: "/home/ada/shop/src/main.ffx".into(),
            search: vec!["/home/ada/shop/src".into(), "/home/ada/shop".into(), "/home/ada/.firefly/lib".into(), "mathx=/home/ada/mathx/src".into()],
            files: vec![file("/home/ada/shop/src/main.ffx"), file("/home/ada/mathx/src/lib.ffx")],
            embeds: vec![("/home/ada/shop/logo.png".into(), vec![0xff, 0, b'\n'])],
        };
        leave_out_folders(&mut b);
        assert_eq!(b.entry, "/app/shop/src/main.ffx");
        assert_eq!(b.search, ["/app/shop/src", "/app/shop", "mathx=/app/mathx/src"]);
        assert_eq!(b.files[1].0, "/app/mathx/src/lib.ffx");
        let packed = serialize(&b);
        assert!(!String::from_utf8_lossy(&packed).contains("ada"));
        assert_eq!(parse(&packed).unwrap().embeds, [("/app/shop/logo.png".to_string(), vec![0xff, 0, b'\n'])]);
    }

    #[test]
    fn sizes_that_do_not_fit_are_an_error() {
        let n = usize::MAX;
        for h in [format!("file {n} 1\n"), format!("embed {n} 1\n"), format!("file 1 {n}\n"), format!("file {n} {n}\nabc")] {
            assert!(parse(&[MAGIC_V1, b"entry a\n", h.as_bytes()].concat()).is_err());
        }
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn strip_keeps_strings_and_tokens() {
        let src = "/// doc\nint f(int x) { // c\n    return x /* inline */ + 1\n}\n\nprint(\"a // not a comment {f(\"/*x*/\")}\", '/')\n";
        let s = strip_source(src);
        assert!(!s.contains("doc") && !s.contains("inline") && !s.contains("// c"));
        assert!(s.contains("\"a // not a comment {f(\"/*x*/\")}\""));
        assert!(same_tokens(src, &s));
        let b = Bundle { entry: "m".into(), search: vec![], files: vec![("m".into(), src.into())], embeds: vec![] };
        let data = serialize(&b);
        assert!(parse(&data).is_ok());
        let mut bad = data.clone();
        let n = bad.len() - 3;
        bad[n] ^= 1;
        assert!(parse(&bad).err().unwrap().contains("checksum"));
    }
}
