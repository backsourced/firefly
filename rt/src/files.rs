//! Files and folders for `std/files.ffx`: information, changes, and open files that are read
//! and written piece by piece. Failures leave their message in `last_error`.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::allow;
use crate::sys::{describe, set_err};
use crate::text::{bytes, mk_str, mk_string, text};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{Error, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

fn ok(r: std::io::Result<()>) -> i64 {
    if let Err(e) = &r {
        set_err(describe(e));
    }
    r.is_ok() as i64
}

fn strings(items: impl Iterator<Item = String>) -> i64 {
    let l = firefly_list_new(1);
    for it in items {
        let s = mk_string(&it);
        firefly_list_push(l, s);
    }
    l
}

fn path_text(p: &Path) -> String {
    let s = p.to_string_lossy();
    // the form Windows uses for a canonical path is not accepted everywhere
    match s.strip_prefix(r"\\?\") {
        Some(r) if !r.starts_with("UNC") => r.to_string(),
        _ => s.into_owned(),
    }
}

fn millis(t: std::io::Result<SystemTime>) -> i64 {
    match t {
        Ok(t) => t.duration_since(UNIX_EPOCH).map_or_else(|e| -(e.duration().as_millis() as i64), |d| d.as_millis() as i64),
        Err(_) => 0,
    }
}

fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

fn mode(m: &Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (m.permissions().mode() & 0o7777) as i64
    }
    #[cfg(not(unix))]
    {
        if m.permissions().readonly() {
            0o444
        } else {
            0o666
        }
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    // copying a folder into itself would never end
    let (a, b) = (fs::canonicalize(from)?, fs::canonicalize(to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")))?);
    if b.starts_with(&a) {
        return Err(Error::other("cannot copy a folder into itself"));
    }
    copy_tree(from, to)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(allow::write(to)?)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let t = e.file_type()?;
        if t.is_dir() {
            copy_tree(&src, &dst)?;
        } else if t.is_symlink() {
            allow::link()?;
            link(&fs::read_link(&src)?, &dst)?;
        } else {
            // (`to` may have been there already, with links of its own)
            fs::copy(&src, allow::write(&dst)?)?;
        }
    }
    Ok(())
}

fn link(target: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
    #[cfg(windows)]
    {
        let full = at.parent().map_or_else(|| target.to_path_buf(), |p| p.join(target));
        if full.is_dir() {
            std::os::windows::fs::symlink_dir(target, at)
        } else {
            std::os::windows::fs::symlink_file(target, at)
        }
    }
}

/// Move, also to another disk.
fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            if from.is_dir() && !is_link(from) {
                copy_dir(from, to)?;
                fs::remove_dir_all(from)
            } else {
                fs::copy(from, to)?;
                fs::remove_file(from)
            }
        }
        r => r,
    }
}

