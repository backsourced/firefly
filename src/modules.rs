//! Modules: every `.ffx` file is a module (see docs/modules.md).
//!
//! The driver loads the entry file and everything it imports as separate modules; `link` then
//! resolves every name each module uses and gives every top-level item one program-wide
//! *internal name*, so the checker and the back ends keep seeing a single flat namespace:
//!
//! * items of an imported module are named `<module>.<item>` (`game.physics.Body`): that is
//!   also what `type_name`, stack traces and debuggers show, and the C backend turns it into
//!   `fn_game_physics_step`.
//! * items of the entry (main) file keep their plain names, except one that would collide with
//!   a standard-library item: it becomes `<main module>.<item>` (so a user `struct Server` never
//!   disturbs the std `Server` that std code uses).
//! * the standard library (prelude) is not renamed.
//!
//! Name lookup in a module: locals (and, in methods, members of the class), then the module's
//! own items, then names imported by `import m.{X}` / `import m.X`, then names of wildcard
//! imports (`import m.*`, `import "file"`) — ambiguous when two of them define it — and last
//! the standard library. `m.X` / `alias.X` names an item of an imported module.

use crate::ast::*;
use crate::error::FireflyError;
use crate::index::{self, Pos};
use std::collections::{HashMap, HashSet};

/// The variables of one block and where each is declared ((0, 0): a member of the class).
type Scope = HashMap<String, Pos>;

fn members_scope(ms: &HashSet<String>) -> Scope {
    ms.iter().map(|m| (m.clone(), (0, 0))).collect()
}

/// One loaded source file.
pub struct ModFile {
    pub key: String,
    /// dotted module name (`game.physics`)
    pub name: String,
    pub entry: bool,
    pub items: Items,
    /// each import of the file with the module it resolved to, and the member it names
    /// when written `import game.physics.Body` (a single item rather than a module)
    pub imports: Vec<(ImportItem, usize, Option<String>)>,
}

#[derive(Clone)]
struct Def {
    internal: String,
    private: bool,
}

struct Globals {
    names: Vec<String>,
    defs: Vec<HashMap<String, Def>>,
    /// internal type name -> (member names, parent type's internal name)
    members: HashMap<String, (HashSet<String>, Option<String>)>,
    /// short names for types (`type NodeId = int`), by internal name
    aliases: HashMap<String, Alias>,
}

struct Alias {
    params: Vec<String>,
    /// with every name resolved, and no short names left in it
    ty: TypeExpr,
}

/// Puts `args` in the place of `params`, and everything at the place where the name is used.
fn fill(t: &TypeExpr, params: &[String], args: &[TypeExpr], line: u32, col: u32) -> TypeExpr {
    let all = |ts: &[TypeExpr]| ts.iter().map(|t| fill(t, params, args, line, col)).collect::<Vec<_>>();
    let one = |t: &TypeExpr| Box::new(fill(t, params, args, line, col));
    let kind = match &t.kind {
        TyKind::Named(n, a) => match params.iter().position(|p| p == n) {
            Some(i) if a.is_empty() => return args[i].clone(),
            _ => TyKind::Named(n.clone(), all(a)),
        },
        TyKind::Array(e) => TyKind::Array(one(e)),
        TyKind::Fn(ps, r) => TyKind::Fn(all(ps), one(r)),
        TyKind::Tuple(ts) => TyKind::Tuple(all(ts)),
        other => other.clone(),
    };
    TypeExpr { kind, line, col }
}

/// How many names a type is made of, up to `limit`.
fn size(t: &TypeExpr, limit: usize) -> usize {
    let mut n = 1;
    let parts: Vec<&TypeExpr> = match &t.kind {
        TyKind::Named(_, a) | TyKind::Tuple(a) => a.iter().collect(),
        TyKind::Array(e) => vec![e],
        TyKind::Fn(ps, r) => ps.iter().chain([&**r]).collect(),
        _ => vec![],
    };
    for p in parts {
        if n < limit {
            n += size(p, limit - n);
        }
    }
    n
}

/// A type longer than this comes from short names that double it again and again.
const LONGEST: usize = 10_000;

