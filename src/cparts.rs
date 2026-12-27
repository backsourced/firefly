//! The C translation of a program, as one file or as several that are compiled side by side.
//!
//! An optimising C compiler works through one file on one processor, and has to start over when a
//! single function changed. So a large program is split: the functions of a few source files go
//! into a part, and the object file of every part is kept (see `build`). A part names
//! only what it uses, so it stays the same, and need not be compiled again, when something else
//! changes. Small functions of other parts come along as `gnu_inline` copies, which the compiler may
//! put in the place of a call, but which leave no code of their own.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// A function: `text` starts with its header, without `static` or the like.
pub struct Func {
    pub name: String,
    pub sig: String,
    /// `#line` directive, or nothing
    pub line: String,
    pub text: String,
    /// number of its source file
    pub file: usize,
}

/// A global variable or table: `ty name = init;` (`init` may be empty).
pub struct Data {
    pub name: String,
    /// type, name and `[]`
    pub decl: String,
    pub init: String,
}

#[derive(Default)]
pub struct Unit {
    /// types, helpers and the functions of the runtime
    pub head: String,
    /// declarations of C functions, by name
    pub externs: Vec<(String, String)>,
    pub data: Vec<Data>,
    /// text literals, by name
    pub texts: Vec<(String, String)>,
    pub funcs: Vec<Func>,
}

/// The function the runtime calls: the only one that is visible in the single file.
pub const MAIN: &str = "firefly_user_main";

/// Programs with less C than this stay in one piece (a second or two of compiling).
const WORTH_IT: usize = 600 << 10;
/// About how much C goes into a part, not counting the copies.
const PART: usize = 250 << 10;
/// Functions of other parts up to this size come along for inlining.
const SMALL: usize = 3000;

impl Unit {
    pub fn whole(&self) -> String {
        let mut s = self.head.clone();
        for (_, x) in &self.externs {
            s.push_str(x);
        }
        let st = |f: &Func| if f.name == MAIN { "" } else { "static " };
        for f in &self.funcs {
            let _ = writeln!(s, "{}{};", st(f), f.sig);
        }
        s.push('\n');
        for d in &self.data {
            let _ = writeln!(s, "static {}{}{};", d.decl, if d.init.is_empty() { "" } else { " = " }, d.init);
        }
        for (_, t) in &self.texts {
            s.push_str(t);
        }
        s.push('\n');
        for f in &self.funcs {
            s.push_str(&f.line);
            s.push_str(st(f));
            s.push_str(&f.text);
        }
        s
    }

    /// The program as several files, or `None` if it is too small for that to help.
    pub fn parts(&self) -> Option<Vec<String>> {
        let forced: Option<usize> = std::env::var("FIREFLY_C_PART_SIZE").ok().and_then(|v| v.parse().ok());
        let total: usize = self.funcs.iter().map(|f| f.text.len()).sum();
        if forced.is_none() && total < WORTH_IT {
            return None;
        }
        Some(self.split(forced.unwrap_or(PART)))
    }

    /// Which functions go together: whole source files, as long as they are not too large. The cut
    /// depends on names and sizes only, so a change in one file rarely moves others.
    fn groups(&self, size: usize) -> Vec<Vec<usize>> {
        let mut files: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
        for (i, f) in self.funcs.iter().enumerate() {
            files.entry(f.file).or_default().push(i);
        }
        let mut out: Vec<Vec<usize>> = Vec::new();
        let (mut open, mut filled) = (Vec::new(), 0);
        for fs in files.into_values() {
            let bytes: usize = fs.iter().map(|&i| self.funcs[i].text.len()).sum();
            if bytes > size * 2 {
                // by name, so that a new function doesn't move all others to another part
                let n = bytes.div_ceil(size).next_power_of_two();
                let mut cut = vec![Vec::new(); n];
                for i in fs {
                    cut[hash(&self.funcs[i].name) as usize % n].push(i);
                }
                out.extend(cut);
                continue;
            }
            open.extend(fs);
            filled += bytes;
            if filled >= size {
                out.push(std::mem::take(&mut open));
                filled = 0;
            }
        }
        out.push(open);
        out.retain(|g| !g.is_empty());
        out
    }

