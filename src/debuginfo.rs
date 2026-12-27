//! Settings and names shared by the back ends for stack traces and debuggers.
//!
//! * Stack traces (on by default; `--no-trace` turns them off): the C backend emits `#line`
//!   directives and compiles with `-g1`; Cranelift keeps frame pointers and emits a table of
//!   each function's call-site lines (see `rt/src/trace.rs`).
//! * `--debug` (C backend): `-O0 -g`, readable local variable names.

use crate::hir::Program;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Record what runtime stack traces need (`--no-trace` clears it).
pub static TRACE: AtomicBool = AtomicBool::new(true);
/// Build for a debugger: no optimisation, full debug info.
pub static DEBUG: AtomicBool = AtomicBool::new(false);

/// `firefly profile`: keep frame pointers, so that the stack can be read at any moment.
pub static SAMPLE: AtomicBool = AtomicBool::new(false);
/// `firefly profile --exact`: instrumented C build (see rt/src/prof.rs)
pub static PROFILE: AtomicBool = AtomicBool::new(false);

pub fn profile_on() -> bool {
    PROFILE.load(Ordering::Relaxed)
}

pub fn trace_on() -> bool {
    TRACE.load(Ordering::Relaxed)
}

pub fn debug_on() -> bool {
    DEBUG.load(Ordering::Relaxed)
}

/// `Point.norm` -> `Point_norm`, `first<int>` -> `first_int`: a C identifier fragment.
pub fn sanitize(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            s.push(c);
        } else if !s.ends_with('_') {
            s.push('_');
        }
    }
    let s = s.trim_matches('_').to_string();
    if s.is_empty() {
        "anon".into()
    } else {
        s
    }
}

/// Linker-level name of every function: `firefly_user_main` for the entry point, otherwise
/// `fn_<name>` (with `_2`, `_3`, ... when names repeat, e.g. overloads or generic instances).
pub fn symbol_names(prog: &Program) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    (0..prog.funcs.len())
        .map(|i| {
            if i == prog.main {
                return "firefly_user_main".to_string();
            }
            let n = prog.dbg.fn_names.get(i).cloned().unwrap_or_else(|| prog.funcs[i].name.clone());
            let base = format!("fn_{}", sanitize(&n));
            let k = seen.entry(base.clone()).or_insert(0);
            *k += 1;
            if *k == 1 {
                base
            } else {
                format!("{base}_{k}")
            }
        })
        .collect()
}

/// Display name of function `i` in traces.
pub fn display_name(prog: &Program, i: usize) -> String {
    if i == prog.main {
        return "main".into();
    }
    prog.dbg.fn_names.get(i).cloned().unwrap_or_else(|| prog.funcs[i].name.clone())
}

/// Source file of an encoded line, for `#line` directives ("<std>" for the standard library).
/// A debugger opens the file, so it gets the whole path; for others see `portable_files`.
pub fn file_of(prog: &Program, line: u32) -> String {
    let names = if debug_on() { &prog.dbg.files } else { portable_files(prog) };
    match names.get(crate::error::file_of(line)) {
        Some(f) if f == "<prelude>" => "<std>".into(),
        Some(f) => f.clone(),
        None => "<unknown>".into(),
    }
}

/// The names of the source files in a built program: as seen from the folder of the project (or of
/// the first file, without a project), and of files elsewhere the name and the folder. So a program
/// is the same whatever folder it is built in, and does not tell where that was.
pub fn portable_files(prog: &Program) -> &[String] {
    prog.dbg.portable.get_or_init(|| {
        let entry = prog.dbg.files.first().map_or("", |f| f.as_str());
        let root = Path::new(entry).parent().map(|d| crate::project::find_project(d).map_or(d.to_path_buf(), |(r, _)| r));
        let root = root.map(|r| crate::driver::display_path(&r)).unwrap_or_default();
        prog.dbg.files.iter().map(|f| portable(&root, f)).collect()
    })
}

fn portable(root: &str, file: &str) -> String {
    match file.strip_prefix(root).filter(|_| !root.is_empty()) {
        Some(rest) if root.ends_with('/') || rest.starts_with('/') => rest.trim_start_matches('/').to_string(),
        _ => {
            let from = file.rmatch_indices('/').nth(1).map_or(0, |(i, _)| i + 1);
            file[from..].to_string()
        }
    }
}

/// Options for the C compiler that keep the folders of this build out of the program: `tmp`, where
/// the C code is, and the one Firefly was started in.
pub fn portable_flags(tmp: &Path) -> Vec<String> {
    if debug_on() {
        return Vec::new();
    }
    let here = std::env::current_dir().ok();
    // (a compiler takes the name in PWD, which can lead there through links)
    let written = std::env::var_os("PWD").map(std::path::PathBuf::from).filter(|p| p.is_absolute() && Some(p) != here.as_ref());
    [Some(tmp.to_path_buf()), here, written].into_iter().flatten().map(|d| format!("-fdebug-prefix-map={}=.", d.display())).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_without_the_folder_of_the_build() {
        let p = super::portable;
        assert_eq!(p("/home/a/app", "/home/a/app/src/main.ffx"), "src/main.ffx");
        assert_eq!(p("/home/a/app", "/home/a/application/main.ffx"), "application/main.ffx");
        assert_eq!(p("C:/", "C:/main.ffx"), "main.ffx");
        assert_eq!(p("/app", "/lib/tools/src/text.ffx"), "src/text.ffx");
        assert_eq!(p("", "main.ffx"), "main.ffx");
    }
}
