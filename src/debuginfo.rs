//! Settings and names shared by the back ends for stack traces and debuggers.
//!
//! * Stack traces (on by default; `--no-trace` turns them off): the C backend emits `#line`
//!   directives and compiles with `-g1`; Cranelift keeps frame pointers and emits a table of
//!   each function's call-site lines (see `rt/src/trace.rs`).
//! * `--debug` (C backend): `-O0 -g`, readable local variable names.

use crate::hir::Program;
use std::collections::HashMap;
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
pub fn file_of(prog: &Program, line: u32) -> String {
    match prog.dbg.files.get(crate::error::file_of(line)) {
        Some(f) if f == "<prelude>" => "<std>".into(),
        Some(f) => f.clone(),
        None => "<unknown>".into(),
    }
}
