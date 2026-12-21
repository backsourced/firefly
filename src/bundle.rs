//! Portable single-file programs.
//!
//! * `.ffx`  – a text/binary bundle of every source file; runs anywhere Firefly is installed
//!   (`firefly app.ffx`, or `./app.ffx` on Unix thanks to the `#!/usr/bin/env firefly` line).
//! * `--exe` – the Firefly runtime itself with the bundle appended: one self-contained
//!   executable (`.exe` on Windows) that needs nothing installed.

use crate::driver::{self, MemSource};
use crate::{codegen, project};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAGIC: &[u8] = b"FFX1\n";
const TRAILER: &[u8; 8] = b"FFXEXE01";

pub struct Bundle {
    pub entry: String,
    pub search: Vec<String>,
    pub files: Vec<(String, String)>,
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
    let search = project::search_dirs(entry).iter().map(|p| driver::display_path(p)).collect();
    Ok(Bundle { entry: key, search, files })
}

pub fn serialize(b: &Bundle) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(format!("entry {}\n", b.entry).as_bytes());
    for s in &b.search {
        out.extend_from_slice(format!("search {s}\n").as_bytes());
    }
    for (k, c) in &b.files {
        out.extend_from_slice(format!("file {} {}\n", k.len(), c.len()).as_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(c.as_bytes());
        out.push(b'\n');
    }
    out
}

pub fn parse(mut data: &[u8]) -> Result<Bundle, String> {
    if data.starts_with(b"#!") {
        let nl = data.iter().position(|&c| c == b'\n').ok_or("corrupt bundle")?;
        data = &data[nl + 1..];
    }
    if !data.starts_with(MAGIC) {
        return Err("not a Firefly bundle (bad header)".into());
    }
    data = &data[MAGIC.len()..];
    let (mut entry, mut search, mut files) = (String::new(), Vec::new(), Vec::new());
    let line = |d: &mut &[u8]| -> Result<String, String> {
        let nl = d.iter().position(|&c| c == b'\n').ok_or("corrupt bundle")?;
        let s = String::from_utf8_lossy(&d[..nl]).into_owned();
        *d = &d[nl + 1..];
        Ok(s)
    };
    while !data.is_empty() {
        let l = line(&mut data)?;
        if let Some(e) = l.strip_prefix("entry ") {
            entry = e.to_string();
        } else if let Some(s) = l.strip_prefix("search ") {
            search.push(s.to_string());
        } else if let Some(h) = l.strip_prefix("file ") {
            let mut it = h.split(' ');
            let kl: usize = it.next().and_then(|x| x.parse().ok()).ok_or("corrupt bundle")?;
            let cl: usize = it.next().and_then(|x| x.parse().ok()).ok_or("corrupt bundle")?;
            if data.len() < kl + cl + 1 {
                return Err("truncated bundle".into());
            }
            let k = String::from_utf8_lossy(&data[..kl]).into_owned();
            let c = String::from_utf8_lossy(&data[kl..kl + cl]).into_owned();
            data = &data[kl + cl + 1..];
            files.push((k, c));
        } else {
            return Err(format!("corrupt bundle: unexpected line '{l}'"));
        }
    }
    if entry.is_empty() {
        return Err("corrupt bundle: no entry point".into());
    }
    Ok(Bundle { entry, search, files })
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

pub fn run(data: &[u8], args: Vec<String>) -> Result<i32, String> {
    let b = parse(data)?;
    let entry_src = b.files.iter().find(|(k, _)| *k == b.entry).map(|(_, s)| s.clone()).ok_or("corrupt bundle: missing entry file")?;
    let files: HashMap<String, String> = b.files.into_iter().collect();
    let fs = MemSource { files, search: b.search };
    let l = driver::load(&b.entry, entry_src, &fs)?;
    let prog = driver::check_loaded(l)?;
    codegen::jit_run(&prog, args)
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
