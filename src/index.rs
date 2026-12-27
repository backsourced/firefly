//! What every name in a program refers to: the editor features "find references", "rename" and
//! "go to definition" work on meaning, not on spelling.
//!
//! While a program is linked and checked, the linker (`modules.rs`) notes which declaration each
//! variable, type, function and constant name refers to, and the checker which member a field
//! access, method call, variant or named argument means. `finish` turns the notes into positions
//! in the source text. Nothing is recorded in a normal compile.

use crate::ast::*;
use crate::error::file_of;
use crate::lexer::{self, InterpTok, Tok};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};

/// (line with the file number in its high bits, column), both counted from 1.
pub type Pos = (u32, u32);

/// A declaration, as the place that noted the use knows it.
#[derive(Clone, Debug)]
enum Key {
    /// declared by the first `word` at or after this position
    At(Pos),
    /// a top-level item, by its program-wide name
    Global(String),
    /// a member of a type (or of what it extends and implements)
    Member(String, String),
}

struct Mark {
    at: Pos,
    /// None: the name is exactly at `at`; else it is the next `word` after it
    word: Option<String>,
    /// the name is the one before the `:` in front of `at` (a named argument)
    before: bool,
    key: Key,
    /// the checker knows better than the linker
    strong: bool,
}

#[derive(Default)]
struct TypeInfo {
    at: Pos,
    ups: Vec<String>,
    members: Vec<(String, Pos)>,
    ctors: Vec<Pos>,
}

#[derive(Default)]
struct Notes {
    marks: Vec<Mark>,
    types: BTreeMap<String, TypeInfo>,
    others: HashMap<String, Vec<Pos>>,
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static NOTES: RefCell<Notes> = RefCell::new(Notes::default());
}

fn note(m: impl FnOnce() -> Mark) {
    if ON.with(|o| o.get()) {
        let m = m();
        NOTES.with(|n| n.borrow_mut().marks.push(m));
    }
}

fn short(internal: &str) -> String {
    let s = internal.strip_prefix(crate::hir::MAIN_PREFIX).unwrap_or(internal);
    s.rsplit('.').next().unwrap_or(s).to_string()
}

// ------------------------------------------------------------ what the linker notes

/// The name at `at` is a variable, parameter or type parameter declared at `decl`.
pub fn local(at: Pos, decl: Pos) {
    if decl.0 != 0 {
        note(|| Mark { at, word: None, before: false, key: Key::At(decl), strong: false });
    }
}

/// The next `word` after `at` is declared by the first `word` after `decl`.
pub fn local_after(at: Pos, word: &str, decl: Pos) {
    if decl.0 != 0 {
        note(|| Mark { at, word: Some(word.to_string()), before: false, key: Key::At(decl), strong: false });
    }
}

/// The next `written` (without its module) after `at` is the top-level item `internal`.
pub fn global(at: Pos, written: &str, internal: &str) {
    note(|| Mark { at, word: Some(short(written)), before: false, key: Key::Global(internal.to_string()), strong: false });
}

// ------------------------------------------------------------ what the checker notes

/// The name at `at` is the member `name` of `owner`.
pub fn member(at: Pos, owner: &str, name: &str) {
    note(|| Mark { at, word: None, before: false, key: Key::Member(owner.to_string(), name.to_string()), strong: true });
}

/// The next `name` after `at` is a member of `owner` (`Shape::Circle`).
pub fn member_after(at: Pos, owner: &str, name: &str) {
    note(|| Mark { at, word: Some(name.to_string()), before: false, key: Key::Member(owner.to_string(), name.to_string()), strong: true });
}

/// A call or use `e` of the function or method declared at `decl`.
pub fn call(e: &Expr, name: &str, decl: Pos) {
    let (at, word) = match &e.kind {
        ExprKind::MethodCall { .. } => ((e.line, e.col), None),
        ExprKind::Path(p) if p.len() == 2 => ((e.line, e.col), Some(name.to_string())),
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Path(_) => ((callee.line, callee.col), Some(name.to_string())),
            _ => ((callee.line, callee.col), None),
        },
        _ => return,
    };
    note(|| Mark { at, word, before: false, key: Key::At(decl), strong: true });
}

/// `name: value` in a call of a function with this parameter.
pub fn named_arg(value: &Expr, name: &str, param: Pos) {
    note(|| Mark { at: start(value), word: Some(name.to_string()), before: true, key: Key::At(param), strong: true });
}

/// `name: value` for the field `name` of a data class.
pub fn named_field(value: &Expr, owner: &str, name: &str) {
    note(|| Mark { at: start(value), word: Some(name.to_string()), before: true, key: Key::Member(owner.to_string(), name.to_string()), strong: true });
}

fn start(e: &Expr) -> Pos {
    match &e.kind {
        ExprKind::Binary(_, a, _) | ExprKind::Index(a, _) | ExprKind::Field(a, _) | ExprKind::Try(a) | ExprKind::Is(a, _) | ExprKind::As(a, _) => start(a),
        ExprKind::Call { callee: a, .. } | ExprKind::MethodCall { recv: a, .. } | ExprKind::Slice { base: a, .. } | ExprKind::UnitLit { value: a, .. } => start(a),
        _ => (e.line, e.col),
    }
}

