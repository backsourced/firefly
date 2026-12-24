//! Front-end driver: finds, reads and parses source files (from disk or from a bundle),
//! type-checks them, and runs the back ends.

use crate::{ast, check, codegen, error, hir, lexer, macros, modules, parser};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

macro_rules! std_parts {
    ($($name:literal)*) => {
        /// The standard library: every file in `src/std/` in one text (file 1 of every program).
        pub const PRELUDE: &str = concat!($(include_str!(concat!("std/", $name, ".ffx")), "\n"),*);
        /// The files it is made of: name and text.
        const PARTS: &[(&str, &str)] = &[$(($name, include_str!(concat!("std/", $name, ".ffx")))),*];
    };
}
// Add new library files to this list. A program loads only the parts whose names it uses (see
// stdlib.rs); the first two always.
std_parts! {
    "core" "exceptions" "autodiff" "ui" "json" "db" "http" "html"
    "serde" "web" "math3d" "websocket" "auth" "gfx" "game" "assets"
    "audio" "physics2d" "physics3d" "model" "gc" "regex" "compress" "time"
    "csv" "cli" "style" "app" "components" "files" "process" "net" "collections" "numbers" "toml" "yaml" "xml" "testing"
}
/// The native runtime library, gzip-packed by build.rs. A `static`, not a `const`: rustc copies
/// a `const` into every place that uses it.
static RT_LIB: &[u8] = include_bytes!(env!("FIREFLY_RT_LIB"));

/// Unpack the native runtime library into folder `dir`, for the linker, and return its path. On
/// Windows, the import libraries it needs come with it (see build.rs).
pub fn write_rt_lib(dir: &Path) -> Result<PathBuf, String> {
    use std::io::{BufRead, Read};
    let fail = |p: &Path, e: std::io::Error| format!("cannot write the Firefly runtime library to '{}': {e}", p.display());
    let mut input = std::io::BufReader::with_capacity(1 << 16, flate2::read::GzDecoder::new(RT_LIB));
    let mut first = None;
    loop {
        // each file: a line with its name and size, then its contents
        let mut line = String::new();
        input.read_line(&mut line).map_err(|e| fail(dir, e))?;
        let Some((name, size)) = line.trim_end().rsplit_once(' ') else { break };
        let path = dir.join(name);
        let mut out = std::fs::File::create(&path).map_err(|e| fail(&path, e))?;
        std::io::copy(&mut input.by_ref().take(size.parse().unwrap_or(0)), &mut out).map_err(|e| fail(&path, e))?;
        first.get_or_insert(path);
    }
    first.ok_or_else(|| "this Firefly was built without its runtime library".to_string())
}

/// The runtime library ready for linking: unpacked once per Firefly into the user's cache
/// folder. On Linux it is also linked into one object file there without the parts nothing
/// uses, because the usual linkers need most of a build's time to read the whole library.
/// Without a cache folder it is unpacked into `tmp`.
pub fn rt_lib(tmp: &Path, cache: Option<PathBuf>, cc: &str) -> Result<PathBuf, String> {
    let Some(base) = cache else { return write_rt_lib(tmp) };
    let me = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok());
    let key = format!("{cc} {VERSION} {}", me.map(|m| format!("{}:{:?}", m.len(), m.modified().ok())).unwrap_or_default());
    let name: String = crate::bundle::sha256(key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let dir = base.join(&name);
    let ready = |dir: &Path| {
        let name = std::fs::read_to_string(dir.join("ready")).ok()?;
        Some(dir.join(name)).filter(|p| p.is_file())
    };
    if let Some(p) = ready(&dir) {
        return Ok(p);
    }
    let fresh = base.join(format!("{name}.tmp{}", std::process::id()));
    if std::fs::create_dir_all(&fresh).is_err() {
        return write_rt_lib(tmp);
    }
    let made = write_rt_lib(&fresh).and_then(|lib| {
        let lib = if cfg!(target_os = "linux") { prelink(&fresh, &lib, cc).unwrap_or(lib) } else { lib };
        let name = lib.file_name().unwrap_or_default().to_string_lossy().into_owned();
        std::fs::write(fresh.join("ready"), name).map_err(|e| e.to_string())
    });
    if made.is_err() {
        // for example a full disk
        let _ = std::fs::remove_dir_all(&fresh);
        return write_rt_lib(tmp);
    }
    if std::fs::rename(&fresh, &dir).is_err() {
        // another build was faster, or something unfinished is in the way
        if ready(&dir).is_none() {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::rename(&fresh, &dir);
        }
        let _ = std::fs::remove_dir_all(&fresh);
    }
    // libraries of other Firefly versions (or C compilers) that were not used for a week
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|d| d > week);
        if old && e.path() != dir {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    match ready(&dir) {
        Some(p) => Ok(p),
        None => write_rt_lib(tmp),
    }
}

/// The option that selects mold or lld, on Linux when one is installed.
pub fn fast_linker() -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    let has = |n: &str| std::env::split_paths(&path).any(|d| d.join(n).is_file());
    [("ld.mold", "-fuse-ld=mold"), ("ld.lld", "-fuse-ld=lld")].into_iter().find(|(n, _)| has(n)).map(|(_, f)| f)
}