/// Resolves the short names of all modules, also those made of others.
fn link_aliases(g: &mut Globals, scopes: &[ModScope], mods: &mut [ModFile], errors: &mut Vec<FireflyError>) {
    let mut open: HashMap<String, AliasItem> = HashMap::new();
    for (mi, m) in mods.iter_mut().enumerate() {
        let tops = top_names(&m.items);
        for mut a in std::mem::take(&mut m.items.aliases) {
            if crate::check::BUILTIN_TYPE_NAMES.contains(&a.name.as_str()) {
                errors.push(FireflyError::new(a.line, a.col, format!("'{}' is a built-in type name", a.name)));
                continue;
            }
            if tops.iter().filter(|t| t.0 == a.name).count() > 1 {
                errors.push(FireflyError::new(a.line, a.col, format!("'{}' is defined twice", a.name)));
                continue;
            }
            let mut rw = Rw::new(g, &scopes[mi]);
            rw.rename(&mut a.name);
            rw.generics(&mut a.generics, a.line, a.col);
            rw.ty(&mut a.ty);
            errors.extend(rw.errors);
            index::alias(&a.name, (a.line, a.col));
            open.insert(a.name.clone(), a);
        }
    }
    fn uses(t: &TypeExpr, out: &mut Vec<String>) {
        match &t.kind {
            TyKind::Named(n, a) => {
                out.push(n.clone());
                a.iter().for_each(|x| uses(x, out));
            }
            TyKind::Array(e) => uses(e, out),
            TyKind::Fn(ps, r) => ps.iter().chain([&**r]).for_each(|x| uses(x, out)),
            TyKind::Tuple(ts) => ts.iter().for_each(|x| uses(x, out)),
            TyKind::Unit(_) | TyKind::Infer => {}
        }
    }
    // those made of finished ones only, until none is left
    let mut names: Vec<String> = open.keys().cloned().collect();
    names.sort();
    loop {
        let before = names.len();
        names.retain(|n| {
            let mut us = Vec::new();
            uses(&open[n].ty, &mut us);
            if us.iter().any(|u| open.contains_key(u)) {
                return true;
            }
            let mut a = open.remove(n).unwrap();
            let scope = ModScope::default();
            let mut rw = Rw::new(g, &scope);
            rw.short_names(&mut a.ty);
            errors.extend(rw.errors);
            if size(&a.ty, LONGEST) >= LONGEST {
                errors.push(FireflyError::new(a.line, a.col, format!("the type behind '{}' is too long", crate::hir::shown_name(&a.name))));
                a.ty.kind = TyKind::Infer;
            }
            g.aliases.insert(a.name, Alias { params: a.generics.into_iter().map(|p| p.name).collect(), ty: a.ty });
            false
        });
        if names.len() == before {
            break;
        }
    }
    for n in names {
        let a = &open[&n];
        errors.push(FireflyError::new(a.line, a.col, format!("the short name '{}' is made of itself; a type that holds itself needs a class or an enum", crate::hir::shown_name(&n))));
    }
}

impl Globals {
    /// The class or enum that a short name stands for; other names are themselves.
    fn behind(&self, n: &str) -> String {
        match self.aliases.get(n).map(|a| &a.ty.kind) {
            Some(TyKind::Named(t, _)) => t.clone(),
            _ => n.to_string(),
        }
    }

    fn members_of(&self, ty: &str) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut cur = Some(ty.to_string());
        let mut seen = HashSet::new();
        while let Some(t) = cur {
            if !seen.insert(t.clone()) {
                break;
            }
            match self.members.get(&t) {
                Some((ms, p)) => {
                    out.extend(ms.iter().cloned());
                    cur = p.clone();
                }
                None => break,
            }
        }
        out
    }
}

fn ty_str(t: &TypeExpr) -> String {
    match &t.kind {
        TyKind::Named(n, a) if a.is_empty() => n.clone(),
        TyKind::Named(n, a) => format!("{n}<{}>", a.iter().map(ty_str).collect::<Vec<_>>().join(",")),
        TyKind::Array(e) => format!("{}[]", ty_str(e)),
        TyKind::Fn(ps, r) => format!("fn({})->{}", ps.iter().map(ty_str).collect::<Vec<_>>().join(","), ty_str(r)),
        TyKind::Unit(f) => format!("{f:?}"),
        TyKind::Tuple(ts) => format!("({})", ts.iter().map(ty_str).collect::<Vec<_>>().join(",")),
        TyKind::Infer => "var".into(),
    }
}

fn sig(f: &FnItem) -> Vec<String> {
    f.params.iter().map(|p| p.ty.as_ref().map(ty_str).unwrap_or_default()).collect()
}

/// (name, is a function) of every top-level item of `items`.
fn top_names(items: &Items) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = Vec::new();
    v.extend(items.fns.iter().map(|x| (x.name.clone(), true)));
    v.extend(items.externs.iter().map(|x| (x.item.name.clone(), true)));
    v.extend(items.structs.iter().map(|x| (x.name.clone(), false)));
    v.extend(items.classes.iter().map(|x| (x.name.clone(), false)));
    v.extend(items.interfaces.iter().map(|x| (x.name.clone(), false)));
    v.extend(items.enums.iter().map(|x| (x.name.clone(), false)));
    v.extend(items.consts.iter().map(|x| (x.name.clone(), false)));
    v.extend(items.aliases.iter().map(|x| (x.name.clone(), false)));
    v
}