/// Write so that a reader, or the next start after a crash, sees the old or the new content,
/// never a part.
fn replace_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()); // keep links
    let name = path.file_name().ok_or_else(|| Error::other("not a file name"))?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}", unique()));
    let r = (|| {
        // as open to others as the old file, from the start: it may hold passwords
        let old = fs::metadata(path).ok().map(|m| m.permissions());
        let mut how = fs::OpenOptions::new();
        how.write(true).create_new(true);
        #[cfg(unix)]
        if old.is_some() {
            std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
        }
        let mut f = how.open(&tmp)?;
        if let Some(p) = old {
            let _ = f.set_permissions(p);
        }
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

fn unique() -> String {
    use std::hash::{BuildHasher, Hasher};
    let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{n:016x}")
}

// ------------------------------------------------------------------ open files

const BUF: usize = 64 << 10;

struct Open {
    f: File,
    /// Bytes read ahead (`at` of them are used), or bytes still to be written.
    buf: Vec<u8>,
    at: usize,
    writing: bool,
    append: bool,
}

impl Open {
    fn flush(&mut self) -> std::io::Result<()> {
        if self.writing && !self.buf.is_empty() {
            let r = self.f.write_all(&self.buf);
            self.buf.clear();
            return r;
        }
        Ok(())
    }
    /// Get ready to read: what was written goes out first.
    fn reading(&mut self) -> std::io::Result<()> {
        if self.writing {
            self.flush()?;
            self.writing = false;
            self.at = 0;
        }
        Ok(())
    }
    /// Forget what was read ahead; the file is then where the program thinks it is.
    fn settle(&mut self) -> std::io::Result<()> {
        self.flush()?;
        if !self.writing && self.at < self.buf.len() {
            self.f.seek(SeekFrom::Current(-((self.buf.len() - self.at) as i64)))?;
        }
        self.buf.clear();
        self.at = 0;
        Ok(())
    }
    /// Read more; false at the end of the file.
    fn fill(&mut self) -> std::io::Result<bool> {
        self.buf.drain(..self.at);
        self.at = 0;
        let had = self.buf.len();
        self.buf.resize(had + BUF, 0);
        let n = loop {
            match self.f.read(&mut self.buf[had..]) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                r => break r,
            }
        };
        self.buf.truncate(had + *n.as_ref().unwrap_or(&0));
        Ok(n? > 0)
    }
    /// Up to `max` bytes, fewer only at the end of the file.
    fn read(&mut self, max: usize) -> std::io::Result<Vec<u8>> {
        self.reading()?;
        let mut out = Vec::with_capacity(max.min(1 << 20));
        while out.len() < max {
            if self.at == self.buf.len() && !self.fill()? {
                break;
            }
            let n = (self.buf.len() - self.at).min(max - out.len());
            out.extend_from_slice(&self.buf[self.at..self.at + n]);
            self.at += n;
        }
        Ok(out)
    }
    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        if !self.writing {
            self.settle()?;
            if self.append {
                self.f.seek(SeekFrom::End(0))?;
            }
            self.writing = true;
        }
        if data.len() >= BUF {
            self.flush()?;
            return self.f.write_all(data);
        }
        self.buf.extend_from_slice(data);
        if self.buf.len() >= BUF {
            self.flush()?;
        }
        Ok(())
    }
}

type Files = BTreeMap<i64, Arc<Mutex<Open>>>;
static FILES: Mutex<(i64, Files)> = Mutex::new((1, BTreeMap::new()));

fn with<R>(h: i64, f: impl FnOnce(&mut Open) -> std::io::Result<R>) -> Option<R> {
    let o = FILES.lock().unwrap_or_else(|e| e.into_inner()).1.get(&h).cloned();
    let Some(o) = o else {
        set_err("the file is closed".into());
        return None;
    };
    let mut o = o.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut o).map_err(|e| set_err(describe(&e))).ok()
}

/// Write what files left open still hold (the program ends).
pub(crate) fn flush_all() {
    let all: Vec<_> = FILES.lock().unwrap_or_else(|e| e.into_inner()).1.values().cloned().collect();
    for f in all {
        if let Ok(mut f) = f.try_lock() {
            let _ = f.flush();
        }
    }
}

