//! `firefly lint [--deny] [paths]`: warnings about likely bugs and outdated style.
//!
//! Rules (suppress one on a line with a comment `// lint: allow L002`, or for the whole file
//! with `// lint: allow-file L002`):
//! * L001 `new` before a constructor call (not needed; `firefly upgrade .` removes it)
//! * L002 a local variable that is never used
//! * L003 an import that is never used
//! * L004 a value compared with itself (`x == x`)
//! * L005 an empty `catch` block (the error disappears silently)
//! * L006 naming: types are `UpperCamelCase`, functions and variables start lower case
//! * L007 old type syntax: `struct` (use `data class`) and `impl` blocks next to their class
//! * L008 code after `return`, `break`, `continue` or `throw` in the same block never runs

use crate::ast::*;
use crate::astwalk::Scan;
use crate::lexer::{lex, Tok};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct Warning {
    pub code: &'static str,
    pub line: u32,
    pub col: u32,
    pub msg: String,
}

pub fn lint_source(src: &str) -> Result<Vec<Warning>, String> {
    let toks = lex(src, 0).map_err(|e| format!("line {}: {}", e.line & 0xFFFFF, e.msg))?;
    let mut w: Vec<Warning> = Vec::new();
    let mut add = |code: &'static str, line: u32, col: u32, msg: String| w.push(Warning { code, line: line & 0xFFFFF, col, msg });

    // ---- token rules
    for (i, t) in toks.iter().enumerate() {
        if t.tok == Tok::KwNew && matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::Ident(_))) {
            // only constructor calls (not `new T[n]` array creation)
            let mut j = i + 2;
            while matches!(toks.get(j).map(|t| &t.tok), Some(Tok::Dot | Tok::Ident(_))) {
                j += 1;
            }
            if matches!(toks.get(j).map(|t| &t.tok), Some(Tok::LParen | Tok::Lt)) {
                add("L001", t.line, t.col, "`new` is not needed: write `Name(...)` (`firefly upgrade .` fixes this)".into());
            }
        }
        if t.tok == Tok::KwStruct {
            let prev_extern = i > 0 && matches!(&toks[i - 1].tok, Tok::Ident(x) if x == "extern");
            if !prev_extern {
                add("L007", t.line, t.col, "`struct` is the old syntax: write `data class` (or `value class` for `value struct`); `firefly upgrade .` fixes this".into());
            }
        }
    }

    // ---- syntax-tree rules
    let mut units = HashSet::new();
    let mut prog = crate::driver::parse_file(src, 0, &mut units).map_err(|es| es.first().map(|e| format!("line {}: {}", e.line & 0xFFFFF, e.msg)).unwrap_or_default())?;
    crate::driver::keep_blocks(&mut prog.items, true);
    let items = &prog.items;

    // L007: impl blocks of a class/data class defined in this file
    let local_types: HashSet<&str> = items.classes.iter().map(|c| c.name.as_str()).chain(items.structs.iter().map(|s| s.name.as_str())).collect();
    // (a data/value class's methods are lowered to an impl at the class's own position)
    let lowered: HashSet<(u32, u32)> = items.structs.iter().map(|s| (s.line, s.col)).collect();
    for im in &items.impls {
        if !lowered.contains(&(im.line, im.col)) {
            if let TyKind::Named(n, _) = &im.self_ty.kind {
                if local_types.contains(n.as_str()) {
                    add("L007", im.line, im.col, format!("methods of `{n}` can go inside its class body instead of an `impl` block (`firefly upgrade .` moves them)"));
                }
            }
        }
    }

    // L006: naming
    let upper = |s: &str| s.trim_start_matches('_').starts_with(|c: char| c.is_ascii_uppercase());
    for c in &items.classes {
        if !upper(&c.name) {
            add("L006", c.line, c.col, format!("type names are UpperCamelCase: `{}`", cap(&c.name)));
        }
    }
    for s in &items.structs {
        if !upper(&s.name) {
            add("L006", s.line, s.col, format!("type names are UpperCamelCase: `{}`", cap(&s.name)));
        }
    }
    let mut all_fns: Vec<&FnItem> = items.fns.iter().collect();
    for c in &items.classes {
        all_fns.extend(c.methods.iter());
        all_fns.extend(c.ctors.iter());
    }
    for im in &items.impls {
        all_fns.extend(im.methods.iter());
    }
    for f in &items.fns {
        if upper(&f.name) && !f.name.starts_with('_') && !local_types.contains(f.name.as_str()) {
            add("L006", f.line, f.col, format!("function names start lower case: `{}`", lower(&f.name)));
        }
    }

    // L002: unused locals, per function and in the top-level code
    let mut used_anywhere: HashSet<String> = HashSet::new();
    for f in &all_fns {
        let mut sc = Scan::default();
        sc.func(f);
        used_anywhere.extend(sc.used.iter().cloned());
        let params: HashSet<&str> = f.params.iter().map(|p| p.name.as_str()).collect();
        if let Some(body) = &f.body {
            for (name, line, col) in decls(body) {
                if !sc.used.contains(&name) && !name.starts_with('_') && !params.contains(name.as_str()) {
                    add("L002", line, col, format!("variable `{name}` is never used (remove it, or name it `_{name}`)"));
                }
            }
        }
    }
    for c in &items.classes {
        for fl in &c.fields {
            if let Some(e) = &fl.init {
                let mut sc = Scan::default();
                sc.expr(e, false);
                used_anywhere.extend(sc.used);
            }
        }
    }
    let mut sc = Scan::default();
    sc.stmts(&prog.main, false);
    used_anywhere.extend(sc.used.iter().cloned());
    for (name, line, col) in decls(&prog.main) {
        if !used_anywhere.contains(&name) && !name.starts_with('_') {
            add("L002", line, col, format!("variable `{name}` is never used (remove it, or name it `_{name}`)"));
        }
    }

    // L003: imports that are never referenced
    let idents: HashSet<String> = toks.iter().filter_map(|t| if let Tok::Ident(n) = &t.tok { Some(n.clone()) } else { None }).collect();
    let count = |n: &str| toks.iter().filter(|t| matches!(&t.tok, Tok::Ident(x) if x == n)).count();
    for imp in &items.imports {
        match &imp.form {
            ImportForm::Module(alias) => {
                let name = alias.clone().unwrap_or_else(|| imp.path.rsplit('.').next().unwrap_or(&imp.path).to_string());
                // the import itself mentions the name once (twice with `as`)
                let own = if alias.is_some() { 1 } else { 1 };
                if count(&name) <= own {
                    add("L003", imp.line, imp.col, format!("`import {}` is never used", imp.path));
                }
            }
            ImportForm::Select(names) => {
                for (n, a, l, c) in names {
                    let used = a.as_deref().unwrap_or(n);
                    if count(used) <= 1 {
                        add("L003", *l, *c, format!("`{used}` is imported but never used"));
                    }
                }
            }
            _ => {}
        }
    }
    let _ = idents;

    // L004 / L005 / L008: walk statements
    let mut bodies: Vec<&Vec<Stmt>> = vec![&prog.main];
    for f in &all_fns {
        if let Some(b) = &f.body {
            bodies.push(b);
        }
    }
    for b in bodies {
        walk_block(b, &mut |code, line, col, msg| w_push(&mut w, code, line, col, msg));
    }

    // suppressions
    let lines: Vec<&str> = src.lines().collect();
    let file_allow: Vec<&str> = lines.iter().filter_map(|l| l.split("lint: allow-file").nth(1)).collect();
    w.retain(|x| {
        if file_allow.iter().any(|a| a.contains(x.code)) {
            return false;
        }
        let here = lines.get(x.line as usize - 1).copied().unwrap_or("");
        let before = if x.line >= 2 { lines.get(x.line as usize - 2).copied().unwrap_or("") } else { "" };
        !(here.contains("lint: allow") && here.contains(x.code) || before.trim_start().starts_with("//") && before.contains("lint: allow") && before.contains(x.code))
    });
    w.sort_by_key(|x| (x.line, x.col));
    w.dedup_by(|a, b| a.line == b.line && a.code == b.code && a.msg == b.msg);
    Ok(w)
}