/// Link the library's used parts into one object file. None: this linker can't.
fn prelink(dir: &Path, lib: &Path, cc: &str) -> Option<PathBuf> {
    // everything a program can refer to, from the list of symbols at the start of the library
    let mut f = std::fs::File::open(lib).ok()?;
    let mut head = [0u8; 72];
    std::io::Read::read_exact(&mut f, &mut head).ok()?;
    if &head[..8] != b"!<arch>\n" || !head[8..].starts_with(b"/ ") {
        return None;
    }
    let size: usize = std::str::from_utf8(&head[56..66]).ok()?.trim().parse().ok()?;
    let count = u32::from_be_bytes(head[68..72].try_into().ok()?) as usize;
    let mut rest = vec![0u8; size.checked_sub(4)?];
    std::io::Read::read_exact(&mut f, &mut rest).ok()?;
    let names = rest.get(count * 4..)?;
    let mut args = String::new();
    for n in names.split(|&b| b == 0) {
        if n == b"main" || n.starts_with(b"__cyg_profile_func_") || n.starts_with(b"firefly_") || n.starts_with(b"ff_") {
            args.push_str(&format!("-Wl,-u,{}\n", std::str::from_utf8(n).ok()?));
        }
    }
    let list = dir.join("symbols");
    std::fs::write(&list, args).ok()?;
    let out = dir.join("firefly_rt.o");
    let ok = Command::new(cc)
        .args(["-r", "-nostdlib", "-Wl,--gc-sections", "-Wl,--strip-debug", "-Wl,-e,main"])
        .arg(format!("@{}", list.display()))
        .arg(lib)
        .arg("-o")
        .arg(&out)
        .output()
        .is_ok_and(|o| o.status.success());
    let _ = std::fs::remove_file(&list);
    if !ok {
        let _ = std::fs::remove_file(&out);
        return None;
    }
    let _ = std::fs::remove_file(lib);
    Some(out)
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where source files come from.
pub trait Source {
    /// Resolve `import "imp"` written in a file located in directory `dir`.
    /// Returns the file's unique key (also its display name) and its text.
    /// `from`: the importing file, which is never what it asks for (tests/cart.ffx imports src/cart.ffx).
    fn resolve(&self, dir: &str, imp: &str, from: &str) -> Option<(String, String)>;
    fn parent(&self, key: &str) -> String;
    /// Source roots (keys of directories) a module's dotted name is taken relative to, after
    /// the entry file's directory: the project's `src/` and root, dependency directories.
    fn search_roots(&self) -> Vec<String> {
        Vec::new()
    }
    /// Packages (dependencies) importable by name: (name, directory key).
    fn packages(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Files on disk, with extra search directories (project `src/`, dependencies, `$FIREFLY_HOME/lib`).
pub struct DiskSource {
    pub search: Vec<PathBuf>,
}

fn with_ext(imp: &str) -> PathBuf {
    let mut p = PathBuf::from(imp);
    if p.extension().is_none() {
        p.set_extension("ffx");
    }
    p
}

impl Source for DiskSource {
    fn resolve(&self, dir: &str, imp: &str, from: &str) -> Option<(String, String)> {
        let rel = with_ext(imp);
        let mut cands = vec![Path::new(dir).join(&rel)];
        for s in &self.search {
            cands.push(s.join(&rel));
        }
        for c in cands {
            if let Some(canon) = c.canonicalize().ok().filter(|c| display_path(c) != from) {
                if let Ok(src) = std::fs::read_to_string(&canon) {
                    return Some((display_path(&canon), src));
                }
            }
        }
        // the source directories of the importing file's own project (a test runner or a
        // dependency may be loaded from outside it)
        for s in crate::project::search_dirs(Path::new(dir)) {
            if let Some(canon) = s.join(&rel).canonicalize().ok().filter(|c| display_path(c) != from) {
                if let Ok(src) = std::fs::read_to_string(&canon) {
                    return Some((display_path(&canon), src));
                }
            }
        }
        None
    }
    fn parent(&self, key: &str) -> String {
        Path::new(key).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }
    fn search_roots(&self) -> Vec<String> {
        self.search.iter().filter_map(|p| p.canonicalize().ok()).map(|p| display_path(&p)).collect()
    }
    fn packages(&self) -> Vec<(String, String)> {
        crate::project::packages_in(&self.search)
    }
}

/// Strip the `\\?\` prefix Windows adds to canonical paths and use `/` everywhere.
pub fn display_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if let Some(share) = s.strip_prefix("//?/UNC/") {
        return format!("//{share}");
    }
    s.strip_prefix("//?/").map(|x| x.to_string()).unwrap_or(s)
}

/// `canonicalize` without the `\\?\` prefix on Windows, which other programs and people trip over.
pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    let c = p.canonicalize()?;
    Ok(if cfg!(windows) { PathBuf::from(display_path(&c).replace('/', "\\")) } else { c })
}

#[cfg(test)]
mod path_tests {
    #[test]
    fn windows_paths_are_plain() {
        let show = |p: &str| super::display_path(std::path::Path::new(p));
        assert_eq!(show(r"\\?\C:\a b\c.ffx"), "C:/a b/c.ffx");
        assert_eq!(show(r"\\?\UNC\server\share\c.ffx"), "//server/share/c.ffx");
        assert_eq!(show("/home/a/c.ffx"), "/home/a/c.ffx");
    }
}

/// Files held in memory (a bundle). Keys are `/`-separated absolute-style paths.
pub struct MemSource {
    pub files: HashMap<String, String>,
    pub search: Vec<String>,
}

pub fn lexical_join(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if rel.starts_with('/') { vec![""] } else { dir.split('/').collect() };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

impl Source for MemSource {
    fn resolve(&self, dir: &str, imp: &str, from: &str) -> Option<(String, String)> {
        let rel = with_ext(imp).to_string_lossy().replace('\\', "/");
        let mut cands = vec![lexical_join(dir, &rel)];
        for s in self.search.iter().filter(|s| !s.contains('=')) {
            cands.push(lexical_join(s, &rel));
        }
        cands.into_iter().filter(|c| c != from).find_map(|c| self.files.get(&c).map(|s| (c.clone(), s.clone())))
    }
    fn parent(&self, key: &str) -> String {
        match key.rfind('/') {
            Some(i) => key[..i].to_string(),
            None => String::new(),
        }
    }
    // a bundle stores packages among its search entries as `name=dir`
    fn search_roots(&self) -> Vec<String> {
        self.search.iter().filter(|s| !s.contains('=')).cloned().collect()
    }
    fn packages(&self) -> Vec<(String, String)> {
        self.search.iter().filter_map(|s| s.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }
}

pub struct Loaded {
    pub program: ast::Program,
    pub sources: Vec<(String, String)>,
}

pub(crate) fn parse_file(src: &str, file: u32, units: &mut HashSet<String>) -> Result<ast::Program, Vec<error::FireflyError>> {
    let toks = macros::expand(lexer::lex(src, file).map_err(|e| vec![e])?).map_err(|e| vec![e])?;
    let mut p = parser::Parser::with_units(toks, units.clone());
    let prog = p.parse_program().map_err(|e| if p.errors.is_empty() { vec![e] } else { std::mem::take(&mut p.errors) })?;
    units.extend(p.unit_names().iter().cloned());
    Ok(prog)
}

/// Parse the whole standard library, the entry file and (recursively) its imports.
pub fn load(entry_key: &str, entry_src: String, fs: &dyn Source) -> Result<Loaded, String> {
    load_raw(entry_key, entry_src, fs, true).map_err(|(e, sources)| error::render_all(&sources, e))
}

/// Like `load`, but returns the structured error together with the source table (for tools).
///
/// `whole_std`: with the entire standard library, not only the parts the program seems to use.
/// Every file is a module (see modules.rs): the entry file and, transitively, the files it
/// imports are parsed separately and then linked, which resolves names across modules.
/// The parts of the standard library. `FIREFLY_DEV_STD=<repo>/src/std` reads them from disk
/// instead (for working on the library without rebuilding).
fn std_parts() -> std::borrow::Cow<'static, [(&'static str, &'static str)]> {
    let Ok(dir) = std::env::var("FIREFLY_DEV_STD") else { return PARTS.into() };
    let read = |name: &str| std::fs::read_to_string(Path::new(&dir).join(format!("{name}.ffx"))).ok();
    PARTS.iter().map(|(n, t)| (*n, read(n).map_or(*t, |t| &*t.leak()))).collect()
}

/// What becomes of the `test`, `bench`, `before` and `after` blocks of a program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blocks {
    /// they are no part of the program (`run`, `build`)
    Leave,
    /// check them too (`check`, the editor)
    Check,
    /// the program is the tests of the entry file (`firefly test`)
    Tests,
    /// the program is the benchmarks of the entry file (`firefly bench`)
    Benches,
}

static BLOCKS: std::sync::Mutex<Blocks> = std::sync::Mutex::new(Blocks::Leave);

pub fn set_blocks(b: Blocks) {
    *BLOCKS.lock().unwrap() = b;
}

/// A file whose own statements are not only there for its tests: `firefly test` keeps only its
/// variables. Files in a `tests` folder run as a whole.
fn is_program(key: &str) -> bool {
    !key.replace('\\', "/").split('/').rev().skip(1).any(|d| d == "tests" || d == "benches")
}

/// The functions that `firefly test` runs, also those written as `void test_name()`.
fn tests_of(items: &ast::Items) -> Vec<(ast::TestKind, String, String)> {
    let mut v: Vec<(u32, (ast::TestKind, String, String))> = items.tests.iter().map(|t| (t.func.line, (t.kind, t.name.clone(), t.func.name.clone()))).collect();
    for f in &items.fns {
        if f.name.starts_with("test_") && f.params.is_empty() && f.generics.is_empty() && f.body.is_some() {
            v.push((f.line, (ast::TestKind::Test, f.name.clone(), f.name.clone())));
        }
    }
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

/// The names of the tests and of the benchmarks in a source text.
pub fn test_names(src: &str) -> Result<(Vec<String>, Vec<String>), Vec<error::FireflyError>> {
    let prog = parse_file(src, 0, &mut HashSet::new())?;
    let of = |k| tests_of(&prog.items).into_iter().filter(|t| t.0 == k).map(|t| t.1).collect();
    Ok((of(ast::TestKind::Test), of(ast::TestKind::Bench)))
}

/// Does a source text do something by itself, beyond defining things?
pub fn has_statements(src: &str) -> bool {
    parse_file(src, 0, &mut HashSet::new()).map_or(true, |p| !p.main.is_empty())
}

static COVERAGE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Programs compiled from now on count which of their lines run, and write that to `to`.
pub fn set_coverage(to: Option<PathBuf>) {
    *COVERAGE.lock().unwrap() = to;
}

pub fn coverage_file() -> Option<PathBuf> {
    COVERAGE.lock().unwrap().clone()
}

/// The test blocks become ordinary functions, or are left out.
pub fn keep_blocks(items: &mut ast::Items, keep: bool) {
    let blocks = std::mem::take(&mut items.tests);
    if keep {
        items.fns.extend(blocks.into_iter().map(|t| t.func));
    }
}

/// `void main() { ... }` and nothing that calls it, as other languages have it: the program would do nothing.
fn unused_main(p: &ast::Program, blocks: Blocks) -> Option<error::FireflyError> {
    if !p.main.is_empty() || !p.items.tests.is_empty() || matches!(blocks, Blocks::Tests | Blocks::Benches) {
        return None;
    }
    let f = p.items.fns.iter().find(|f| f.name == "main")?;
    let what = "nothing calls `main`: a program runs the statements of its file from the top, so write them without a function around them, or add `main();` below";
    Some(error::FireflyError::new(f.line, f.col, what))
}

/// Turn the entry file into the program that runs its tests or benchmarks.
fn test_program(program: &mut ast::Program, key: &str, blocks: Blocks) {
    use ast::{StmtKind, TestKind};
    let all = tests_of(&program.items);
    let of = |k: TestKind| all.iter().filter(move |t| t.0 == k);
    let calls = |k: TestKind| of(k).map(|t| format!("{}()\n", t.2)).collect::<String>();
    let want = if blocks == Blocks::Tests { TestKind::Test } else { TestKind::Bench };
    if of(want).next().is_none() {
        return;
    }
    if is_program(key) {
        program.main.retain(|s| matches!(s.kind, StmtKind::Decl { .. } | StmtKind::DeclPat { .. }));
    }
    let arg = if want == TestKind::Bench { "__tests_rounds()" } else { "" };
    let mut text = String::from("while __tests_next() {\ntry {\n");
    text.push_str(&calls(TestKind::Before));
    for (i, t) in of(want).enumerate() {
        text.push_str(&format!("if __tests_is({i}) {{ {}({arg}) }}\n", t.2));
    }
    text.push_str("} catch (Exception __e) { __tests_failed(__e) }\n");
    if of(TestKind::After).next().is_some() {
        text.push_str(&format!("try {{\n{}}} catch (Exception __e) {{ __tests_failed(__e) }}\n", calls(TestKind::After)));
    }
    text.push_str("__tests_done()\n}\n");
    let runner = lexer::lex(&text, 1).map_err(|e| vec![e]).and_then(|t| parser::Parser::with_units(t, HashSet::new()).parse_program().map_err(|e| vec![e]));
    program.main.extend(runner.expect("the test runner parses").main);
}

pub fn load_raw(
    entry_key: &str,
    entry_src: String,
    fs: &dyn Source,
    whole_std: bool,
) -> Result<Loaded, (Vec<error::FireflyError>, Vec<(String, String)>)> {
    // file ids: 0 = entry, 1 = prelude, 2.. = imports
    let parts = std_parts();
    let std_text: String = parts.iter().flat_map(|p| [p.1, "\n"]).collect();
    let mut sources: Vec<(String, String)> = vec![(entry_key.to_string(), entry_src.clone()), ("<prelude>".into(), std_text)];
    let fail = |sources: &Vec<(String, String)>, e: Vec<error::FireflyError>| (e, sources.clone());

    let mut units: HashSet<String> = HashSet::new();
    let mut wanted = crate::stdlib::Wanted::new(&parts, whole_std);
    wanted.used_by(&entry_src);
    let mut std_items = ast::Items::default();
    load_std(&parts, &mut wanted, &mut std_items, &mut units).map_err(|e| fail(&sources, e))?;
    crate::macros::set_file_name(entry_key);
    let mut program = parse_file(&entry_src, 0, &mut units).map_err(|e| fail(&sources, e))?;
    let blocks = *BLOCKS.lock().unwrap();
    if matches!(blocks, Blocks::Tests | Blocks::Benches) {
        test_program(&mut program, entry_key, blocks);
        wanted.used_by("__tests_next");
        load_std(&parts, &mut wanted, &mut std_items, &mut units).map_err(|e| fail(&sources, e))?;
    }
    if let Some(e) = unused_main(&program, blocks) {
        return Err(fail(&sources, vec![e]));
    }
    keep_blocks(&mut program.items, blocks != Blocks::Leave);
    let base = fs.parent(entry_key);
    let packages = fs.packages();
    let roots = module_roots(&base, fs, &packages);
    let mut taken: HashSet<String> = HashSet::new();
    let mut entry_name = module_name(entry_key, &roots, true);
    if matches!(blocks, Blocks::Tests | Blocks::Benches) {
        // tests/cart.ffx leaves the name `cart` to the module it tests
        entry_name.push_str("_test");
    }
    let entry_name = unique_name(entry_name, &mut taken);
    resolve_links(&mut program.items, &base, fs);
    let mut pending: Vec<(usize, ast::ImportItem)> = program.items.imports.drain(..).map(|i| (0, i)).collect();
    let mut mods = vec![modules::ModFile { key: entry_key.to_string(), name: entry_name, entry: true, items: std::mem::take(&mut program.items), imports: Vec::new() }];
    let mut by_key: HashMap<String, usize> = HashMap::new();
    by_key.insert(entry_key.to_string(), 0);
    let mut next = 0;
    while next < pending.len() {
        let (from, imp) = pending[next].clone();
        next += 1;
        // `import std.json`: allowed, but the library is there without it
        if let Some(part) = imp.path.strip_prefix("std.") {
            let part = part.split('.').next().unwrap_or(part);
            let Some(i) = parts.iter().position(|p| p.0 == part) else {
                let list: Vec<&str> = parts.iter().map(|p| p.0).collect();
                let what = format!("the standard library has no part '{part}' (it has: {})", list.join(", "));
                return Err((vec![error::FireflyError::new(imp.line, imp.col, what)], sources.clone()));
            };
            wanted.want(i);
            load_std(&parts, &mut wanted, &mut std_items, &mut units).map_err(|e| fail(&sources, e))?;
            continue;
        }
        let dir = fs.parent(&mods[from].key);
        let Some((key, src, member)) = find_import(fs, (&mods[from].key, &dir), &base, &imp, &packages) else {
            let what = if imp.form == ast::ImportForm::File {
                format!("cannot find imported file '{}'", imp.path)
            } else {
                format!(
                    "cannot find module '{}' (looked for {}.ffx next to this file, in the project's source directories and among its dependencies)",
                    imp.path,
                    imp.path.replace('.', "/")
                )
            };
            return Err((vec![error::FireflyError::new(imp.line, imp.col, what)], sources.clone()));
        };
        let idx = match by_key.get(&key) {
            Some(&i) => i,
            None => {
                let id = sources.len() as u32;
                sources.push((key.clone(), src.clone()));
                crate::macros::set_file_name(&key);
                wanted.used_by(&src);
                load_std(&parts, &mut wanted, &mut std_items, &mut units).map_err(|e| fail(&sources, e))?;
                let mut sub = parse_file(&src, id, &mut units).map_err(|e| fail(&sources, e))?;
                if let Some(s) = sub.main.first() {
                    let e = error::FireflyError::new(s.line, s.col, "an imported file may only contain definitions: make this a `const`, a static field of a class, or part of a function");
                    return Err((vec![e], sources.clone()));
                }
                keep_blocks(&mut sub.items, blocks == Blocks::Check);
                let subdir = fs.parent(&key);
                resolve_links(&mut sub.items, &subdir, fs);
                let i = mods.len();
                for x in sub.items.imports.drain(..) {
                    pending.push((i, x));
                }
                let name = unique_name(module_name(&key, &roots, false), &mut taken);
                mods.push(modules::ModFile { key: key.clone(), name, entry: false, items: sub.items, imports: Vec::new() });
                by_key.insert(key, i);
                i
            }
        };
        mods[from].imports.push((imp, idx, member));
    }
    let items = modules::link(std_items, mods, &mut program.main).map_err(|e| fail(&sources, e))?;
    program.items = items;
    Ok(Loaded { program, sources })
}

/// Parse the parts of the standard library that are wanted and not there yet.
fn load_std(parts: &[(&str, &str)], wanted: &mut crate::stdlib::Wanted, items: &mut ast::Items, units: &mut HashSet<String>) -> Result<(), Vec<error::FireflyError>> {
    for (i, first_line) in wanted.take() {
        let toks = macros::expand(lexer::lex_at(parts[i].1, 1, first_line, 1).map_err(|e| vec![e])?).map_err(|e| vec![e])?;
        let mut p = parser::Parser::with_units(toks, std::mem::take(units));
        let prog = p.parse_program().map_err(|e| if p.errors.is_empty() { vec![e] } else { std::mem::take(&mut p.errors) })?;
        *units = p.unit_names().clone();
        items.merge(prog.items);
    }
    Ok(())
}

/// Find the file an import names: (key, source, member) where `member` is set when
/// `import a.b.C` names the item `C` of module `a.b` rather than a module.
fn find_import(fs: &dyn Source, (from, dir): (&str, &str), entry_dir: &str, imp: &ast::ImportItem, packages: &[(String, String)]) -> Option<(String, String, Option<String>)> {
    if imp.form == ast::ImportForm::File {
        return fs.resolve(dir, &imp.path, from).map(|(k, s)| (k, s, None));
    }
    let segs: Vec<&str> = imp.path.split('.').collect();
    let module = |segs: &[&str]| -> Option<(String, String)> {
        // a dependency: `import mathx` is its src/lib.ffx, `import mathx.vectors` its src/vectors.ffx
        if let Some((_, pdir)) = packages.iter().find(|(n, _)| n == segs[0]) {
            let rest = segs[1..].join("/");
            let cands: Vec<String> = if rest.is_empty() {
                vec!["src/lib".into(), format!("src/{}", segs[0]), "lib".into(), segs[0].to_string()]
            } else {
                vec![format!("src/{rest}"), rest.clone()]
            };
            for c in cands {
                if let Some(r) = fs.resolve(pdir, &format!("{}/{c}", pdir.trim_end_matches('/')), from) {
                    return Some(r);
                }
            }
        }
        let rel = segs.join("/");
        fs.resolve(dir, &rel, from).or_else(|| fs.resolve(entry_dir, &rel, from))
    };
    if let Some((k, s)) = module(&segs) {
        return Some((k, s, None));
    }
    if segs.len() >= 2 && matches!(imp.form, ast::ImportForm::Module(_)) {
        if let Some((k, s)) = module(&segs[..segs.len() - 1]) {
            return Some((k, s, Some(segs[segs.len() - 1].to_string())));
        }
    }
    None
}

/// (package prefix, directory) pairs a module's name is taken relative to.
fn module_roots(entry_dir: &str, fs: &dyn Source, packages: &[(String, String)]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for (n, d) in packages {
        v.push((n.clone(), format!("{}/src", d.trim_end_matches('/'))));
        v.push((n.clone(), d.clone()));
    }
    v.push((String::new(), entry_dir.to_string()));
    for r in fs.search_roots() {
        v.push((String::new(), r));
    }
    v
}

/// Dotted module name of a file: its path relative to the closest source root, `/` -> `.`.
pub fn module_name(key: &str, roots: &[(String, String)], entry: bool) -> String {
    let clean = |s: &str| -> String {
        let t: String = s.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let t = t.trim_matches('_').to_string();
        if t.is_empty() {
            "main".into()
        } else {
            t
        }
    };
    let stem = |k: &str| k.strip_suffix(".ffx").unwrap_or(k).to_string();
    if entry {
        let k = stem(key);
        return clean(k.rsplit(['/', '\\']).next().unwrap_or(&k));
    }
    let mut best: Option<(&str, &str)> = None;
    for (p, d) in roots {
        let d = d.trim_end_matches('/');
        if !d.is_empty() && key.len() > d.len() + 1 && key.starts_with(d) && key.as_bytes()[d.len()] == b'/' {
            if best.map(|b| d.len() > b.1.len()).unwrap_or(true) {
                best = Some((p, d));
            }
        }
    }
    let (prefix, rel) = match best {
        Some((p, d)) => (p.to_string(), stem(&key[d.len() + 1..])),
        None => (String::new(), stem(key.rsplit(['/', '\\']).next().unwrap_or(key))),
    };
    let mut segs: Vec<String> = rel.split('/').filter(|s| !s.is_empty()).map(clean).collect();
    if !prefix.is_empty() {
        if segs.len() == 1 && (segs[0] == "lib" || segs[0] == prefix) {
            segs.clear();
        }
        segs.insert(0, prefix);
    }
    segs.join(".")
}

fn unique_name(n: String, taken: &mut HashSet<String>) -> String {
    let mut k = 1;
    let mut cand = n.clone();
    while !taken.insert(cand.clone()) {
        k += 1;
        cand = format!("{n}_{k}");
    }
    cand
}

/// `link "lib/libfoo.a"`: a relative library path is relative to the file that names it.
fn resolve_links(items: &mut ast::Items, dir: &str, fs: &dyn Source) {
    let _ = fs;
    for l in items.links.iter_mut() {
        if link_is_path(l) && Path::new(l.as_str()).is_relative() && (l.contains('/') || l.contains('\\')) {
            let p = Path::new(dir).join(l.as_str());
            if p.exists() {
                *l = display_path(&p.canonicalize().unwrap_or(p));
            }
        }
    }
}

/// Check a loaded program.
pub fn check_loaded(l: Loaded) -> Result<hir::Program, String> {
    let Loaded { program, sources } = l;
    let mut prog = check::check_program_all(program).map_err(|es| error::render_all(&sources, es))?;
    prog.dbg.files = sources.iter().map(|(n, _)| n.clone()).collect();
    Ok(prog)
}

/// Load and check a program. It gets the parts of the standard library whose names occur in it;
/// if that does not work out, everything is done again with the whole library, so that this
/// saving can never be the reason for an error.
pub fn compile(entry_key: &str, entry_src: String, fs: &dyn Source) -> Result<hir::Program, String> {
    if let Ok(Loaded { program, sources }) = load_raw(entry_key, entry_src.clone(), fs, false) {
        match quietly(|| check::check_program_all(program)) {
            Ok(Ok(mut prog)) => {
                prog.dbg.files = sources.iter().map(|(n, _)| n.clone()).collect();
                return Ok(prog);
            }
            Ok(Err(e)) if std::env::var_os("FIREFLY_DEV_PARTS").is_some() => {
                eprintln!("{entry_key}: checked again with the whole library: {}", e[0].msg);
            }
            _ => {}
        }
    }
    check_loaded(load(entry_key, entry_src, fs)?)
}

/// Run `f`, turning a panic into an error without a word.
fn quietly<T>(f: impl FnOnce() -> T) -> std::thread::Result<T> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    std::panic::set_hook(hook);
    r
}

/// Compile a file on disk (searching the enclosing project's source/dependency directories).
pub fn compile_file(path: &Path) -> Result<hir::Program, String> {
    crate::packages::ensure(path).map_err(|e| format!("error: {e}"))?;
    let (key, src, fs) = open_file(path)?;
    compile(&key, src, &fs)
}

/// Code given on the command line; it may import the files of this folder or project.
pub fn compile_line(code: &str) -> Result<hir::Program, String> {
    compile("command line", code.to_string(), &DiskSource { search: crate::project::search_dirs(&Path::new(".").join("line.ffx")) })
}

pub fn load_file(path: &Path) -> Result<Loaded, String> {
    let (key, src, fs) = open_file(path)?;
    load(&key, src, &fs)
}

fn open_file(path: &Path) -> Result<(String, String, DiskSource), String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    let key = display_path(&path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    Ok((key, src, DiskSource { search: crate::project::search_dirs(path) }))
}

// ------------------------------------------------------------ native building

pub fn exe_suffix() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

/// Add the platform's executable suffix when the user left it off.
pub fn exe_path(out: PathBuf) -> PathBuf {
    if cfg!(windows) && out.extension().is_none() {
        out.with_extension("exe")
    } else {
        out
    }
}

/// Is a `link "..."` entry a file path (static/shared library) rather than a library name?
pub fn link_is_path(l: &str) -> bool {
    l.contains('/') || l.contains('\\') || [".a", ".so", ".dylib", ".dll", ".lib", ".o"].iter().any(|e| l.ends_with(e)) || l.contains(".so.")
}

fn is_shared_lib(l: &str) -> bool {
    l.ends_with(".so") || l.contains(".so.") || l.ends_with(".dylib") || l.ends_with(".dll")
}

/// Linker arguments for the program's `link` entries: `-lname` for names, the file itself for
/// `.a`/`.o` paths, and the file plus an rpath for shared-library paths.
pub fn link_args(links: &[String]) -> Vec<String> {
    let mut v = Vec::new();
    for l in links {
        if !link_is_path(l) {
            if cfg!(windows) && ["c", "m", "pthread", "dl", "rt", "util"].contains(&l.as_str()) {
                continue; // part of the C runtime library there
            }
            v.push(format!("-l{l}"));
            continue;
        }
        v.push(l.clone());
        if is_shared_lib(l) && !cfg!(windows) {
            if let Some(dir) = Path::new(l).parent().filter(|d| !d.as_os_str().is_empty()) {
                v.push(format!("-Wl,-rpath,{}", dir.display()));
            }
        }
    }
    v
}

/// Make the libraries named by `link` available to the JIT (`firefly run`): shared libraries are
/// loaded with dlopen (RTLD_GLOBAL, so their symbols resolve). Returns Err(reason) when one
/// cannot be loaded here (a static library, or a library that is not found): the caller then
/// runs the program through the C backend, whose linker handles it.
pub fn jit_load_links(links: &[String]) -> Result<(), String> {
    for l in links {
        if link_is_path(l) {
            if !is_shared_lib(l) {
                return Err(format!("'{l}' is a static library or object file"));
            }
            dl::open(l)?;
            continue;
        }
        // system libraries already linked into firefly itself
        if ["c", "m", "pthread", "dl", "rt", "util", "gcc_s"].contains(&l.as_str()) {
            continue;
        }
        let names: Vec<String> = if cfg!(target_os = "macos") {
            vec![format!("lib{l}.dylib")]
        } else if cfg!(windows) {
            vec![format!("{l}.dll"), format!("lib{l}.dll")]
        } else {
            let mut v = vec![format!("lib{l}.so")];
            // runtime-only installs ship just the versioned name (libfoo.so.N)
            for d in ["/lib", "/usr/lib", "/usr/local/lib", "/lib64", "/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu"] {
                if let Ok(rd) = std::fs::read_dir(d) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if n.starts_with(&format!("lib{l}.so.")) {
                            v.push(format!("{d}/{n}"));
                        }
                    }
                }
            }
            v
        };
        let mut last = String::new();
        if !names.iter().any(|n| match dl::open(n) {
            Ok(()) => true,
            Err(e) => {
                last = e;
                false
            }
        }) {
            return Err(last);
        }
    }
    Ok(())
}