/// `type name = ...` at `at`.
pub fn alias(name: &str, at: Pos) {
    if ON.with(|o| o.get()) {
        NOTES.with(|n| n.borrow_mut().others.entry(name.to_string()).or_default().push(at));
    }
}

/// Where the linked program declares its items (called once every name is final).
pub fn items(it: &Items) {
    if !ON.with(|o| o.get()) {
        return;
    }
    fn name_of(t: &TypeExpr) -> Option<String> {
        match &t.kind {
            TyKind::Named(n, _) => Some(n.clone()),
            _ => None,
        }
    }
    let fns = |ms: &[FnItem]| ms.iter().map(|m| (m.name.clone(), (m.line, m.col))).collect::<Vec<_>>();
    NOTES.with(|n| {
        let n = &mut *n.borrow_mut();
        for f in it.fns.iter().chain(it.externs.iter().map(|x| &x.item)) {
            n.others.entry(f.name.clone()).or_default().push((f.line, f.col));
        }
        for c in &it.consts {
            n.others.entry(c.name.clone()).or_default().push((c.line, c.col));
        }
        for c in &it.classes {
            let t = n.types.entry(c.name.clone()).or_default();
            t.at = (c.line, c.col);
            t.ups.extend(c.parent.iter().chain(&c.interfaces).filter_map(name_of));
            t.members.extend(c.fields.iter().map(|f| (f.name.clone(), (f.ty.line, f.ty.col))));
            t.members.extend(fns(&c.methods));
            t.ctors.extend(c.ctors.iter().map(|k| (k.line, k.col)));
        }
        for s in &it.structs {
            let t = n.types.entry(s.name.clone()).or_default();
            t.at = (s.line, s.col);
            t.ups.extend(s.interfaces.iter().filter_map(name_of));
            t.members.extend(s.fields.iter().map(|(f, ty)| (f.clone(), (ty.line, ty.col))));
        }
        for i in &it.interfaces {
            let t = n.types.entry(i.name.clone()).or_default();
            t.at = (i.line, i.col);
            t.ups.extend(i.extends.iter().filter_map(name_of));
            t.members.extend(fns(&i.methods));
        }
        for e in &it.enums {
            let t = n.types.entry(e.name.clone()).or_default();
            t.at = (e.line, e.col);
            t.ups.extend(e.interfaces.iter().filter_map(name_of));
            t.members.extend(e.variants.iter().map(|v| (v.name.clone(), (v.line, v.col))));
            let named: Vec<_> = e.variants.iter().filter(|v| !v.names.is_empty()).collect();
            for v in &named {
                n.types.entry(format!("{}.{}", e.name, v.name)).or_default().members.extend(v.names.iter().map(|(f, l, c)| (f.clone(), (*l, *c))));
            }
            // `shape.width`: what all values have must keep the same name in all of them
            if named.len() == e.variants.len() && named[0].names.iter().any(|x| named.iter().all(|v| v.names.iter().any(|y| y.0 == x.0))) {
                n.types.entry(format!("{}.*", e.name)).or_default().ups = named.iter().map(|v| format!("{}.{}", e.name, v.name)).collect();
            }
        }
        for im in &it.impls {
            let Some(me) = name_of(&im.self_ty) else { continue };
            let t = n.types.entry(me).or_default();
            t.members.extend(fns(&im.methods));
        }
    });
}

// ------------------------------------------------------------ from notes to positions

/// Every name of one checked program: where it stands and where it is declared.
#[derive(Default)]
pub struct Found {
    /// (use, declaration); a declaration is in it too, as a use of itself
    pub uses: Vec<(Pos, Pos)>,
    /// declarations that must keep the same name (a method and what it overrides)
    pub same: Vec<(Pos, Pos)>,
}

/// Run `f` and collect what it learns about names.
pub fn record<T>(f: impl FnOnce() -> T) -> T {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            ON.with(|o| o.set(false));
        }
    }
    NOTES.with(|n| *n.borrow_mut() = Notes::default());
    ON.with(|o| o.set(true));
    let _off = Off;
    f()
}

