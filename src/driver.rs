//! Front-end driver: finds, reads and parses source files (from disk or from a bundle),
//! type-checks them, and runs the back ends.

use crate::{ast, check, codegen, error, hir, lexer, macros, parser};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The standard library: every file in `src/std/`, compiled into the binary as one prelude.
/// (Add new library files to this list.)
pub const PRELUDE: &str = concat!(
    include_str!("std/core.firefly"),
    "\n",
    // == std files (one line each) ==
    include_str!("std/autodiff.firefly"),
    "\n",
    include_str!("std/exceptions.firefly"), "\n",
    include_str!("std/ui.firefly"),
    "\n",
    include_str!("std/json.firefly"), "\n",
    include_str!("std/db.firefly"), "\n",
    include_str!("std/http.firefly"), "\n",
    include_str!("std/html.firefly"), "\n",
    include_str!("std/serde.firefly"), "\n",
    include_str!("std/web.firefly"), "\n",
);
pub const RT_LIB: &[u8] = include_bytes!(env!("FIREFLY_RT_LIB"));
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where source files come from.
pub trait Source {
    /// Resolve `import "imp"` written in a file located in directory `dir`.
    /// Returns the file's unique key (also its display name) and its text.
    fn resolve(&self, dir: &str, imp: &str) -> Option<(String, String)>;
    fn parent(&self, key: &str) -> String;
}

/// Files on disk, with extra search directories (project `src/`, dependencies, `$FIREFLY_HOME/lib`).
pub struct DiskSource {
    pub search: Vec<PathBuf>,
}

fn with_ext(imp: &str) -> PathBuf {
    let mut p = PathBuf::from(imp);
    if p.extension().is_none() {
        p.set_extension("firefly");
    }
    p
}

impl Source for DiskSource {
    fn resolve(&self, dir: &str, imp: &str) -> Option<(String, String)> {
        let rel = with_ext(imp);
        let mut cands = vec![Path::new(dir).join(&rel)];
        for s in &self.search {
            cands.push(s.join(&rel));
        }
        for c in cands {
            if let Ok(canon) = c.canonicalize() {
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
}

/// Strip the `\\?\` prefix Windows adds to canonical paths and use `/` everywhere.
pub fn display_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").map(|x| x.to_string()).unwrap_or(s)
}

/// Files held in memory (a bundle). Keys are `/`-separated absolute-style paths.
pub struct MemSource {
    pub files: HashMap<String, String>,
    pub search: Vec<String>,
}

pub fn lexical_join(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if rel.starts_with('/') { Vec::new() } else { dir.split('/').collect() };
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
    fn resolve(&self, dir: &str, imp: &str) -> Option<(String, String)> {
        let rel = with_ext(imp).to_string_lossy().replace('\\', "/");
        let mut cands = vec![lexical_join(dir, &rel)];
        for s in &self.search {
            cands.push(lexical_join(s, &rel));
        }
        cands.into_iter().find_map(|c| self.files.get(&c).map(|s| (c.clone(), s.clone())))
    }
    fn parent(&self, key: &str) -> String {
        match key.rfind('/') {
            Some(i) => key[..i].to_string(),
            None => String::new(),
        }
    }
}

pub struct Loaded {
    pub program: ast::Program,
    pub sources: Vec<(String, String)>,
}

fn parse_file(src: &str, file: u32, units: &mut HashSet<String>) -> Result<ast::Program, Vec<error::FireflyError>> {
    let toks = macros::expand(lexer::lex(src, file).map_err(|e| vec![e])?).map_err(|e| vec![e])?;
    let mut p = parser::Parser::with_units(toks, units.clone());
    let prog = p.parse_program().map_err(|e| if p.errors.is_empty() { vec![e] } else { std::mem::take(&mut p.errors) })?;
    units.extend(p.unit_names().iter().cloned());
    Ok(prog)
}

/// Parse the prelude, the entry file and (recursively) its imports.
pub fn load(entry_key: &str, entry_src: String, fs: &dyn Source) -> Result<Loaded, String> {
    load_raw(entry_key, entry_src, fs).map_err(|(e, sources)| error::render_all(&sources, e))
}

/// Like `load`, but returns the structured error together with the source table (for tools).
pub fn load_raw(
    entry_key: &str,
    entry_src: String,
    fs: &dyn Source,
) -> Result<Loaded, (Vec<error::FireflyError>, Vec<(String, String)>)> {
    // file ids: 0 = entry, 1 = prelude, 2.. = imports
    let mut sources: Vec<(String, String)> = vec![(entry_key.to_string(), entry_src.clone()), ("<prelude>".into(), PRELUDE.to_string())];
    let fail = |sources: &Vec<(String, String)>, e: Vec<error::FireflyError>| (e, sources.clone());

    let mut units: HashSet<String> = HashSet::new();
    let prelude = parse_file(PRELUDE, 1, &mut units).map_err(|e| fail(&sources, e))?;
    crate::macros::set_file_name(entry_key);
    let mut program = parse_file(&entry_src, 0, &mut units).map_err(|e| fail(&sources, e))?;
    let mut items = prelude.items;
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(entry_key.to_string());
    let mut pending: Vec<(String, ast::ImportItem)> = Vec::new();
    let base = fs.parent(entry_key);
    for imp in program.items.imports.drain(..) {
        pending.push((base.clone(), imp));
    }
    resolve_links(&mut program.items, &base, fs);
    let main_items = std::mem::take(&mut program.items);
    items.merge(main_items);
    while let Some((dir, imp)) = pending.pop() {
        let Some((key, src)) = fs.resolve(&dir, &imp.path) else {
            let e = error::FireflyError::new(imp.line, imp.col, format!("cannot find imported file '{}'", imp.path));
            return Err((vec![e], sources.clone()));
        };
        if !seen.insert(key.clone()) {
            continue;
        }
        let id = sources.len() as u32;
        sources.push((key.clone(), src.clone()));
        crate::macros::set_file_name(&key);
        let mut sub = parse_file(&src, id, &mut units).map_err(|e| fail(&sources, e))?;
        if let Some(s) = sub.main.first() {
            let e = error::FireflyError::new(s.line, s.col, "imported files may only contain definitions, not top-level statements");
            return Err((vec![e], sources.clone()));
        }
        let subdir = fs.parent(&key);
        resolve_links(&mut sub.items, &subdir, fs);
        for i in sub.items.imports.drain(..) {
            pending.push((subdir.clone(), i));
        }
        items.merge(sub.items);
    }
    program.items = items;
    Ok(Loaded { program, sources })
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

pub fn check_loaded(l: Loaded) -> Result<hir::Program, String> {
    let Loaded { program, sources } = l;
    let mut prog = check::check_program_all(program).map_err(|es| error::render_all(&sources, es))?;
    prog.dbg.files = sources.iter().map(|(n, _)| n.clone()).collect();
    Ok(prog)
}

/// Compile a file on disk (searching the enclosing project's source/dependency directories).
pub fn compile_file(path: &Path) -> Result<hir::Program, String> {
    let l = load_file(path)?;
    check_loaded(l)
}

pub fn load_file(path: &Path) -> Result<Loaded, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    let key = display_path(&path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let fs = DiskSource { search: crate::project::search_dirs(path) };
    load(&key, src, &fs)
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

#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlerror() -> *const c_char;
    }
    pub fn open(name: &str) -> Result<(), String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        // RTLD_NOW | RTLD_GLOBAL (same values on Linux; macOS uses 0x2 | 0x8)
        let flags = if cfg!(target_os = "macos") { 0x2 | 0x8 } else { 0x2 | 0x100 };
        let h = unsafe { dlopen(c.as_ptr(), flags) };
        if h.is_null() {
            let e = unsafe { dlerror() };
            let msg = if e.is_null() { "unknown error".into() } else { unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned() };
            return Err(msg);
        }
        Ok(())
    }
}

#[cfg(windows)]
mod dl {
    use std::ffi::{c_char, c_void, CString};
    extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    }
    pub fn open(name: &str) -> Result<(), String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        if unsafe { LoadLibraryA(c.as_ptr()) }.is_null() {
            return Err(format!("cannot load {name}"));
        }
        Ok(())
    }
}

