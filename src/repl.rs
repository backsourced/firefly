//! `firefly repl`: an incremental session in one process.
//!
//! Each input is compiled as a new JIT module and run exactly once. State persists without
//! re-execution:
//!
//! * **Variables**: every top-level variable becomes a global whose storage is an 8-byte cell
//!   owned by the session (`codegen::jit_run_repl` binds global `k` to `cells[k]`). The next
//!   input is checked with the session's variables pre-declared (name and type) and reuses
//!   their cells, so values carry over and nothing runs twice. The cells are collector roots.
//! * **Definitions** (functions, structs, classes, enums, interfaces, traits, impls, consts,
//!   units, macros, externs, imports) are kept as source and compiled into every module, so a
//!   later input can call them. Defining a name again replaces the old definition; variables
//!   whose type was a redefined struct/class/enum are dropped (their layout may have changed).
//!   Old modules are never freed, so closures and objects made earlier keep working.
//! * **Expressions** print their value and static type and are stored in `it`.
//! * A runtime error is caught and reported; the session continues (variables declared by
//!   the failing input are not kept).

use crate::hir::Ty;
use crate::{ast, check, codegen, driver, error, lexer, macros, parser};
use std::io::{BufRead, Write};

struct Def {
    names: Vec<String>,
    /// struct/class/enum/interface names it defines
    types: Vec<String>,
    src: String,
}

struct Var {
    name: String,
    ty: Ty,
    cell: usize,
}

#[derive(Default)]
pub struct Session {
    defs: Vec<Def>,
    vars: Vec<Var>,
    /// vtable slot numbers and class ids, stable for the whole session
    rs: check::ReplState,
}

/// One word per field of the largest value type (see vlayout.rs), else one word.
fn new_cell() -> usize {
    Box::leak(Box::new([0u64; crate::vlayout::MAX_LEAVES + 1])) as *mut [u64; crate::vlayout::MAX_LEAVES + 1] as usize
}

fn ty_mentions(t: &Ty, names: &[String]) -> bool {
    match t {
        Ty::Adt(n, a) => names.contains(n) || a.iter().any(|x| ty_mentions(x, names)),
        Ty::Array(x) | Ty::List(x) => ty_mentions(x, names),
        Ty::Map(k, v) => ty_mentions(k, names) || ty_mentions(v, names),
        Ty::Tuple(xs) => xs.iter().any(|x| ty_mentions(x, names)),
        Ty::Fn(ps, r) => ps.iter().any(|x| ty_mentions(x, names)) || ty_mentions(r, names),
        _ => false,
    }
}

/// Parse a piece of source on its own (no checking). None if it does not parse.
fn parse_alone(src: &str) -> Option<ast::Program> {
    let toks = macros::expand(lexer::lex(src, 0).ok()?).ok()?;
    parser::Parser::new(toks).parse_program().ok()
}

fn no_items(i: &ast::Items) -> bool {
    i.fns.is_empty()
        && i.structs.is_empty()
        && i.classes.is_empty()
        && i.interfaces.is_empty()
        && i.enums.is_empty()
        && i.traits.is_empty()
        && i.impls.is_empty()
        && i.consts.is_empty()
        && i.units.is_empty()
        && i.externs.is_empty()
        && i.links.is_empty()
        && i.imports.is_empty()
}

/// Names (and type names) defined by a parsed chunk that has no statements.
fn def_names(src: &str, items: &ast::Items) -> (Vec<String>, Vec<String>) {
    let mut names = Vec::new();
    let mut types = Vec::new();
    for f in &items.fns {
        names.push(f.name.clone());
    }
    for s in &items.structs {
        types.push(s.name.clone());
    }
    for c in &items.classes {
        types.push(c.name.clone());
    }
    for i in &items.interfaces {
        types.push(i.name.clone());
    }
    for e in &items.enums {
        types.push(e.name.clone());
    }
    for t in &items.traits {
        names.push(format!("trait {}", t.name));
    }
    for c in &items.consts {
        names.push(c.name.clone());
    }
    for u in &items.units {
        names.push(format!("unit {}", u.name));
    }
    for x in &items.externs {
        names.push(x.item.name.clone());
    }
    for l in &items.links {
        names.push(format!("link {l}"));
    }
    for i in &items.imports {
        names.push(format!("import {}", i.path));
    }
    // macros disappear during expansion: find `macro NAME(` by hand
    for l in src.lines() {
        if let Some(r) = l.trim_start().strip_prefix("macro ") {
            let n: String = r.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            names.push(format!("macro {n}"));
        }
    }
    names.extend(types.iter().cloned());
    (names, types)
}