crate::rt_functions! { table_files;
    // 0 create folder, 1 delete file, 2 delete folder (empty), 3 delete with contents,
    // 4 move, 5 copy file, 6 copy folder, 7 change the current folder, 8 link `b` -> `a`,
    // 9 replace the content of `a` by `b` in one step
    fn firefly_fs_change(op: i64, a: i64, b: i64) -> i64 {
        let from = PathBuf::from(&*text(a));
        // deleting, moving and linking concern a link itself, the others what it leads to
        let from = match match op {
            0 | 9 => allow::write(&from),
            1..=3 => allow::entry(&from, false, true),
            4 => allow::entry(&from, true, true),
            8 => allow::link().map(|()| from),
            _ => allow::read(&from),
        } {
            Ok(p) => p,
            Err(e) => return ok(Err(e)),
        };
        let to = || match op {
            4 | 8 => allow::entry(&*text(b), false, true),
            _ => allow::write(&*text(b)),
        };
        ok(match op {
            0 => fs::create_dir_all(&from),
            1 => fs::remove_file(&from),
            2 => fs::remove_dir(&from),
            3 => {
                if is_link(&from) || from.is_file() {
                    fs::remove_file(&from)
                } else {
                    fs::remove_dir_all(&from)
                }
            }
            4 => to().and_then(|to| move_path(&from, &to)),
            5 => to().and_then(|to| {
                match (fs::canonicalize(&from), fs::canonicalize(&to)) {
                    // (copying a file onto itself would empty it)
                    (Ok(x), Ok(y)) if x == y => Ok(()),
                    _ if from.is_dir() => Err(ErrorKind::IsADirectory.into()),
                    _ => fs::copy(&from, &to).map(|_| ()),
                }
            }),
            6 => to().and_then(|to| copy_dir(&from, &to)),
            7 => std::env::set_current_dir(&from),
            8 => to().and_then(|to| link(&from, &to)),
            _ => replace_file(&from, bytes(b)),
        })
    }
    // 0 current folder, 1 home folder, 2 folder for temporary files, 3 new temporary folder,
    // 4 absolute path of `p` without links, 5 target of the link `p`; null on failure
    fn firefly_fs_path(what: i64, p: i64) -> i64 {
        let r = match what {
            0 => std::env::current_dir(),
            1 => std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .filter(|h| !h.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| Error::other("there is no home folder")),
            2 => Ok(std::env::temp_dir()),
            3 => {
                let d = std::env::temp_dir().join(format!("{}{}", text(p), unique()));
                #[allow(unused_mut)]
                let mut make = fs::DirBuilder::new();
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700); // (others can look into /tmp)
                allow::write(&d).and_then(|d| make.create(&d).map(|_| d))
            }
            4 => allow::read(&*text(p)).and_then(fs::canonicalize),
            6 => std::env::current_exe(),
            _ => allow::entry(&*text(p), true, false).and_then(fs::read_link),
        };
        match r {
            Ok(p) => mk_string(&path_text(&p)),
            Err(e) => {
                set_err(describe(&e));
                0
            }
        }
    }
    // names in a folder, sorted; null on failure
    fn firefly_fs_list(p: i64) -> i64 {
        let r = allow::read(&*text(p)).and_then(fs::read_dir).and_then(|d| d.map(|e| Ok(e?.file_name().to_string_lossy().into_owned())).collect::<std::io::Result<Vec<_>>>());
        match r {
            Ok(mut v) => {
                v.sort();
                strings(v.into_iter())
            }
            Err(e) => {
                set_err(describe(&e));
                0
            }
        }
    }
    // [kind (1 file, 2 folder, 3 other), is a link, size, modified, created, read (ms), mode];
    // null when there is nothing at `p`
    fn firefly_fs_info(p: i64) -> i64 {
        let p = PathBuf::from(&*text(p));
        // (a link that leads nowhere is described itself)
        match allow::read(&p).and_then(|_| fs::metadata(&p).or_else(|e| fs::symlink_metadata(&p).map_err(|_| e))) {
            Ok(m) => {
                let l = firefly_list_new(0);
                let kind = if m.is_file() { 1 } else if m.is_dir() { 2 } else { 3 };
                for v in [kind, is_link(&p) as i64, m.len() as i64, millis(m.modified()), millis(m.created()), millis(m.accessed()), mode(&m)] {
                    firefly_list_push(l, v);
                }
                l
            }
            Err(e) => {
                set_err(describe(&e));
                0
            }
        }
    }
    fn firefly_fs_set_mode(p: i64, mode: i64) -> i64 {
        let p = match allow::write(&*text(p)) {
            Ok(p) => p,
            Err(e) => return ok(Err(e)),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ok(fs::set_permissions(&p, fs::Permissions::from_mode(mode as u32 & 0o7777)))
        }
        #[cfg(not(unix))]
        ok(fs::metadata(&p).and_then(|m| {
            let mut q = m.permissions();
            q.set_readonly(mode & 0o200 == 0);
            fs::set_permissions(&p, q)
        }))
    }
    // how: 0 read, 1 write (empties the file), 2 append, 3 read and write, 4 a new file only.
    // Returns a handle, or 0.
    fn firefly_file_open(p: i64, how: i64) -> i64 {
        // (appending needs no more than writing; reading back then does)
        let back = how != 2 || allow::readable(Path::new(&*text(p)));
        let at = match how {
            0 => allow::read(&*text(p)),
            3 => allow::read_write(&*text(p)),
            _ => allow::write(&*text(p)),
        };
        let at = match at {
            Ok(at) => at,
            Err(e) => {
                set_err(describe(&e));
                return 0;
            }
        };
        let mut o = fs::OpenOptions::new();
        match how {
            0 => o.read(true),
            1 => o.write(true).create(true).truncate(true),
            2 => o.read(back).append(true).create(true),
            3 => o.read(true).write(true).create(true).truncate(false),
            _ => o.read(true).write(true).create_new(true),
        };
        #[cfg_attr(windows, allow(unused_mut))]
        let mut f = o.open(&at);
        #[cfg(unix)]
        if f.as_ref().is_err_and(|e| e.raw_os_error() == Some(libc::EMFILE)) {
            // perhaps files are open that the program has lost
            crate::gc::collect_now();
            crate::gc::close_lost();
            f = o.open(&at);
        }
        let r = f.and_then(|f| {
            // (reading a folder would only fail later)
            if f.metadata()?.is_dir() {
                return Err(ErrorKind::IsADirectory.into());
            }
            Ok(f)
        });
        match r {
            Ok(f) => {
                let mut t = FILES.lock().unwrap_or_else(|e| e.into_inner());
                let h = t.0;
                t.0 += 1;
                t.1.insert(h, Arc::new(Mutex::new(Open { f, buf: Vec::new(), at: 0, writing: false, append: how == 2 })));
                h
            }
            Err(e) => {
                set_err(crate::sys::describe_at(&text(p), &e));
                0
            }
        }
    }
    // up to `max` bytes, "" at the end; null on failure
    fn firefly_file_read(h: i64, max: i64) -> i64 {
        with(h, |f| f.read(max.max(0) as usize)).map_or(0, |v| mk_str(&v))
    }
    // the next line without its end; null at the end of the file (last_error is then "") or on
    // failure
    fn firefly_file_read_line(h: i64) -> i64 {
        with(h, |f| {
            f.reading()?;
            let mut seen = 0;
            loop {
                let rest = &f.buf[f.at..];
                if let Some(p) = memchr::memchr(b'\n', &rest[seen..]) {
                    let line = &rest[..seen + p];
                    let s = mk_str(line.strip_suffix(b"\r").unwrap_or(line));
                    f.at += seen + p + 1;
                    return Ok(s);
                }
                seen = rest.len();
                if !f.fill()? {
                    if f.at == f.buf.len() {
                        set_err(String::new());
                        return Ok(0);
                    }
                    let s = mk_str(&f.buf[f.at..]);
                    f.at = f.buf.len();
                    return Ok(s);
                }
            }
        })
        .unwrap_or(0)
    }
    fn firefly_file_write(h: i64, data: i64) -> i64 {
        with(h, |f| f.write(bytes(data))).is_some() as i64
    }
    // to_disk: wait until the data is on the disk
    fn firefly_file_flush(h: i64, to_disk: i64) -> i64 {
        with(h, |f| {
            f.flush()?;
            if to_disk != 0 {
                f.f.sync_all()?;
            }
            Ok(())
        })
        .is_some() as i64
    }
    // from: 0 start, 1 here, 2 end. Returns the new position, or -1.
    fn firefly_file_seek(h: i64, offset: i64, from: i64) -> i64 {
        with(h, |f| {
            f.settle()?;
            if from == 0 && offset < 0 {
                return Err(Error::other("a position cannot be negative"));
            }
            f.f.seek(match from {
                0 => SeekFrom::Start(offset as u64),
                1 => SeekFrom::Current(offset),
                _ => SeekFrom::End(offset),
            })
        })
        .map_or(-1, |p| p as i64)
    }
    fn firefly_file_size(h: i64) -> i64 {
        with(h, |f| {
            f.flush()?;
            f.f.metadata()
        })
        .map_or(-1, |m| m.len() as i64)
    }
    fn firefly_file_resize(h: i64, size: i64) -> i64 {
        with(h, |f| {
            f.settle()?;
            f.f.set_len(size.max(0) as u64)
        })
        .is_some() as i64
    }
    // Closing twice is fine. 0 when the last data could not be written.
    fn firefly_file_close(h: i64) -> i64 {
        if !FILES.lock().unwrap_or_else(|e| e.into_inner()).1.contains_key(&h) {
            return 1;
        }
        let r = with(h, |f| f.flush());
        FILES.lock().unwrap_or_else(|e| e.into_inner()).1.remove(&h);
        r.is_some() as i64
    }
}