/// Shared libraries for the JIT: load one, and find a C function in the loaded ones.
#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlerror() -> *const c_char;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    pub fn open(name: &str) -> Result<(), String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        // RTLD_NOW | RTLD_GLOBAL
        let flags = if cfg!(target_os = "macos") { 0x2 | 0x8 } else { 0x2 | 0x100 };
        if unsafe { dlopen(c.as_ptr(), flags) }.is_null() {
            let e = unsafe { dlerror() };
            return Err(if e.is_null() { format!("cannot load {name}") } else { unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned() });
        }
        Ok(())
    }
    pub fn find(name: &str) -> Option<*const u8> {
        let c = CString::new(name).ok()?;
        // RTLD_DEFAULT: the program and everything loaded with RTLD_GLOBAL
        let all = if cfg!(target_os = "macos") { -2isize as *mut c_void } else { std::ptr::null_mut() };
        let p = unsafe { dlsym(all, c.as_ptr()) };
        (!p.is_null()).then_some(p as *const u8)
    }
}

#[cfg(windows)]
mod dl {
    use std::ffi::{c_char, c_void, CString};
    use std::sync::Mutex;
    extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    }
    /// The libraries opened so far: Windows has no search through all loaded ones.
    static OPENED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    pub fn open(name: &str) -> Result<(), String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        let h = unsafe { LoadLibraryA(c.as_ptr()) };
        if h.is_null() {
            return Err(format!("cannot load {name}"));
        }
        OPENED.lock().unwrap().push(h as usize);
        Ok(())
    }
    pub fn find(name: &str) -> Option<*const u8> {
        let c = CString::new(name).ok()?;
        let mut all = vec![unsafe { GetModuleHandleA(std::ptr::null()) }];
        all.extend(OPENED.lock().unwrap().iter().map(|&h| h as *mut c_void));
        // the C library (part of Windows 10 and newer), then the system
        all.extend([c"ucrtbase.dll", c"msvcrt.dll", c"kernel32.dll"].map(|n| unsafe { LoadLibraryA(n.as_ptr()) }));
        all.into_iter().filter(|h| !h.is_null()).map(|h| unsafe { GetProcAddress(h, c.as_ptr()) }).find(|p| !p.is_null()).map(|p| p as *const u8)
    }
}

