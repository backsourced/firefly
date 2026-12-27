//! `embed("logo.png")`: the contents of a file, read while compiling, as a text in the program.
//! The driver reads the files a source names (`collect`), because only it knows where a source
//! came from: the disk, the editor or a bundle. The checker asks for them (`find`), and a bundle
//! takes along the ones that were asked for (`used`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// More than this belongs next to the program and not into it.
const LARGEST: u64 = 256 << 20;

struct File {
    /// where a bundle keeps it: the source's folder and the path, joined
    key: String,
    data: Result<Rc<Vec<u8>>, String>,
    used: bool,
}

thread_local! {
    /// by the number of the source file and the path written there
    static FILES: RefCell<HashMap<(u32, String), File>> = RefCell::new(HashMap::new());
}

pub fn clear() {
    FILES.with(|f| f.borrow_mut().clear());
}

/// Read what the source text `src`, file number `file`, embeds. Whether a call in it is really
/// one, and not in a comment or to a function of the program's own, turns out later: until then
/// a file that can't be read is no error.
pub fn collect(src: &str, file: u32, dir: &str, fs: &dyn crate::driver::Source) {
    for (at, _) in src.match_indices("embed") {
        let rest = src[at + 5..].trim_start().strip_prefix('(').map(|r| r.trim_start());
        let Some(path) = rest.and_then(|r| r.strip_prefix('"')).and_then(|r| r.split_once('"')).map(|x| x.0) else { continue };
        let id = (file, path.to_string());
        if FILES.with(|f| f.borrow().contains_key(&id)) {
            continue;
        }
        let data = plain(path).and_then(|_| fs.embed(dir, path)).map(Rc::new);
        let key = crate::driver::lexical_join(dir, path);
        FILES.with(|f| f.borrow_mut().insert(id, File { key, data, used: false }));
    }
}

/// The same path has to work on every system and from a bundle.
fn plain(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("the path is empty".into());
    }
    if path.contains(['\\', '\n', '{']) {
        return Err("write the path as a plain text, with `/` between folders".into());
    }
    if path.starts_with('/') || path.contains(':') {
        return Err("the path must be relative to the folder of this source file".into());
    }
    Ok(())
}

/// The file `path` that source file number `file` embeds.
pub fn find(file: u32, path: &str) -> Result<Rc<Vec<u8>>, String> {
    FILES.with(|f| match f.borrow_mut().get_mut(&(file, path.to_string())) {
        Some(e) => {
            e.used = true;
            e.data.clone()
        }
        None => Err(plain(path).err().unwrap_or_else(|| "it was not read before the program was checked".into())),
    })
}

/// What the program just checked embeds, under the names a bundle keeps it by.
pub fn used() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = FILES.with(|f| {
        let f = f.borrow();
        f.values().filter(|e| e.used).filter_map(|e| Some((e.key.clone(), e.data.as_ref().ok()?.to_vec()))).collect()
    });
    v.sort();
    v.dedup();
    v
}

/// Read `path` for a source file in folder `dir`. It must be in the same project or package (or,
/// without a `firefly.toml`, in the source's own folder): compiling somebody's package must not
/// copy other files of this computer into the program.
pub fn from_disk(dir: &str, path: &str) -> Result<Vec<u8>, String> {
    let dir = Path::new(if dir.is_empty() { "." } else { dir });
    let show = |e: std::io::Error| firefly_rt::sys::describe(&e);
    let full = dir.join(path).canonicalize().map_err(show)?;
    let project = crate::project::find_project(dir).map(|p| p.0);
    let root = project.as_deref().unwrap_or(dir).canonicalize().map_err(show)?;
    if !full.starts_with(&root) {
        let of = if project.is_some() { "project" } else { "folder of this source file (or make a project with a `firefly.toml` around both)" };
        return Err(format!("the file must be inside the {of}"));
    }
    let m = std::fs::metadata(&full).map_err(show)?;
    if !m.is_file() {
        return Err("it is not a file".into());
    }
    if m.len() > LARGEST {
        return Err(format!("it has {} MB, and at most {} can be embedded", m.len() >> 20, LARGEST >> 20));
    }
    // (a program that runs with limits must not get at a file this way either)
    firefly_rt::allow::read(&full).and_then(std::fs::read).map_err(show)
}

/// The text the checker puts into the program for `data`, and whether each character of it
/// stands for one byte (texts in the compiler are always proper UTF-8, a file need not be).
pub fn as_text(data: &[u8]) -> (String, bool) {
    match std::str::from_utf8(data) {
        Ok(s) => (s.to_string(), false),
        Err(_) => (data.iter().map(|&b| b as char).collect(), true),
    }
}