/// Resolve and rename every module, then merge them (after the prelude) into one item list.
/// `main` (the entry file's top-level statements) is rewritten too.
pub fn link(prelude: Items, mut mods: Vec<ModFile>, main: &mut Vec<Stmt>) -> Result<Items, Vec<FireflyError>> {
    // ---- the prelude's names
    let mut std_names: HashSet<String> = HashSet::new();
    let mut std_sigs: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for (n, _) in top_names(&prelude) {
        std_names.insert(n);
    }
    for f in &prelude.fns {
        std_sigs.entry(f.name.clone()).or_default().push(sig(f));
    }

    // ---- every module's definitions and their internal names
    let mut defs: Vec<HashMap<String, Def>> = Vec::new();
    for m in &mods {
        let private: HashSet<&String> = m.items.private.iter().collect();
        let mut d: HashMap<String, Def> = HashMap::new();
        for (n, is_fn) in top_names(&m.items) {
            if d.contains_key(&n) {
                continue;
            }
            let internal = if !m.entry {
                format!("{}.{n}", m.name)
            } else if !std_names.contains(&n) {
                n.clone()
            } else if is_fn && std_sigs.contains_key(&n) {
                // a main-file function named like a std function: a new signature adds an
                // overload of the std function (as before modules); the same signature hides it
                let same = m.items.fns.iter().filter(|f| f.name == n).any(|f| std_sigs[&n].contains(&sig(f)));
                if same {
                    format!("{}{n}", crate::hir::MAIN_PREFIX)
                } else {
                    n.clone()
                }
            } else {
                format!("{}{n}", crate::hir::MAIN_PREFIX)
            };
            d.insert(n.clone(), Def { internal, private: private.contains(&n) });
        }
        defs.push(d);
    }
    let names: Vec<String> = mods.iter().map(|m| m.name.clone()).collect();
    let mut g = Globals { names, defs, members: HashMap::new(), aliases: HashMap::new() };

    // ---- each module's import scope
    let mut errors: Vec<FireflyError> = Vec::new();
    let mut scopes: Vec<ModScope> = Vec::new();
    for (mi, m) in mods.iter().enumerate() {
        let mut sc = ModScope { me: mi, ..Default::default() };
        for (imp, target, member) in &m.imports {
            let t = *target;
            let select = |sc: &mut ModScope, errors: &mut Vec<FireflyError>, n: &str, alias: &Option<String>, l: u32, c: u32| match g.defs[t].get(n) {
                None => errors.push(FireflyError::new(l, c, format!("module {} has no item named `{n}`", g.names[t]))),
                Some(d) if d.private && t != mi => errors.push(FireflyError::new(l, c, format!("`{n}` is private to module {}", g.names[t]))),
                Some(d) => {
                    index::global((l, c), n, &d.internal);
                    if let Some(a) = alias {
                        index::local_after((l, c), a, (l, c));
                        sc.aliased.insert(a.clone(), (l, c));
                    }
                    sc.selected.insert(alias.clone().unwrap_or_else(|| n.to_string()), d.internal.clone());
                }
            };
            match (&imp.form, member) {
                (ImportForm::Module(alias), Some(mem)) => select(&mut sc, &mut errors, mem, alias, imp.line, imp.col),
                (ImportForm::Module(alias), None) => {
                    let last = imp.path.rsplit('.').next().unwrap_or(&imp.path).to_string();
                    sc.aliases.insert(alias.clone().unwrap_or(last), t);
                    if alias.is_none() {
                        sc.aliases.insert(imp.path.clone(), t);
                    }
                }
                (ImportForm::Select(ns), _) => {
                    for (n, a, l, c) in ns {
                        select(&mut sc, &mut errors, n, a, *l, *c);
                    }
                }
                (ImportForm::All | ImportForm::File, _) => {
                    if !sc.wild.contains(&t) && t != mi {
                        sc.wild.push(t);
                    }
                }
            }
        }
        scopes.push(sc);
    }

    link_aliases(&mut g, &scopes, &mut mods, &mut errors);

    // ---- member names of every class/struct/interface (they shadow top-level names in methods)
    for c in &prelude.classes {
        let parent = c.parent.as_ref().and_then(|p| if let TyKind::Named(n, _) = &p.kind { Some(n.clone()) } else { None });
        let ms = c.fields.iter().map(|f| f.name.clone()).chain(c.methods.iter().map(|f| f.name.clone())).collect();
        g.members.insert(c.name.clone(), (ms, parent));
    }
    for (mi, m) in mods.iter().enumerate() {
        let mut rw = Rw::new(&g, &scopes[mi]);
        rw.quiet = true;
        for c in &m.items.classes {
            let me = rw.resolve(&c.name, 0, 0).unwrap_or(c.name.clone());
            let parent = c.parent.as_ref().and_then(|p| if let TyKind::Named(n, _) = &p.kind { rw.resolve_ty_name(n, 0, 0) } else { None }).map(|p| g.behind(&p));
            let ms = c.fields.iter().map(|f| f.name.clone()).chain(c.methods.iter().map(|f| f.name.clone())).collect();
            rw.new_members.push((me, ms, parent));
        }
        for s in &m.items.structs {
            let me = rw.resolve(&s.name, 0, 0).unwrap_or(s.name.clone());
            rw.new_members.push((me, s.fields.iter().map(|f| f.0.clone()).collect(), None));
        }
        for i in &m.items.interfaces {
            let me = rw.resolve(&i.name, 0, 0).unwrap_or(i.name.clone());
            rw.new_members.push((me, i.methods.iter().map(|f| f.name.clone()).collect(), None));
        }
        for im in &m.items.impls {
            if let TyKind::Named(n, _) = &im.self_ty.kind {
                let me = g.behind(&rw.resolve_ty_name(n, 0, 0).unwrap_or(n.clone()));
                rw.new_members.push((me, im.methods.iter().map(|f| f.name.clone()).collect(), None));
            }
        }
        let nm = std::mem::take(&mut rw.new_members);
        drop(rw);
        for (me, ms, parent) in nm {
            let e = g.members.entry(me).or_insert_with(|| (HashSet::new(), None));
            e.0.extend(ms);
            if parent.is_some() {
                e.1 = parent;
            }
        }
    }

    // ---- rewrite every module and merge
    let mut out = prelude;
    for (mi, m) in mods.iter_mut().enumerate() {
        let mut rw = Rw::new(&g, &scopes[mi]);
        if m.entry {
            // top-level variables of the main file are visible in its functions
            let mut top = Scope::new();
            for s in main.iter() {
                match &s.kind {
                    StmtKind::Decl { name, .. } => {
                        top.insert(name.clone(), (s.line, s.col));
                    }
                    StmtKind::DeclPat { pat, .. } => bind_names(pat, &mut top),
                    _ => {}
                }
            }
            rw.locals.push(top);
        }
        let mut items = std::mem::take(&mut m.items);
        rw.items(&mut items);
        if m.entry {
            // main's own statements see a top-level variable only from its declaration on
            rw.locals.pop();
            rw.locals.push(Scope::new());
            rw.stmts(main);
        }
        errors.extend(rw.errors);
        items.private.clear();
        items.imports.clear();
        out.merge(items);
    }
    index::items(&out);
    if errors.is_empty() {
        Ok(out)
    } else {
        errors.sort_by_key(|e| (e.line, e.col));
        errors.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.msg == b.msg);
        Err(errors)
    }
}