fn w_push(w: &mut Vec<Warning>, code: &'static str, line: u32, col: u32, msg: String) {
    w.push(Warning { code, line: line & 0xFFFFF, col, msg });
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn lower(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Local declarations in a block (recursively into nested statement bodies).
fn decls(ss: &[Stmt]) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    fn go(ss: &[Stmt], out: &mut Vec<(String, u32, u32)>) {
        for s in ss {
            match &s.kind {
                StmtKind::Decl { name, .. } => out.push((name.clone(), s.line, s.col)),
                StmtKind::While { body, .. } | StmtKind::For { body, .. } | StmtKind::ForEach { body, .. } | StmtKind::Unsafe(body) => go(body, out),
                StmtKind::Labeled(_, inner) => go(std::slice::from_ref(inner), out),
                StmtKind::Try { body, catches, finally } => {
                    go(body, out);
                    for c in catches {
                        go(&c.body, out);
                    }
                    if let Some(f) = finally {
                        go(f, out);
                    }
                }
                _ => {}
            }
        }
    }
    go(ss, &mut out);
    out
}

fn walk_block(ss: &[Stmt], f: &mut dyn FnMut(&'static str, u32, u32, String)) {
    let mut ended: Option<&'static str> = None;
    for s in ss {
        if let Some(how) = ended {
            f("L008", s.line, s.col, format!("this code never runs: it comes after `{how}`"));
            break;
        }
        match &s.kind {
            StmtKind::Return(_) => ended = Some("return"),
            StmtKind::Break | StmtKind::BreakTo(_) => ended = Some("break"),
            StmtKind::Continue | StmtKind::ContinueTo(_) => ended = Some("continue"),
            StmtKind::Throw(_) => ended = Some("throw"),
            _ => {}
        }
        match &s.kind {
            StmtKind::While { cond, body } => {
                self_compare(cond, f);
                walk_block(body, f);
            }
            StmtKind::For { body, .. } | StmtKind::ForEach { body, .. } | StmtKind::Unsafe(body) => walk_block(body, f),
            StmtKind::Labeled(_, inner) => walk_block(std::slice::from_ref(inner), f),
            StmtKind::Try { body, catches, finally } => {
                walk_block(body, f);
                for c in catches {
                    if c.body.is_empty() {
                        f("L005", c.line, c.col, "an empty `catch` hides the error: handle it, log it, or rethrow".into());
                    }
                    walk_block(&c.body, f);
                }
                if let Some(fb) = finally {
                    walk_block(fb, f);
                }
            }
            StmtKind::Expr(e) | StmtKind::Return(Some(e)) => self_compare(e, f),
            StmtKind::Decl { init: Some(e), .. } => self_compare(e, f),
            _ => {}
        }
    }
}

fn self_compare(e: &Expr, f: &mut dyn FnMut(&'static str, u32, u32, String)) {
    if let ExprKind::Binary(op, a, b) = &e.kind {
        // (`x != x` is the usual NaN test, so it is not reported)
        if matches!(op, BinOp::Eq | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            if let (ExprKind::Ident(x), ExprKind::Ident(y)) = (&a.kind, &b.kind) {
                if x == y {
                    f("L004", e.line, e.col, format!("`{x}` is compared with itself"));
                }
            }
        }
        self_compare(a, f);
        self_compare(b, f);
    }
    match &e.kind {
        ExprKind::If { cond, .. } => self_compare(cond, f),
        ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } => {
            for a in args {
                self_compare(&a.value, f);
            }
        }
        _ => {}
    }
}

/// The source files that the arguments of `fmt`, `doc` and `lint` name: files, and folders with
/// all that is in them.
pub fn source_files(paths: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for p in paths {
        if !Path::new(p).exists() {
            return Err(format!("{p}: no such file or folder"));
        }
        collect(Path::new(p), &mut files);
    }
    Ok(files)
}

fn collect(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        let mut es: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        es.sort();
        for e in es {
            let n = e.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !n.starts_with('.') && n != "target" && n != "build" && n != "node_modules" && n != "dist" {
                collect(&e, out);
            }
        }
    } else if p.extension().is_some_and(|e| e == "ffx") {
        out.push(p.to_path_buf());
    }
}

/// `firefly lint [--deny] [paths]` (default: the current folder). Exit status 1 with `--deny`
/// when there are warnings (for CI).
pub fn run(args: &[String]) -> bool {
    let deny = args.iter().any(|a| a == "--deny");
    let mut paths: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
    if paths.is_empty() {
        paths.push(".".into());
    }
    let files = match source_files(&paths) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("error: {e}");
            return false;
        }
    };
    let mut total = 0;
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        match lint_source(&src) {
            Ok(ws) => {
                let lines: Vec<&str> = src.lines().collect();
                for x in &ws {
                    let num = x.line.to_string();
                    let pad = " ".repeat(num.len());
                    let text = lines.get(x.line as usize - 1).copied().unwrap_or("");
                    println!(
                        "warning[{}]: {}\n{pad}--> {}:{}:{}\n{pad} |\n{num} | {text}\n{pad} | {}^\n",
                        x.code,
                        x.msg,
                        f.display(),
                        x.line,
                        x.col,
                        " ".repeat(x.col.saturating_sub(1) as usize)
                    );
                }
                total += ws.len();
            }
            Err(e) => eprintln!("{}: not linted (does not parse: {e})", f.display()),
        }
    }
    println!("{} file(s) linted, {total} warning(s)", files.len());
    !(deny && total > 0)
}

#[cfg(test)]
mod tests {
    use super::lint_source;

    fn codes(src: &str) -> Vec<&'static str> {
        lint_source(src).unwrap().into_iter().map(|w| w.code).collect()
    }

    #[test]
    fn rules() {
        assert_eq!(codes("int f() {\n    int unused = 1\n    return 2\n}\nprint(f())\n"), vec!["L002"]);
        assert_eq!(codes("int f() {\n    return 2\n    print(3)\n}\nprint(f())\n"), vec!["L008"]);
        assert_eq!(codes("int x = 1\nprint(x == x)\n"), vec!["L004"]);
        assert_eq!(codes("struct P { int x }\nprint(P(1))\n"), vec!["L007"]);
        assert_eq!(codes("try {\n    print(1)\n} catch e {\n}\n"), vec!["L005"]);
        assert_eq!(codes("int _skip = 1\nint keep = 2 // lint: allow L002\n"), Vec::<&str>::new());
        assert_eq!(codes("class box { int w }\nprint(box().w)\n"), vec!["L006"]);
    }
}