/// Split source into top-level chunks (a statement or a definition each), using bracket balance.
fn chunks(src: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut bal, mut blk) = (0i32, false);
    for line in src.lines() {
        let t = line.trim_start();
        let cont = !cur.is_empty()
            && bal <= 0
            && (t.starts_with("else") || t.starts_with("catch") || t.starts_with("finally") || t.starts_with('.') || t.starts_with("||") || t.starts_with("&&"));
        if bal <= 0 && !cont && !cur.trim().is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        bal += crate::tools::scan_line(line, &mut blk).0;
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

impl Session {
    fn defs_src(&self) -> String {
        let mut s = String::new();
        for d in &self.defs {
            s.push_str(&d.src);
            if !d.src.ends_with('\n') {
                s.push('\n');
            }
        }
        s
    }

    /// Check `stmts` (the input's statements, first so error line numbers match the input)
    /// followed by every definition of the session.
    fn compile(&self, stmts: &str) -> Result<(crate::hir::Program, Vec<(String, usize)>, check::ReplState), String> {
        let src = format!("{stmts}\n{}", self.defs_src());
        let fs = driver::DiskSource { search: vec![std::env::current_dir().unwrap_or_default()] };
        let l = driver::load("<repl>", src, &fs)?;
        let prior: Vec<(String, Ty)> = self.vars.iter().map(|v| (v.name.clone(), v.ty.clone())).collect();
        let sources = l.sources.clone();
        let mut rs = self.rs.clone();
        let r = check::check_program_repl(l.program, &prior, &mut rs).map_err(|e| error::render(&sources, &e))?;
        Ok((r.0, r.1, rs))
    }

    /// Compile and run once; on success the session's variables become the program's.
    fn run(&mut self, stmts: &str) -> bool {
        let (prog, names, rs) = match self.compile(stmts) {
            Ok(x) => x,
            Err(e) => {
                eprint!("{e}");
                return false;
            }
        };
        let old = self.vars.len();
        let mut cells: Vec<usize> = self.vars.iter().map(|v| v.cell).collect();
        while cells.len() < prog.globals.len() {
            cells.push(new_cell());
        }
        match codegen::jit_run_repl(&prog, &cells, old) {
            Err(e) => {
                eprintln!("{e}");
                false
            }
            Ok(Some(msg)) => {
                // objects made before the error may already be stored in old variables
                self.rs = rs;
                let _ = std::io::stdout().flush();
                eprintln!("runtime error: {msg}");
                false
            }
            Ok(None) => {
                self.rs = rs;
                self.vars = names.into_iter().map(|(n, g)| Var { name: n, ty: prog.globals[g].clone(), cell: cells[g] }).collect();
                true
            }
        }
    }

    /// The static type of an expression, without running anything.
    fn type_of(&self, expr: &str) -> Result<Ty, String> {
        let (prog, names, _) = self.compile(&format!("var it = ({expr})"))?;
        let g = names.iter().find(|(n, _)| n == "it").map(|x| x.1).ok_or("no value")?;
        Ok(prog.globals[g].clone())
    }

    /// Evaluate one input (a line, a pasted block or a loaded file).
    pub fn eval(&mut self, text: &str) {
        let mut new_defs: Vec<Def> = Vec::new();
        let mut stmts = String::new();
        for c in chunks(text) {
            let parsed = parse_alone(&c);
            let is_macro = c.trim_start().starts_with("macro ");
            match parsed {
                Some(p) if is_macro || (p.main.is_empty() && !c.trim().is_empty()) => {
                    let (names, types) = def_names(&c, &p.items);
                    new_defs.push(Def { names, types, src: c });
                }
                _ => {
                    stmts.push_str(&c);
                }
            }
        }
        // a lone expression: show its value and type
        if new_defs.is_empty() && !stmts.trim().is_empty() {
            let single = parse_alone(&stmts).map(|p| no_items(&p.items) && p.main.len() == 1 && matches!(p.main[0].kind, ast::StmtKind::Expr(_)));
            if single == Some(true) {
                let e = stmts.trim().trim_end_matches(';');
                if let Ok(ty) = self.type_of(e) {
                    if ty != Ty::Void {
                        let tn = ty.display().replace('{', "\\{").replace('"', "\\\"");
                        let show = format!("var it = ({e})\nprint(debug(it) + \" : {tn}\")");
                        if self.compile(&show).is_ok() {
                            self.run(&show);
                        } else {
                            self.run(&format!("var it = ({e})\nprint(\"<value> : {tn}\")"));
                        }
                        return;
                    }
                }
            }
        }
        // definitions replace earlier ones with the same names
        let saved_defs = std::mem::take(&mut self.defs);
        let mut redefined_types: Vec<String> = Vec::new();
        let mut kept: Vec<Def> = Vec::new();
        for d in saved_defs {
            let clash = new_defs.iter().any(|n| n.names.iter().any(|x| d.names.contains(x)));
            if clash {
                redefined_types.extend(d.types.iter().cloned());
                // kept aside in case the new definitions do not compile
                kept.push(d);
                continue;
            }
            self.defs.push(d);
        }
        let n_new = new_defs.len();
        self.defs.extend(new_defs);
        let dropped: Vec<usize> = (0..self.vars.len())
            .filter(|&i| {
                let v = &self.vars[i];
                ty_mentions(&v.ty, &redefined_types) || redefined_types.iter().any(|t| v.name.starts_with(&format!("{t}__")))
            })
            .collect();
        let saved_vars: Vec<Var> = if dropped.is_empty() {
            Vec::new()
        } else {
            let all = std::mem::take(&mut self.vars);
            let (gone, stay): (Vec<(usize, Var)>, Vec<(usize, Var)>) = all.into_iter().enumerate().partition(|(i, _)| dropped.contains(i));
            self.vars = stay.into_iter().map(|x| x.1).collect();
            gone.into_iter().map(|x| x.1).collect()
        };
        if self.run(&stmts) {
            for v in &saved_vars {
                if !v.name.contains("__") {
                    println!("note: '{}' was dropped (its type {} was redefined)", v.name, v.ty.display());
                }
            }
            if n_new > 0 && stmts.trim().is_empty() {
                let names: Vec<String> = self.defs[self.defs.len() - n_new..].iter().flat_map(|d| d.names.iter().cloned()).collect();
                let mut uniq: Vec<String> = Vec::new();
                for n in names {
                    if !uniq.contains(&n) {
                        uniq.push(n);
                    }
                }
                println!("defined {}", uniq.join(", "));
            }
        } else {
            // roll back: definitions and dropped variables come back
            self.defs.truncate(self.defs.len() - n_new);
            self.defs.extend(kept);
            self.vars.extend(saved_vars);
        }
    }
}

const HELP: &str = "  <statement>     runs once; top-level variables persist (`int n = 0`, then `n += 1`)
  <expression>    prints its value and type; the value is kept in `it`
  <definition>    fn / struct / class / enum / interface / trait / impl / const / macro / extern;
                  defining a name again replaces it
  :type <expr>    show the static type of an expression without running it
  :vars           list the session's variables
  :defs           show the session's definitions
  :load <file>    evaluate a file (its definitions are kept, its statements run once)
  :reset          forget everything
  :quit           leave";

pub fn repl() {
    println!("Firefly {} REPL — :help for commands, :quit to leave", driver::VERSION);
    let mut s = Session::default();
    let stdin = std::io::stdin();
    loop {
        print!("» ");
        let _ = std::io::stdout().flush();
        let mut input = String::new();
        if stdin.lock().read_line(&mut input).unwrap_or(0) == 0 {
            println!();
            break;
        }
        let mut blk = false;
        let mut bal: i32 = crate::tools::scan_line(&input, &mut blk).0;
        while bal > 0 {
            print!("… ");
            let _ = std::io::stdout().flush();
            let mut more = String::new();
            if stdin.lock().read_line(&mut more).unwrap_or(0) == 0 {
                break;
            }
            bal += crate::tools::scan_line(&more, &mut blk).0;
            input.push_str(&more);
        }
        let t = input.trim();
        match t {
            "" => continue,
            ":quit" | ":q" | ":exit" => break,
            ":help" | ":h" => {
                println!("{HELP}");
                continue;
            }
            ":reset" => {
                s = Session::default();
                println!("session cleared");
                continue;
            }
            ":vars" => {
                for v in s.vars.iter().filter(|v| !v.name.contains("__")) {
                    println!("  {} : {}", v.name, v.ty.display());
                }
                continue;
            }
            ":defs" | ":show" => {
                print!("{}", s.defs_src());
                continue;
            }
            _ => {}
        }
        if let Some(e) = t.strip_prefix(":type ").or_else(|| t.strip_prefix(":t ")) {
            match s.type_of(e.trim()) {
                Ok(ty) => println!("{}", ty.display()),
                Err(e) => eprint!("{e}"),
            }
            continue;
        }
        if let Some(path) = t.strip_prefix(":load ") {
            match std::fs::read_to_string(path.trim()) {
                Ok(src) => {
                    s.eval(&src);
                    println!("loaded {}", path.trim());
                }
                Err(e) => eprintln!("cannot read {}: {e}", path.trim()),
            }
            continue;
        }
        if t.starts_with(':') {
            eprintln!("unknown command {t} (:help lists them)");
            continue;
        }
        s.eval(t);
    }
}