fn bind_names(p: &Pattern, out: &mut Scope) {
    match &p.kind {
        PatKind::Ident(n) => {
            out.insert(n.clone(), (p.line, p.col));
        }
        PatKind::Variant(_, ps) | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|x| bind_names(x, out)),
        PatKind::Field(_, p) => bind_names(p, out),
        _ => {}
    }
}

#[derive(Default)]
struct ModScope {
    me: usize,
    /// `import m.{X as Y}` / `import m.X`: name in this file -> internal name
    selected: HashMap<String, String>,
    /// the names after `as`, for the editor
    aliased: HashMap<String, Pos>,
    /// modules imported with `.*` or as a file path
    wild: Vec<usize>,
    /// module aliases (`physics`, `phys`, and the full path `game.physics`) -> module
    aliases: HashMap<String, usize>,
}

/// A call of a type is `new`.
fn new_obj(ty: ExprKind, args: Vec<Arg>) -> ExprKind {
    let ExprKind::TypeName(ty) = ty else { unreachable!("a type is called") };
    ExprKind::NewObj { ty, args }
}

struct Rw<'a> {
    g: &'a Globals,
    sc: &'a ModScope,
    locals: Vec<Scope>,
    tparams: Vec<Scope>,
    labels: Vec<(String, Pos)>,
    errors: Vec<FireflyError>,
    reported: HashSet<String>,
    quiet: bool,
    new_members: Vec<(String, HashSet<String>, Option<String>)>,
}

impl<'a> Rw<'a> {
    fn new(g: &'a Globals, sc: &'a ModScope) -> Self {
        Rw { g, sc, locals: Vec::new(), tparams: Vec::new(), labels: Vec::new(), errors: Vec::new(), reported: HashSet::new(), quiet: false, new_members: Vec::new() }
    }

    fn error(&mut self, line: u32, col: u32, msg: String) {
        if !self.quiet && self.reported.insert(format!("{line}:{col}:{msg}")) {
            self.errors.push(FireflyError::new(line, col, msg));
        }
    }

    fn is_local(&self, n: &str) -> bool {
        self.locals.iter().any(|s| s.contains_key(n))
    }

    fn is_tparam(&self, n: &str) -> bool {
        self.tparams.iter().any(|s| s.contains_key(n))
    }

    fn note_name(&self, at: Pos, n: &str, internal: &str) {
        match self.sc.aliased.get(n) {
            Some(d) if !self.g.defs[self.sc.me].contains_key(n) => index::local(at, *d),
            _ => index::global(at, n, internal),
        }
    }

    /// Note for the editor what the name `n` at `at` means: `internal` if a module defines it.
    fn note_ty(&self, at: Pos, n: &str, internal: &Option<String>) {
        match internal {
            Some(i) => self.note_name(at, n, i),
            None => {
                if let Some(d) = self.tparams.iter().rev().find_map(|s| s.get(n)) {
                    index::local(at, *d);
                }
            }
        }
    }

