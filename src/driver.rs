//! Front-end driver: finds, reads and parses source files (from disk or from a bundle),
//! type-checks them, and runs the back ends.

use crate::{ast, check, codegen, error, hir, lexer, macros, parser};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const PRELUDE: &str = include_str!("prelude.firefly");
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

fn parse_file(src: &str, file: u32, units: &mut HashSet<String>) -> error::Result<ast::Program> {
    let toks = macros::expand(lexer::lex(src, file)?)?;
    let mut p = parser::Parser::with_units(toks, units.clone());
    let prog = p.parse_program()?;
    units.extend(p.unit_names().iter().cloned());
    Ok(prog)
}

/// Parse the prelude, the entry file and (recursively) its imports.
pub fn load(entry_key: &str, entry_src: String, fs: &dyn Source) -> Result<Loaded, String> {
    // file ids: 0 = entry, 1 = prelude, 2.. = imports
    let mut sources: Vec<(String, String)> = vec![(entry_key.to_string(), entry_src.clone()), ("<prelude>".into(), PRELUDE.to_string())];
    let fail = |sources: &Vec<(String, String)>, e: error::FireflyError| error::render(sources, &e);

    let mut units: HashSet<String> = HashSet::new();
    let prelude = parse_file(PRELUDE, 1, &mut units).map_err(|e| fail(&sources, e))?;
    let mut program = parse_file(&entry_src, 0, &mut units).map_err(|e| fail(&sources, e))?;
    let mut items = prelude.items;
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(entry_key.to_string());
    let mut pending: Vec<(String, ast::ImportItem)> = Vec::new();
    let base = fs.parent(entry_key);
    for imp in program.items.imports.drain(..) {
        pending.push((base.clone(), imp));
    }
    let main_items = std::mem::take(&mut program.items);
    items.merge(main_items);
    while let Some((dir, imp)) = pending.pop() {
        let Some((key, src)) = fs.resolve(&dir, &imp.path) else {
            let e = error::FireflyError::new(imp.line, imp.col, format!("cannot find imported file '{}'", imp.path));
            return Err(error::render(&sources, &e));
        };
        if !seen.insert(key.clone()) {
            continue;
        }
        let id = sources.len() as u32;
        sources.push((key.clone(), src.clone()));
        let mut sub = parse_file(&src, id, &mut units).map_err(|e| fail(&sources, e))?;
        if let Some(s) = sub.main.first() {
            let e = error::FireflyError::new(s.line, s.col, "imported files may only contain definitions, not top-level statements");
            return Err(error::render(&sources, &e));
        }
        let subdir = fs.parent(&key);
        for i in sub.items.imports.drain(..) {
            pending.push((subdir.clone(), i));
        }
        items.merge(sub.items);
    }
    program.items = items;
    Ok(Loaded { program, sources })
}

pub fn check_loaded(l: Loaded) -> Result<hir::Program, String> {
    let Loaded { program, sources } = l;
    check::check_program(program).map_err(|e| error::render(&sources, &e))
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

pub fn link_libs() -> Vec<&'static str> {
    if cfg!(target_os = "macos") {
        vec!["-lpthread", "-lm", "-ldl", "-lc"]
    } else if cfg!(windows) {
        vec!["-lws2_32", "-luserenv", "-lbcrypt", "-lntdll", "-lkernel32", "-lm"]
    } else if cfg!(target_os = "freebsd") || cfg!(target_os = "openbsd") || cfg!(target_os = "netbsd") {
        vec!["-lpthread", "-lm", "-lc", "-lutil"]
    } else {
        vec!["-lpthread", "-ldl", "-lm", "-lgcc_s", "-lutil", "-lrt", "-lc"]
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
pub fn build_cranelift(prog: &hir::Program, out: &Path) -> Result<(), String> {
    let obj = codegen::compile_object(prog)?;
    let tmp = std::env::temp_dir().join(format!("firefly-build-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let obj_path = tmp.join("program.o");
    let lib_path = tmp.join("libfirefly_rt.a");
    std::fs::write(&obj_path, obj).map_err(|e| e.to_string())?;
    std::fs::write(&lib_path, RT_LIB).map_err(|e| e.to_string())?;
    let cc = find_cc().ok_or("no C compiler found (install gcc or clang, or set CC); it is used as the linker")?;
    let mut cmd = Command::new(&cc);
    cmd.arg(&obj_path).arg(&lib_path).arg("-o").arg(out);
    for l in &prog.links {
        cmd.arg(format!("-l{l}"));
    }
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
        Backend::Cranelift => build_cranelift(prog, out),
    }
}