#[cfg(not(any(unix, windows)))]
mod dl {
    pub fn open(name: &str) -> Result<(), String> {
        Err(format!("cannot load {name} on this platform"))
    }
    pub fn find(_name: &str) -> Option<*const u8> {
        None
    }
}

/// The address of a C function a program run by the JIT needs. A missing one ends the process: the
/// JIT has no way to report it.
pub fn find_c_function(name: &str) -> Option<*const u8> {
    let p = dl::find(name);
    if p.is_none() {
        eprintln!("error: the C function '{name}' is not in the C library or in a library named with `link \"...\"`");
        std::process::exit(1);
    }
    p
}

/// Run a checked program the way `firefly run` does: JIT, or through the C backend when the
/// program needs it (inline assembly, variadic C calls, libraries the JIT cannot load).
pub fn run_program(prog: &hir::Program, args: Vec<String>) -> Result<i32, String> {
    if prog.uses_asm || prog.externs.iter().any(|x| x.variadic) || jit_load_links(&prog.links).is_err() {
        return run_via_c(prog, args);
    }
    codegen::jit_run(prog, args)
}

/// System libraries and linker options for a program linked with the runtime library.
pub fn link_libs() -> Vec<String> {
    // what rustc says the runtime needs (see build.rs), e.g. `-framework AppKit -lobjc`
    let needs = || env!("FIREFLY_RT_LINKS").split_whitespace();
    let fixed: &[&str] = if cfg!(target_os = "macos") {
        // leave out runtime parts the program never calls, and then the frameworks only they used
        let mut v: Vec<String> = needs().map(String::from).collect();
        v.extend(["-Wl,-dead_strip", "-Wl,-dead_strip_dylibs"].map(String::from));
        return v;
    } else if cfg!(target_env = "msvc") {
        // the runtime library has `main`, so say what kind of program this is; no import library
        let mut v = vec!["-Wl,/subsystem:console".to_string(), "-Wl,/opt:ref".into()];
        // clang asks for the static C runtime, which the runtime library uses too (.cargo/config.toml).
        // printf and friends are inline in the C headers; this has them as functions.
        v.push("-llegacy_stdio_definitions".into());
        for l in needs() {
            if let Some(name) = l.strip_suffix(".lib") {
                v.push(format!("-l{name}"));
            } else if l.starts_with('/') {
                v.push(format!("-Wl,{l}"));
            }
        }
        return v;
    } else if cfg!(windows) {
        let mut v: Vec<String> = needs().map(String::from).collect();
        v.push("-Wl,--gc-sections".into());
        return v;
    } else if cfg!(target_os = "freebsd") || cfg!(target_os = "openbsd") || cfg!(target_os = "netbsd") {
        &["-Wl,--gc-sections", "-lpthread", "-lm", "-lc", "-lutil"]
    } else {
        // --gc-sections drops runtime parts the program never calls (GUI, SQLite, TLS, ...)
        &["-Wl,--gc-sections", "-lpthread", "-ldl", "-lm", "-lgcc_s", "-lutil", "-lrt", "-lc"]
    };
    fixed.iter().map(|s| s.to_string()).collect()
}