    /// The internal name of unqualified `n` in this module, if a module defines it.
    fn resolve(&mut self, n: &str, line: u32, col: u32) -> Option<String> {
        if let Some(d) = self.g.defs[self.sc.me].get(n) {
            return Some(d.internal.clone());
        }
        if let Some(i) = self.sc.selected.get(n) {
            return Some(i.clone());
        }
        let mut cands: Vec<(usize, String)> = Vec::new();
        for &w in &self.sc.wild {
            if let Some(d) = self.g.defs[w].get(n) {
                if !d.private && !cands.iter().any(|c| c.1 == d.internal) {
                    cands.push((w, d.internal.clone()));
                }
            }
        }
        match cands.len() {
            0 => None,
            1 => Some(cands.remove(0).1),
            _ => {
                let ms: Vec<String> = cands.iter().map(|c| self.g.names[c.0].clone()).collect();
                let list = if ms.len() == 2 { format!("{} and {}", ms[0], ms[1]) } else { ms.join(", ") };
                self.error(line, col, format!("`{n}` is defined in both {list}; import one explicitly (`import {}.{{{n}}}`) or use a qualified name", ms[0]));
                Some(cands.remove(0).1)
            }
        }
    }

    /// `prefix.member` where `prefix` names an imported module.
    fn qualified(&mut self, prefix: &str, member: &str, line: u32, col: u32) -> Option<String> {
        let Some(&t) = self.sc.aliases.get(prefix) else {
            self.error(line, col, format!("unknown module `{prefix}` in `{prefix}.{member}` (add `import {prefix}`)"));
            return None;
        };
        self.member_of(t, member, line, col)
    }

    fn member_of(&mut self, t: usize, member: &str, line: u32, col: u32) -> Option<String> {
        match self.g.defs[t].get(member) {
            None => {
                self.error(line, col, format!("module {} has no item named `{member}`", self.g.names[t]));
                None
            }
            Some(d) if d.private && t != self.sc.me => {
                self.error(line, col, format!("`{member}` is private to module {}", self.g.names[t]));
                None
            }
            Some(d) => Some(d.internal.clone()),
        }
    }

    /// `Shape.Circle`, `shapes.Shape.Circle`: a type and a name, not a module and a type.
    fn enum_value(&self, n: &str) -> bool {
        let Some((p, _)) = n.rsplit_once('.') else { return false };
        !self.sc.aliases.contains_key(p) && p.rsplit('.').next().unwrap_or("").starts_with(|c: char| c.is_uppercase())
    }

    /// A type name as written (`Body`, `physics.Body`).
    fn resolve_ty_name(&mut self, n: &str, line: u32, col: u32) -> Option<String> {
        if let Some((p, m)) = n.rsplit_once('.') {
            return self.qualified(p, m, line, col);
        }
        if self.is_tparam(n) {
            return None;
        }
        self.resolve(n, line, col)
    }

    /// Does `e` (`physics`, `game.physics`) name an imported module (and not a variable)?
    fn module_ref(&self, e: &Expr) -> Option<usize> {
        fn dotted(e: &Expr) -> Option<String> {
            match &e.kind {
                ExprKind::Ident(n) => Some(n.clone()),
                ExprKind::Field(b, s) => dotted(b).map(|d| format!("{d}.{s}")),
                _ => None,
            }
        }
        let d = dotted(e)?;
        let first = d.split('.').next().unwrap_or("");
        if self.is_local(first) || self.g.defs[self.sc.me].contains_key(first) {
            return None;
        }
        self.sc.aliases.get(&d).copied()
    }

    fn ty(&mut self, t: &mut TypeExpr) {
        let (line, col) = (t.line, t.col);
        match &mut t.kind {
            TyKind::Named(n, args) => {
                for a in args.iter_mut() {
                    self.ty(a);
                }
                let i = self.resolve_ty_name(&n.clone(), line, col);
                self.note_ty((line, col), n, &i);
                if let Some(i) = i {
                    *n = i;
                    self.short_name(t);
                }
            }
            TyKind::Array(e) => self.ty(e),
            TyKind::Fn(ps, r) => {
                for p in ps.iter_mut() {
                    self.ty(p);
                }
                self.ty(r);
            }
            TyKind::Tuple(ts) => {
                for x in ts.iter_mut() {
                    self.ty(x);
                }
            }
            TyKind::Unit(_) | TyKind::Infer => {}
        }
    }

    /// `t`, whose name is resolved, may be a short name: puts the type in its place.
    fn short_name(&mut self, t: &mut TypeExpr) {
        let (line, col) = (t.line, t.col);
        let TyKind::Named(n, args) = &t.kind else { return };
        let Some(a) = self.g.aliases.get(n) else { return };
        if a.params.len() != args.len() {
            let shown = crate::hir::shown_name(n);
            let msg = match a.params.len() {
                0 => format!("'{shown}' takes no types"),
                k => format!("'{shown}' needs {k} type(s): `{shown}<{}>`", a.params.join(", ")),
            };
            self.error(line, col, msg);
            t.kind = TyKind::Infer;
            return;
        }
        *t = fill(&a.ty, &a.params, args, line, col);
    }