#[cfg(not(any(unix, windows)))]
mod dl {
    pub fn open(name: &str) -> Result<(), String> {
        Err(format!("cannot load {name} on this platform"))
    }
}

/// Run a checked program the way `firefly run` does: JIT, or through the C backend when the
/// program needs it (inline assembly, variadic C calls, libraries the JIT cannot load).
pub fn run_program(prog: &hir::Program, args: Vec<String>) -> Result<i32, String> {
    if prog.uses_asm || prog.externs.iter().any(|x| x.variadic) || jit_load_links(&prog.links).is_err() {
        return run_via_c(prog, args);
    }
    codegen::jit_run(prog, args)
}

pub fn link_libs() -> Vec<&'static str> {
    if cfg!(target_os = "macos") {
        vec!["-Wl,-dead_strip", "-lpthread", "-lm", "-ldl", "-lc"]
    } else if cfg!(windows) {
        vec!["-lws2_32", "-luserenv", "-lbcrypt", "-lntdll", "-lkernel32", "-lm"]
    } else if cfg!(target_os = "freebsd") || cfg!(target_os = "openbsd") || cfg!(target_os = "netbsd") {
        vec!["-Wl,--gc-sections", "-lpthread", "-lm", "-lc", "-lutil"]
    } else {
        // --gc-sections drops runtime parts the program never calls (GUI, SQLite, TLS, ...)
        vec!["-Wl,--gc-sections", "-lpthread", "-ldl", "-lm", "-lgcc_s", "-lutil", "-lrt", "-lc"]
    }
}

pub fn find_cc() -> Option<String> {
    let mut cands: Vec<String> = Vec::new();
    if let Ok(c) = std::env::var("CC") {
        cands.push(c);
    }
    cands.extend(["cc", "gcc", "clang"].iter().map(|s| s.to_string()));
    cands.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

/// Cranelift ahead-of-time: object file + system linker.
pub fn build_cranelift(prog: &hir::Program, out: &Path, native: bool) -> Result<(), String> {
    let obj = codegen::compile_object(prog, native)?;
    let tmp = std::env::temp_dir().join(format!("firefly-build-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let obj_path = tmp.join("program.o");
    let lib_path = tmp.join("libfirefly_rt.a");
    std::fs::write(&obj_path, obj).map_err(|e| e.to_string())?;
    std::fs::write(&lib_path, RT_LIB).map_err(|e| e.to_string())?;
    let cc = find_cc().ok_or("no C compiler found (install gcc or clang, or set CC); it is used as the linker")?;
    let mut cmd = Command::new(&cc);
    cmd.arg(&obj_path).arg(&lib_path).arg("-o").arg(out);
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
    match backend {
        Backend::C => crate::cgen::build_c(prog, out, RT_LIB, native, None),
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
    let r = crate::cgen::build_c(prog, &exe, RT_LIB, false, None).and_then(|()| {
        Command::new(&exe).args(&args).status().map_err(|e| format!("cannot run '{}': {e}", exe.display()))
    });
    let _ = std::fs::remove_dir_all(&dir);
    let st = r?;
    Ok(st.code().unwrap_or(1))
}