/// Every name in `text`, also those inside `"{...}"`, in order.
pub fn names(text: &str, file: u32) -> Vec<(Pos, String, bool)> {
    fn walk(toks: &[lexer::Token], out: &mut Vec<(Pos, String, bool)>) {
        for (i, t) in toks.iter().enumerate() {
            match &t.tok {
                Tok::Ident(w) => out.push(((t.line, t.col), w.clone(), matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::Colon)))),
                Tok::Interp(ps) => {
                    for p in ps {
                        if let InterpTok::Expr { src, line, col } = p {
                            if let Ok(ts) = lexer::lex_at(src, 0, *line, *col) {
                                walk(&ts, out);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(ts) = lexer::lex(text, file) {
        walk(&ts, &mut out);
    }
    out.sort();
    out
}

/// The positions behind the notes of the last `record`. `sources` are the program's files; the
/// standard library (file 1) counts as declarations only.
pub fn finish(sources: &[(String, String)]) -> Found {
    let notes = NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    let toks: Vec<Vec<(Pos, String, bool)>> = sources.iter().enumerate().map(|(i, (_, t))| if i == 1 { vec![] } else { names(t, i as u32) }).collect();
    let exact = |at: Pos| -> Option<&String> {
        let v = toks.get(file_of(at.0))?;
        v.binary_search_by(|x| x.0.cmp(&at)).ok().map(|i| &v[i].1)
    };
    let after = |at: Pos, word: &str, limit: usize| -> Option<Pos> {
        let v = toks.get(file_of(at.0))?;
        let from = v.partition_point(|x| x.0 < at);
        v[from..].iter().take(limit).find(|x| x.1 == word).map(|x| x.0)
    };
    let before = |at: Pos, word: &str| -> Option<Pos> {
        let v = toks.get(file_of(at.0))?;
        let to = v.partition_point(|x| x.0 < at);
        v[..to].last().filter(|x| x.2 && x.1 == word).map(|x| x.0)
    };
    // the name itself, from the position its item has (the return type, a modifier)
    let decl = |at: Pos, word: &str| -> Option<Pos> {
        if file_of(at.0) == 1 {
            Some(at)
        } else {
            after(at, word, usize::MAX)
        }
    };

    let mut out = Found::default();
    let mut said: HashMap<Pos, (Pos, bool)> = HashMap::new();
    let mut globals: HashMap<&str, Vec<Pos>> = HashMap::new();
    let all_types = notes.types.iter().map(|(n, t)| (n, vec![t.at]));
    for (n, ps) in all_types.chain(notes.others.iter().map(|(n, ps)| (n, ps.clone()))) {
        let w = short(n);
        let ds: Vec<Pos> = ps.iter().filter(|p| p.0 != 0).filter_map(|p| decl(*p, &w)).collect();
        for d in &ds {
            said.insert(*d, (*d, true));
        }
        out.same.extend(ds.windows(2).map(|w| (w[0], w[1])));
        globals.entry(n).or_default().extend(ds);
    }

    // members, and which of them override which
    let mut members: HashMap<(&str, &str), Vec<Pos>> = HashMap::new();
    for (n, t) in &notes.types {
        for (m, at) in &t.members {
            if let Some(d) = decl(*at, m) {
                said.insert(d, (d, true));
                members.entry((n, m)).or_default().push(d);
            }
        }
        if let Some(&d) = globals.get(n.as_str()).and_then(|v| v.first()) {
            for k in &t.ctors {
                if let Some(at) = decl(*k, &short(n)).filter(|_| file_of(k.0) != 1) {
                    said.insert(at, (d, true));
                }
            }
        }
    }
    let ups = |n: &str| -> Vec<&str> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut todo: Vec<&str> = notes.types.get(n).map(|t| t.ups.iter().map(|s| s.as_str()).collect()).unwrap_or_default();
        let mut all = Vec::new();
        while let Some(x) = todo.pop() {
            if seen.insert(x) {
                all.push(x);
                if let Some(t) = notes.types.get(x) {
                    todo.extend(t.ups.iter().map(|s| s.as_str()));
                }
            }
        }
        all
    };
    for (n, t) in &notes.types {
        let above = ups(n);
        // one class can make a method of its parent the one an unrelated interface asks for
        let mut asked: HashMap<&str, Pos> = HashMap::new();
        for owner in std::iter::once(n.as_str()).chain(above.iter().copied()) {
            let Some(o) = notes.types.get(owner) else { continue };
            for (m, _) in &o.members {
                for d in members.get(&(owner, m)).into_iter().flatten() {
                    match asked.get(m.as_str()) {
                        Some(first) if first != d => out.same.push((*first, *d)),
                        Some(_) => {}
                        None => {
                            asked.insert(m, *d);
                        }
                    }
                }
            }
        }
        let _ = t;
    }
    let member_of = |owner: &str, name: &str| -> Option<Pos> {
        std::iter::once(owner).chain(ups(owner)).find_map(|o| members.get(&(o, name)).and_then(|v| v.first().copied()))
    };

    for m in &notes.marks {
        let found = match &m.word {
            Some(w) if m.before => before(m.at, w).map(|p| (p, w.clone())),
            Some(w) => after(m.at, w, 24).map(|p| (p, w.clone())),
            None => exact(m.at).map(|w| (m.at, w.clone())),
        };
        let Some((at, word)) = found else { continue };
        let d = match &m.key {
            Key::At(p) => decl(*p, &word),
            Key::Global(g) => globals.get(g.as_str()).and_then(|v| v.first().copied()),
            Key::Member(o, n) if *n == word => member_of(o, n),
            Key::Member(..) => None,
        };
        let Some(d) = d else { continue };
        if file_of(d.0) != 1 {
            said.entry(d).or_insert((d, false));
        }
        match said.get(&at) {
            Some((_, true)) => {}
            Some((old, false)) if !m.strong && *old != at => {}
            _ => {
                said.insert(at, (d, m.strong));
            }
        }
    }
    out.uses = said.into_iter().map(|(u, (d, _))| (u, d)).collect();
    out
}