    /// The same for all names in `t`.
    fn short_names(&mut self, t: &mut TypeExpr) {
        match &mut t.kind {
            TyKind::Named(_, args) => {
                args.iter_mut().for_each(|a| self.short_names(a));
                self.short_name(t);
            }
            TyKind::Array(e) => self.short_names(e),
            TyKind::Fn(ps, r) => {
                ps.iter_mut().for_each(|p| self.short_names(p));
                self.short_names(r);
            }
            TyKind::Tuple(ts) => ts.iter_mut().for_each(|x| self.short_names(x)),
            TyKind::Unit(_) | TyKind::Infer => {}
        }
    }

    /// What the resolved name `n` is in an expression: a short name becomes its type.
    fn name_expr(&mut self, n: String, line: u32, col: u32) -> ExprKind {
        let Some(a) = self.g.aliases.get(&n) else { return ExprKind::Ident(n) };
        let shown = crate::hir::shown_name(&n);
        if !a.params.is_empty() {
            self.error(line, col, format!("'{shown}' needs {} type(s): `{shown}<{}>`", a.params.len(), a.params.join(", ")));
            return ExprKind::Ident(n);
        }
        match &a.ty.kind {
            TyKind::Named(t, args) if args.is_empty() => ExprKind::Ident(t.clone()),
            TyKind::Named(..) => ExprKind::TypeName(TypeExpr { kind: a.ty.kind.clone(), line, col }),
            _ => {
                self.error(line, col, format!("'{shown}' is a short name for a type, and not a value"));
                ExprKind::Ident(n)
            }
        }
    }

    fn bound(&mut self, b: &mut String, line: u32, col: u32) {
        if let Some(i) = self.resolve_ty_name(&b.clone(), line, col) {
            *b = self.g.behind(&i);
        }
    }

    fn generics(&mut self, gs: &mut [GenericParam], line: u32, col: u32) {
        let set: Scope = gs.iter().map(|g| (g.name.clone(), (g.line, g.col))).collect();
        self.tparams.push(set);
        for g in gs.iter_mut() {
            for b in g.bounds.iter_mut() {
                self.bound(b, line, col);
            }
            for t in g.bound_types.iter_mut() {
                self.ty(t);
            }
        }
    }

    fn rename(&mut self, n: &mut String) {
        if let Some(d) = self.g.defs[self.sc.me].get(n.as_str()) {
            *n = d.internal.clone();
        }
    }

    fn items(&mut self, it: &mut Items) {
        let mut renamed_cs = Vec::new();
        for c in &it.c_structs {
            let mut n = c.clone();
            self.rename(&mut n);
            renamed_cs.push(n);
        }
        it.c_structs = renamed_cs;
        for f in it.fns.iter_mut() {
            self.rename(&mut f.name);
            self.func(f, None);
        }
        for x in it.externs.iter_mut() {
            self.rename(&mut x.item.name);
            self.func(&mut x.item, None);
        }
        for s in it.structs.iter_mut() {
            self.rename(&mut s.name);
            self.generics(&mut s.generics, s.line, s.col);
            for (_, t) in s.fields.iter_mut() {
                self.ty(t);
            }
            for e in s.notes.iter_mut().filter_map(|n| n.default.as_mut()) {
                self.expr(e);
            }
            for t in s.interfaces.iter_mut() {
                self.ty(t);
            }
            self.tparams.pop();
        }
        for e in it.enums.iter_mut() {
            self.rename(&mut e.name);
            self.generics(&mut e.generics, e.line, e.col);
            for v in e.variants.iter_mut() {
                for t in v.fields.iter_mut() {
                    self.ty(t);
                }
            }
            for t in e.interfaces.iter_mut() {
                self.ty(t);
            }
            self.tparams.pop();
        }
        for c in it.classes.iter_mut() {
            self.rename(&mut c.name);
            let members = self.g.members_of(&c.name);
            self.generics(&mut c.generics, c.line, c.col);
            if let Some(p) = &mut c.parent {
                self.ty(p);
            }
            for i in c.interfaces.iter_mut() {
                self.ty(i);
            }
            self.locals.push(members_scope(&members));
            for f in c.fields.iter_mut() {
                self.ty(&mut f.ty);
                if let Some(e) = &mut f.init {
                    self.expr(e);
                }
            }
            self.locals.pop();
            for m in c.methods.iter_mut().chain(c.ctors.iter_mut()) {
                self.func(m, Some(&members));
            }
            self.tparams.pop();
        }
        for i in it.interfaces.iter_mut() {
            self.rename(&mut i.name);
            let members = self.g.members_of(&i.name);
            self.generics(&mut i.generics, i.line, i.col);
            for e in i.extends.iter_mut() {
                self.ty(e);
            }
            for m in i.methods.iter_mut() {
                self.func(m, Some(&members));
            }
            self.tparams.pop();
        }
        for im in it.impls.iter_mut() {
            self.generics(&mut im.generics, im.line, im.col);
            self.ty(&mut im.self_ty);
            let members = match &im.self_ty.kind {
                TyKind::Named(n, _) => self.g.members_of(n),
                _ => HashSet::new(),
            };
            for m in im.methods.iter_mut() {
                self.func(m, Some(&members));
            }
            self.tparams.pop();
        }
        for c in it.consts.iter_mut() {
            self.rename(&mut c.name);
            if let Some(t) = &mut c.ty {
                self.ty(t);
            }
            self.expr(&mut c.init);
        }
    }