    fn split(&self, size: usize) -> Vec<String> {
        #[derive(Clone, Copy)]
        enum What {
            Func(usize),
            Data(usize),
            Text(usize),
            Extern(usize),
        }
        let mut names: HashMap<&str, What> = HashMap::new();
        names.extend(self.externs.iter().enumerate().map(|(i, x)| (x.0.as_str(), What::Extern(i))));
        names.extend(self.data.iter().enumerate().map(|(i, x)| (x.name.as_str(), What::Data(i))));
        names.extend(self.texts.iter().enumerate().map(|(i, x)| (x.0.as_str(), What::Text(i))));
        names.extend(self.funcs.iter().enumerate().map(|(i, x)| (x.name.as_str(), What::Func(i))));
        let uses = |text: &str| -> Vec<What> { words(text).filter_map(|w| names.get(w).copied()).collect() };
        let func_uses: Vec<Vec<What>> = self.funcs.iter().map(|f| uses(&f.text)).collect();

        let hidden = "#ifdef _WIN32\n#define FF_HIDDEN\n#else\n#define FF_HIDDEN __attribute__((visibility(\"hidden\")))\n#endif\n#define FF_COPY extern inline __attribute__((gnu_inline))\n";
        let mut out = Vec::new();
        for (n, group) in self.groups(size).iter().enumerate() {
            let own: HashSet<usize> = group.iter().copied().collect();
            // small functions called from here, and what those call, while there is room
            let mut copies: Vec<usize> = Vec::new();
            let mut seen = own.clone();
            let mut room = group.iter().map(|&i| self.funcs[i].text.len()).sum::<usize>() / 2 + SMALL;
            let mut next: VecDeque<usize> = group.iter().copied().collect();
            while let Some(i) = next.pop_front() {
                for u in &func_uses[i] {
                    let What::Func(f) = *u else { continue };
                    let len = self.funcs[f].text.len();
                    if len <= SMALL && len <= room && seen.insert(f) {
                        room -= len;
                        copies.push(f);
                        next.push_back(f);
                    }
                }
            }
            copies.sort();
            // what the text of this part mentions, in the order of the program
            let mut used: [std::collections::BTreeSet<usize>; 4] = Default::default();
            let mut note = |w: &What| {
                let (kind, i) = match *w {
                    What::Func(i) => (0, i),
                    What::Data(i) => (1, i),
                    What::Text(i) => (2, i),
                    What::Extern(i) => (3, i),
                };
                used[kind].insert(i);
            };
            for i in group.iter().chain(&copies) {
                note(&What::Func(*i));
                func_uses[*i].iter().for_each(&mut note);
            }
            if n == 0 {
                // the first part also holds all global variables and tables
                for (i, d) in self.data.iter().enumerate() {
                    note(&What::Data(i));
                    uses(&d.init).iter().for_each(&mut note);
                }
            }
            let [funcs, data, texts, externs] = used;
            let mut s = self.head.clone();
            s.push_str(hidden);
            externs.iter().for_each(|&i| s.push_str(&self.externs[i].1));
            for &i in &funcs {
                let _ = writeln!(s, "FF_HIDDEN {};", self.funcs[i].sig);
            }
            for &i in &data {
                let _ = writeln!(s, "extern FF_HIDDEN {};", self.data[i].decl);
            }
            if n == 0 {
                for d in &self.data {
                    let _ = writeln!(s, "{}{}{};", d.decl, if d.init.is_empty() { "" } else { " = " }, d.init);
                }
            }
            texts.iter().for_each(|&i| s.push_str(&self.texts[i].1));
            for (is_copy, i) in copies.iter().map(|i| (true, i)).chain(group.iter().map(|i| (false, i))) {
                let f = &self.funcs[*i];
                s.push_str(&f.line);
                s.push_str(if is_copy { "FF_COPY " } else { "" });
                s.push_str(&f.text);
            }
            out.push(s);
        }
        out
    }
}

/// The names in a piece of C (and the words in its texts, which do no harm).
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| w.starts_with('f'))
}

/// FNV-1a: the same on every machine and in every version.
pub fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Compiles the parts, as many at a time as there are processors, and returns the object files.
/// Those that did not change since an earlier build come from `cache`.
pub fn build(cc: &str, flags: &[String], parts: &[String], tmp: &Path, cache: Option<&Path>) -> Option<Vec<PathBuf>> {
    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    let key_of = |c: &str| crate::bundle::sha256(format!("{cc}\n{flags:?}\n{}\n{c}", env!("CARGO_PKG_VERSION")).as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect::<String>();
    let one = |n: usize| -> Option<PathBuf> {
        let kept = cache.map(|d| d.join(format!("{}.o", key_of(&parts[n]))));
        if let Some(o) = kept.as_ref().filter(|o| o.is_file()) {
            // (a copy: another build may clear the cache meanwhile)
            let here = tmp.join(format!("part{n}.o"));
            if std::fs::copy(o, &here).is_ok() {
                let _ = crate::cgen::filetime_touch(o);
                return Some(here);
            }
        }
        let (c, o) = (tmp.join(format!("part{n}.c")), tmp.join(format!("part{n}.o")));
        std::fs::write(&c, &parts[n]).ok()?;
        // (errors show when the program is compiled in one piece after this)
        let r = Command::new(cc).args(flags).args(crate::debuginfo::portable_flags(tmp)).arg("-c").arg(&c).arg("-o").arg(&o).output().ok()?;
        if !r.status.success() {
            if std::env::var_os("FIREFLY_KEEP_C").is_some() {
                eprintln!("{}", String::from_utf8_lossy(&r.stderr));
            }
            return None;
        }
        if let (Some(kept), Some(d)) = (kept, cache) {
            let t = kept.with_extension(format!("tmp{}", std::process::id()));
            if std::fs::create_dir_all(d).is_ok() && std::fs::copy(&o, &t).is_ok() {
                let _ = std::fs::rename(&t, &kept);
            }
        }
        Some(o)
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(parts.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let n = next.fetch_add(1, Relaxed);
                if n >= parts.len() || failed.load(Relaxed) != 0 {
                    return;
                }
                if one(n).is_none() {
                    failed.store(1, Relaxed);
                }
            });
        }
    });
    (failed.load(Relaxed) == 0).then(|| (0..parts.len()).map(|n| tmp.join(format!("part{n}.o"))).collect())
}
