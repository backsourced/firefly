//! Game assets for builds: which files a program loads at run time, so that
//! `firefly build --target wasm` can copy them next to the page (the browser preloads them
//! before the program starts) and `firefly bundle` can append them to the bundle or native
//! executable as an asset pack (read back by rt/src/assets.rs).
//!
//! A program's assets are every file under the `assets/` folder next to its entry file, plus
//! every string literal in the entry file that names an existing file (relative to the entry
//! file's directory) with an asset extension.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

static ENTRY: Mutex<Option<PathBuf>> = Mutex::new(None);

const EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "wav", "ogg", "mp3", "flac", "ttf", "otf", "woff", "woff2", "glb", "gltf", "bin", "obj", "mtl", "tmj", "tsj",
    "json", "txt", "csv", "wgsl", "ffmap",
];

/// The program's entry file (set by the command line before building).
pub fn set_entry(p: &Path) {
    *ENTRY.lock().unwrap() = Some(p.to_path_buf());
}

fn entry_dir() -> Option<PathBuf> {
    let e = ENTRY.lock().unwrap().clone()?;
    let d = e.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    Some(if d.as_os_str().is_empty() { PathBuf::from(".") } else { d })
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<_> = rd.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for e in items {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let p = e.path();
        if p.is_dir() {
            walk(&p, &r, out);
        } else {
            out.push(r);
        }
    }
}

/// Asset paths (relative to the entry file's directory, '/'-separated) of a program.
pub fn list(entry_src: &str) -> Vec<String> {
    let Some(dir) = entry_dir() else { return Vec::new() };
    let mut out = Vec::new();
    if dir.join("assets").is_dir() {
        walk(&dir.join("assets"), "assets", &mut out);
    }
    // string literals naming files
    let b = entry_src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' && b[j] != b'\n' && b[j] != b'{' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j < b.len() && b[j] == b'"' {
                let lit = &entry_src[i + 1..j];
                let ext = lit.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                // (what `embed("...")` names is in the program already)
                let embedded = entry_src[..i].trim_end().strip_suffix('(').is_some_and(|s| s.trim_end().ends_with("embed"));
                if !embedded && lit.contains('.') && EXTS.contains(&ext.as_str()) && !lit.starts_with('/') && !lit.contains("..") {
                    let norm = lit.trim_start_matches("./").to_string();
                    if dir.join(&norm).is_file() && !out.contains(&norm) {
                        out.push(norm);
                    }
                }
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

/// wasm builds: copy the assets next to the output (keeping their relative paths).
pub fn collect_and_copy(entry_src: &str, out_dir: &Path) -> Result<Vec<String>, String> {
    let Some(dir) = entry_dir() else { return Ok(Vec::new()) };
    let files = list(entry_src);
    let same = std::fs::canonicalize(&dir).ok() == std::fs::canonicalize(if out_dir.as_os_str().is_empty() { Path::new(".") } else { out_dir }).ok();
    if !same {
        for f in &files {
            let to = out_dir.join(f);
            if let Some(p) = to.parent() {
                std::fs::create_dir_all(p).map_err(|e| format!("cannot create {}: {e}", p.display()))?;
            }
            std::fs::copy(dir.join(f), &to).map_err(|e| format!("cannot copy asset {f}: {e}"))?;
        }
    }
    Ok(files)
}

/// `bundle`: append the program's assets to `out` (a .ffb bundle or a native executable).
/// Returns the number of files packed.
pub fn append_pack(entry_src: &str, out: &Path) -> Result<usize, String> {
    let Some(dir) = entry_dir() else { return Ok(0) };
    let files = list(entry_src);
    if files.is_empty() {
        return Ok(0);
    }
    let mut data: Vec<(String, Vec<u8>)> = Vec::new();
    for f in &files {
        data.push((f.clone(), std::fs::read(dir.join(f)).map_err(|e| format!("cannot read asset {f}: {e}"))?));
    }
    let mut host = std::fs::read(out).map_err(|e| e.to_string())?;
    let pack = firefly_rt::assets::make_pack(&data, host.len() as u64);
    host.extend(pack);
    std::fs::write(out, host).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok(files.len())
}