    fn func(&mut self, f: &mut FnItem, members: Option<&HashSet<String>>) {
        self.generics(&mut f.generics, f.line, f.col);
        if let Some(ms) = members {
            self.locals.push(members_scope(ms));
        }
        let mut ps = Scope::new();
        for p in f.params.iter_mut() {
            if let Some(t) = &mut p.ty {
                self.ty(t);
            }
            if let Some(d) = &mut p.default {
                self.expr(d);
            }
            ps.insert(p.name.clone(), (p.line, p.col));
            index::local_after((p.line, p.col), &p.name, (p.line, p.col));
        }
        self.ty(&mut f.ret);
        self.locals.push(ps);
        if let Some(b) = &mut f.body {
            self.block(b);
        }
        self.locals.pop();
        if members.is_some() {
            self.locals.pop();
        }
        self.tparams.pop();
    }

    fn block(&mut self, ss: &mut Vec<Stmt>) {
        self.locals.push(Scope::new());
        self.stmts(ss);
        self.locals.pop();
    }

    fn declare(&mut self, n: &str, at: Pos) {
        index::local_after(at, n, at);
        if let Some(s) = self.locals.last_mut() {
            s.insert(n.to_string(), at);
        }
    }

    fn stmts(&mut self, ss: &mut Vec<Stmt>) {
        for s in ss.iter_mut() {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        let at = (s.line, s.col);
        match &mut s.kind {
            StmtKind::Decl { ty, name, init } => {
                self.ty(ty);
                if let Some(e) = init {
                    self.expr(e);
                }
                let n = name.clone();
                self.declare(&n, at);
            }
            StmtKind::DeclPat { pat, init } => {
                self.expr(init);
                let mut b = Scope::new();
                self.pat(pat, &mut b);
                for (n, at) in b {
                    self.declare(&n, at);
                }
            }
            StmtKind::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            StmtKind::Expr(e) | StmtKind::Throw(e) | StmtKind::Return(Some(e)) => self.expr(e),
            StmtKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            StmtKind::For { var, start, end, body, .. } => {
                self.expr(start);
                self.expr(end);
                index::local_after(at, var, at);
                self.locals.push([(var.clone(), at)].into_iter().collect());
                self.block(body);
                self.locals.pop();
            }
            StmtKind::ForEach { vars, iter, body } => {
                self.expr(iter);
                vars.iter().for_each(|v| index::local_after(at, v, at));
                self.locals.push(vars.iter().map(|v| (v.clone(), at)).collect());
                self.block(body);
                self.locals.pop();
            }
            StmtKind::Labeled(name, inner) => {
                index::local_after(at, name, at);
                self.labels.push((name.clone(), at));
                self.stmt(inner);
                self.labels.pop();
            }
            StmtKind::Unsafe(b) => self.block(b),
            StmtKind::Try { body, catches, finally } => {
                self.block(body);
                for c in catches.iter_mut() {
                    if let Some(t) = &mut c.ty {
                        self.ty(t);
                    }
                    let at = (c.line, c.col);
                    index::local_after(at, &c.name, at);
                    self.locals.push([(c.name.clone(), at)].into_iter().collect());
                    self.block(&mut c.body);
                    self.locals.pop();
                }
                if let Some(f) = finally {
                    self.block(f);
                }
            }
            StmtKind::BreakTo(l) | StmtKind::ContinueTo(l) => {
                if let Some((_, d)) = self.labels.iter().rev().find(|x| x.0 == *l) {
                    index::local_after(at, l, *d);
                }
            }
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
        }
    }

    fn pat(&mut self, p: &mut Pattern, binds: &mut Scope) {
        let (line, col) = (p.line, p.col);
        match &mut p.kind {
            PatKind::Ident(n) => {
                // `(a, 1) | (1, a)`: one variable
                let first = *binds.entry(n.clone()).or_insert((line, col));
                index::local((line, col), first);
            }
            PatKind::Variant(path, subs) => {
                if path.len() > 2 {
                    // `shapes.Color.Red`
                    let last = path.pop().unwrap_or_default();
                    *path = vec![path.join("."), last];
                }
                if path.len() >= 2 {
                    let i = self.resolve_ty_name(&path[0].clone(), line, col);
                    self.note_ty((line, col), &path[0], &i);
                    if let Some(i) = i {
                        path[0] = self.g.behind(&i);
                    }
                }
                for s in subs.iter_mut() {
                    self.pat(s, binds);
                }
            }
            PatKind::Field(_, p) => self.pat(p, binds),
            PatKind::Tuple(ps) | PatKind::Or(ps) => {
                for s in ps.iter_mut() {
                    self.pat(s, binds);
                }
            }
            PatKind::Wild | PatKind::Int(_) | PatKind::Float(_) | PatKind::Bool(_) | PatKind::Str(_) | PatKind::Range(..) => {}
        }
    }

    fn args(&mut self, args: &mut [Arg]) {
        for a in args.iter_mut() {
            self.expr(&mut a.value);
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        let (line, col) = (e.line, e.col);
        // `module.item` / `module.func(args)`
        let qualified_member = match &e.kind {
            ExprKind::Field(b, n) | ExprKind::MethodCall { recv: b, name: n, .. } => self.module_ref(b).map(|t| (t, n.clone())),
            _ => None,
        };
        if let Some((t, n)) = qualified_member {
            let internal = self.member_of(t, &n, line, col);
            if let Some(i) = &internal {
                index::global((line, col), &n, i);
            }
            let internal = internal.unwrap_or(n);
            let ident = Expr { kind: self.name_expr(internal, line, col), line, col };
            let old = std::mem::replace(&mut e.kind, ExprKind::Bool(false));
            e.kind = match old {
                ExprKind::MethodCall { args, .. } if matches!(ident.kind, ExprKind::TypeName(_)) => new_obj(ident.kind, args),
                ExprKind::MethodCall { args, .. } => ExprKind::Call { callee: Box::new(ident), args },
                _ => ident.kind,
            };
            if let ExprKind::Call { args, .. } | ExprKind::NewObj { args, .. } = &mut e.kind {
                self.args(args);
            }
            return;
        }
        match &mut e.kind {
            ExprKind::Ident(n) => {
                if let Some(d) = self.locals.iter().rev().find_map(|s| s.get(n.as_str())) {
                    index::local((line, col), *d);
                } else if let Some(i) = self.resolve(&n.clone(), line, col) {
                    self.note_name((line, col), n, &i);
                    e.kind = self.name_expr(i, line, col);
                }
            }
            ExprKind::Path(segs) => {
                if !segs.is_empty() && !self.is_local(&segs[0]) {
                    let i = self.resolve_ty_name(&segs[0].clone(), line, col);
                    self.note_ty((line, col), &segs[0], &i);
                    if let Some(i) = i {
                        segs[0] = self.g.behind(&i);
                    }
                }
            }
            ExprKind::Int(_) | ExprKind::Char(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Super | ExprKind::UnitRef(_) => {}
            ExprKind::Interp(parts) => {
                for p in parts.iter_mut() {
                    if let InterpPart::Expr(x, _) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Field(x, _) => self.expr(x),
            // `shape is Shape.Circle`, for `Shape` of any module (see `check_is`)
            ExprKind::Is(x, TypeExpr { kind: TyKind::Named(n, args), line, col }) if args.is_empty() && self.enum_value(n) => {
                self.expr(x);
                let (p, m) = n.rsplit_once('.').map(|(p, m)| (p.to_string(), m.to_string())).unwrap();
                let i = self.resolve_ty_name(&p, *line, *col);
                self.note_ty((*line, *col), &p, &i);
                *n = format!("{}.{m}", self.g.behind(&i.unwrap_or(p)));
            }
            ExprKind::Is(x, t) | ExprKind::As(x, t) => {
                self.expr(x);
                self.ty(t);
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                self.args(args);
                if matches!(callee.kind, ExprKind::TypeName(_)) {
                    // `Names()` for `type Names = List<string>`
                    let ty = std::mem::replace(&mut callee.kind, ExprKind::Super);
                    e.kind = new_obj(ty, std::mem::take(args));
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(recv);
                self.args(args);
            }
            ExprKind::Slice { base, lo, hi, .. } => {
                self.expr(base);
                if let Some(x) = lo {
                    self.expr(x);
                }
                if let Some(x) = hi {
                    self.expr(x);
                }
            }
            ExprKind::NewArray { elem, len } => {
                self.ty(elem);
                self.expr(len);
            }
            ExprKind::NewObj { ty, args } => {
                self.ty(ty);
                self.args(args);
            }
            ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => {
                for x in xs.iter_mut() {
                    self.expr(x);
                }
            }
            ExprKind::Lambda { params, body } => {
                let mut ps = Scope::new();
                for p in params.iter_mut() {
                    index::local((p.line, p.col), (p.line, p.col));
                    if let Some(t) = &mut p.ty {
                        self.ty(t);
                    }
                    ps.insert(p.name.clone(), (p.line, p.col));
                }
                self.locals.push(ps);
                match body {
                    LambdaBody::Expr(b) => self.expr(b),
                    LambdaBody::Block(ss) => self.block(ss),
                }
                self.locals.pop();
            }
            ExprKind::If { cond, then_b, else_b } => {
                self.expr(cond);
                self.block(then_b);
                if let Some(b) = else_b {
                    self.block(b);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms.iter_mut() {
                    let mut b = Scope::new();
                    self.pat(&mut a.pat, &mut b);
                    self.locals.push(b);
                    if let Some(gd) = &mut a.guard {
                        self.expr(gd);
                    }
                    self.block(&mut a.body);
                    self.locals.pop();
                }
            }
            ExprKind::UnitLit { value, .. } => self.expr(value),
            ExprKind::TypeName(t) => self.ty(t),
        }
    }
}