/// What to install when there is no C compiler.
pub const NO_CC: &str = if cfg!(target_env = "msvc") {
    "no C compiler found: install LLVM (clang) and the Visual Studio C++ build tools, or set CC to clang"
} else if cfg!(target_os = "macos") {
    "no C compiler found: run `xcode-select --install`, or set CC"
} else {
    "no C compiler found (install gcc or clang, or set CC)"
};

pub fn find_cc() -> Option<String> {
    let mut cands: Vec<String> = Vec::new();
    if let Ok(c) = std::env::var("CC") {
        cands.push(c);
    }
    if cfg!(target_env = "msvc") {
        // gcc on Windows uses other system libraries than the runtime: only clang links with it
        cands.push("clang".into());
        for v in ["ProgramFiles", "LOCALAPPDATA"] {
            if let Some(d) = std::env::var_os(v) {
                let d = PathBuf::from(d);
                let d = if v == "LOCALAPPDATA" { d.join("Programs") } else { d };
                cands.push(d.join("LLVM").join("bin").join("clang.exe").to_string_lossy().into_owned());
            }
        }
    } else {
        cands.extend(["cc", "gcc", "clang"].iter().map(|s| s.to_string()));
    }
    cands.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

/// Cranelift ahead-of-time: object file + system linker.
pub fn build_cranelift(prog: &hir::Program, out: &Path, native: bool) -> Result<(), String> {
    let obj = codegen::compile_object(prog, native)?;
    let tmp = std::env::temp_dir().join(format!("firefly-build-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let obj_path = tmp.join("program.o");
    std::fs::write(&obj_path, obj).map_err(|e| e.to_string())?;
    let lib_path = write_rt_lib(&tmp)?;
    let cc = find_cc().ok_or_else(|| format!("{NO_CC}; it is used as the linker"))?;
    let mut cmd = Command::new(&cc);
    cmd.arg(&obj_path).arg(&lib_path).arg(format!("-L{}", tmp.display())).arg("-o").arg(out);
    cmd.args(link_args(&prog.links));
    cmd.args(link_libs());
    let status = cmd.status();
    let _ = std::fs::remove_dir_all(&tmp);
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("linking failed ({s})")),
        Err(e) => Err(format!("could not run the linker '{cc}': {e}")),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Backend {
    C,
    Cranelift,
}

pub fn build_program(prog: &hir::Program, out: &Path, backend: Backend, native: bool) -> Result<(), String> {
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create the folder '{}': {e}", d.display()))?;
    }
    match backend {
        Backend::C => crate::cgen::build_c(prog, out, native, None),
        Backend::Cranelift => build_cranelift(prog, out, native),
    }
}

/// `firefly run` for programs the JIT cannot compile (inline assembly): build with the C
/// backend into a temporary executable, run it with `args` and return its exit status.
pub fn run_via_c(prog: &hir::Program, args: Vec<String>) -> Result<i32, String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("firefly-run-{}-{k}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let exe = exe_path(dir.join("program"));
    let r = crate::cgen::build_c(prog, &exe, false, None).and_then(|()| {
        Command::new(&exe).args(&args).status().map_err(|e| format!("cannot run '{}': {e}", exe.display()))
    });
    let _ = std::fs::remove_dir_all(&dir);
    let st = r?;
    Ok(st.code().unwrap_or(1))
}
