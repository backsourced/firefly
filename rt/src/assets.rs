//! Game assets: one resolver for every loader (textures, sounds, models, maps, fonts).
//!
//! A path is looked up, in order:
//!   1. as given (relative to the working directory, or absolute);
//!   2. relative to the program's directory: `$FIREFLY_PROGRAM_DIR` (set by `firefly run`
//!      to the source file's directory) and the executable's directory;
//!   3. in an asset pack embedded in the executable (`firefly build --exe` / `bundle --exe`
//!      append the program's `assets/` folder) or named by `$FIREFLY_ASSET_PACK` (a `.ffb`
//!      bundle with assets appended).
//!
//! Pack layout (appended to any file): the file bytes, then an index of
//! `[u32 name length][name][u64 offset][u64 length]` records, then `[u64 pack start]`,
//! `[u64 index offset]` and the 8-byte magic `FFASSET1`. Offsets are from the start of the
//! host file; `pack start` is the host's own length (so a host can ignore the pack).

use crate::text::{bytes, mk_str, mk_string, text};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const PACK_MAGIC: &[u8; 8] = b"FFASSET1";

pub struct Pack {
    file: PathBuf,
    entries: HashMap<String, (u64, u64)>,
}

fn read_pack(path: &Path) -> Option<Pack> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.seek(SeekFrom::End(0)).ok()?;
    if len < 24 {
        return None;
    }
    f.seek(SeekFrom::Start(len - 24)).ok()?;
    let mut tail = [0u8; 24];
    f.read_exact(&mut tail).ok()?;
    if &tail[16..] != PACK_MAGIC {
        return None;
    }
    let idx = u64::from_le_bytes(tail[8..16].try_into().ok()?);
    if idx > len - 24 {
        return None;
    }
    f.seek(SeekFrom::Start(idx)).ok()?;
    let mut buf = vec![0u8; (len - 24 - idx) as usize];
    f.read_exact(&mut buf).ok()?;
    let mut entries = HashMap::new();
    let mut i = 0usize;
    while i + 4 <= buf.len() {
        let n = u32::from_le_bytes(buf[i..i + 4].try_into().ok()?) as usize;
        i += 4;
        if i + n + 16 > buf.len() {
            break;
        }
        let name = String::from_utf8_lossy(&buf[i..i + n]).into_owned();
        i += n;
        let off = u64::from_le_bytes(buf[i..i + 8].try_into().ok()?);
        let l = u64::from_le_bytes(buf[i + 8..i + 16].try_into().ok()?);
        i += 16;
        entries.insert(name, (off, l));
    }
    Some(Pack { file: path.to_path_buf(), entries })
}

fn packs() -> &'static Vec<Pack> {
    static P: OnceLock<Vec<Pack>> = OnceLock::new();
    P.get_or_init(|| {
        let mut v = Vec::new();
        if let Ok(p) = std::env::var("FIREFLY_ASSET_PACK") {
            if let Some(pk) = read_pack(Path::new(&p)) {
                v.push(pk);
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(pk) = read_pack(&exe) {
                v.push(pk);
            }
        }
        v
    })
}

/// Normalise "a/./b/../c" and backslashes; strip a leading "./".
pub fn norm(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let p2 = p.replace('\\', "/");
    let abs = p2.starts_with('/');
    for part in p2.split('/') {
        match part {
            "" | "." => {}
            ".." if out.last().is_some_and(|l| *l != "..") => {
                out.pop();
            }
            x => out.push(x),
        }
    }
    let s = out.join("/");
    if abs { format!("/{s}") } else { s }
}

fn program_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(d) = std::env::var("FIREFLY_PROGRAM_DIR") {
        if !d.is_empty() {
            v.push(PathBuf::from(d));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            v.push(d.to_path_buf());
        }
    }
    v
}

pub enum Found {
    File(PathBuf),
    Packed(&'static Pack, u64, u64),
}

pub fn find(path: &str) -> Option<Found> {
    let p = Path::new(path);
    if crate::allow::readable(p) && p.is_file() {
        return Some(Found::File(p.to_path_buf()));
    }
    if p.is_relative() {
        for d in program_dirs() {
            let c = d.join(p);
            if crate::allow::readable(&c) && c.is_file() {
                return Some(Found::File(c));
            }
        }
    }
    let key = norm(path);
    for pk in packs() {
        if let Some(&(o, l)) = pk.entries.get(&key) {
            return Some(Found::Packed(pk, o, l));
        }
    }
    None
}

/// Read an asset's bytes (see the module docs for where it is looked up).
pub fn read(path: &str) -> Result<Vec<u8>, String> {
    match find(path) {
        Some(Found::File(f)) => std::fs::read(&f).map_err(|e| format!("cannot read '{}': {e}", f.display())),
        Some(Found::Packed(pk, o, l)) => {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = std::fs::File::open(&pk.file).map_err(|e| e.to_string())?;
            f.seek(SeekFrom::Start(o)).map_err(|e| e.to_string())?;
            let mut b = vec![0u8; l as usize];
            f.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(b)
        }
        None if !crate::allow::readable(Path::new(path)) => Err(format!("cannot read '{path}': {}", crate::allow::read(path).map_or_else(|e| e.to_string(), |_| String::new()))),
        None => Err(format!("cannot find '{path}' (looked in the working directory, the program's directory and embedded assets)")),
    }
}

/// Build an asset pack for the files under `dir` (names relative to `base`, '/'-separated),
/// to be appended to a host file of `host_len` bytes.
pub fn make_pack(files: &[(String, Vec<u8>)], host_len: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = Vec::new();
    for (name, data) in files {
        let off = host_len + out.len() as u64;
        out.extend_from_slice(data);
        index.extend_from_slice(&(name.len() as u32).to_le_bytes());
        index.extend_from_slice(name.as_bytes());
        index.extend_from_slice(&off.to_le_bytes());
        index.extend_from_slice(&(data.len() as u64).to_le_bytes());
    }
    let idx_off = host_len + out.len() as u64;
    out.extend_from_slice(&index);
    out.extend_from_slice(&host_len.to_le_bytes());
    out.extend_from_slice(&idx_off.to_le_bytes());
    out.extend_from_slice(PACK_MAGIC);
    out
}

pub fn b64_decode(s: &[u8]) -> Vec<u8> {
    let mut val = [255u8; 256];
    for (i, c) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().enumerate() {
        val[*c as usize] = i as u8;
    }
    val[b'-' as usize] = 62;
    val[b'_' as usize] = 63;
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in s {
        let v = val[c as usize];
        if v == 255 {
            continue;
        }
        acc = ((acc << 6) | v as u32) & 0xFFFFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

crate::rt_functions! { table_assets;
    fn firefly_asset_read(path: i64) -> i64 {
        match read(&text(path)) {
            Ok(b) => mk_str(&b),
            Err(e) => {
                crate::sys::set_err(e);
                0
            }
        }
    }
    fn firefly_asset_resolve(path: i64) -> i64 {
        match find(&text(path)) {
            Some(Found::File(f)) => mk_string(&f.to_string_lossy()),
            Some(Found::Packed(..)) => mk_string(&format!("embedded:{}", norm(&text(path)))),
            None => mk_string(""),
        }
    }
    fn firefly_asset_mtime(path: i64) -> i64 {
        match find(&text(path)) {
            Some(Found::File(f)) => std::fs::metadata(f)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
            _ => 0,
        }
    }
    fn firefly_bytes_b64(s: i64) -> i64 {
        mk_str(&b64_decode(bytes(s)))
    }
}
