//! Catchable runtime errors: moves the bodies of `try` blocks that can catch one into functions
//! of their own.
//!
//! A runtime error (bad index, division by zero, `panic`, ...) in a `try` has to jump out of
//! whatever is running to the `catch`. The runtime can do that for a closure it was asked to run
//! (`firefly_catch`, rt/src/recover.rs), so the body becomes one. The checker (check/exc.rs)
//! marks such a body as `while <TryMark>(fault) { body; break }` and makes sure that every way
//! out of it (`return`, `break`, `throw`) is a break of that loop, so the body can move as it is.
//!
//! Variables of the function that the body assigns must be seen by both sides: each moves to a
//! one-element array. The others are passed by value, as in any closure.
//!
//! Runs on the checked program, before the optimizers. A function without such a `try` is not
//! touched.

use crate::gpromote::{stmts, stmts_mut};
use crate::hir::*;
use std::collections::{BTreeMap, BTreeSet};

fn ex(kind: TK, ty: Ty, line: u32) -> TExpr {
    TExpr { kind, ty, line }
}

fn mark(s: &TStmt) -> Option<usize> {
    match s {
        TStmt::While(TExpr { kind: TK::Intr(Intr::TryMark, a), .. }, _) => match a[0].kind {
            TK::Var(v) => Some(v),
            _ => None,
        },
        _ => None,
    }
}

pub fn outline(prog: &mut Program) {
    let mut i = 0;
    while i < prog.funcs.len() {
        // one region at a time, outermost first; nested ones are found in the new function
        while outline_one(prog, i) {}
        i += 1;
    }
}

#[derive(Default)]
struct Use {
    /// variables declared (let, loop variable, pattern)
    decl: BTreeSet<usize>,
    /// variables read or written
    used: BTreeSet<usize>,
    /// variables assigned, including fields of value-type variables
    set: BTreeSet<usize>,
}

fn pat_vars(p: &TPatN, out: &mut BTreeSet<usize>) {
    match &p.pat {
        TPat::Bind(v) => {
            out.insert(*v);
        }
        TPat::Variant { fields, .. } | TPat::Tuple(fields) => fields.iter().for_each(|f| pat_vars(f, out)),
        _ => {}
    }
}

/// The variable whose storage `SetField` on `e` changes, for value types.
fn root_var(e: &TExpr) -> Option<usize> {
    match &e.kind {
        TK::Var(v) => Some(*v),
        TK::Field(o, _) => root_var(o),
        _ => None,
    }
}

fn uses(ss: &mut [TStmt]) -> Use {
    let mut u = Use::default();
    stmts(ss, &mut |s| match s {
        TStmt::Let(v, _) => {
            u.decl.insert(*v);
        }
        TStmt::Set(v, _) => {
            u.set.insert(*v);
        }
        TStmt::For { var, .. } => {
            u.decl.insert(*var);
        }
        TStmt::SetField { obj, .. } => {
            if let Some(v) = root_var(obj) {
                u.set.insert(v);
            }
        }
        _ => {}
    });
    let (mut used, mut decl) = (BTreeSet::new(), BTreeSet::new());
    stmts_mut(ss, &mut |e| match &e.kind {
        TK::Var(v) => {
            used.insert(*v);
        }
        TK::Match { arms, .. } => arms.iter().for_each(|a| pat_vars(&a.pat, &mut decl)),
        _ => {}
    });
    u.used = used;
    u.used.extend(u.set.iter().copied());
    u.decl.extend(decl);
    u
}

/// Take the first marked loop out of `ss` (searching inside expressions too), leaving `break`
/// in its place, and return it with its fault variable.
fn take_region(ss: &mut Vec<TStmt>) -> Option<(usize, Vec<TStmt>)> {
    let mut found = None;
    visit_lists(ss, &mut |list| {
        if found.is_some() {
            return;
        }
        for s in list.iter_mut() {
            if let Some(v) = mark(s) {
                if let TStmt::While(c, b) = s {
                    c.kind = TK::Bool(true);
                    found = Some((v, std::mem::take(b)));
                    // where the call goes; no other `Set` of this shape exists
                    *s = TStmt::Set(v, ex(TK::Intr(Intr::TryMark, vec![]), Ty::Bool, 0));
                    return;
                }
            }
        }
    });
    found
}

/// Every statement list, outer ones first.
fn visit_lists(ss: &mut Vec<TStmt>, f: &mut dyn FnMut(&mut Vec<TStmt>)) {
    f(ss);
    for s in ss.iter_mut() {
        match s {
            TStmt::While(c, b) => {
                expr_lists(c, f);
                visit_lists(b, f);
            }
            TStmt::For { start, end, body, .. } => {
                expr_lists(start, f);
                expr_lists(end, f);
                visit_lists(body, f);
            }
            TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => expr_lists(e, f),
            TStmt::SetIndex { arr, idx, val, .. } => {
                expr_lists(arr, f);
                expr_lists(idx, f);
                expr_lists(val, f);
            }
            TStmt::SetField { obj, val, .. } => {
                expr_lists(obj, f);
                expr_lists(val, f);
            }
            _ => {}
        }
    }
}

fn expr_lists(e: &mut TExpr, f: &mut dyn FnMut(&mut Vec<TStmt>)) {
    if let TK::Block(ss, _) = &mut e.kind {
        visit_lists(ss, f);
    }
    for c in crate::gpromote::kids_mut(e) {
        expr_lists(c, f);
    }
}

fn outline_one(prog: &mut Program, fi: usize) -> bool {
    let mut body = std::mem::take(&mut prog.funcs[fi].body);
    let Some((fault, mut region)) = take_region(&mut body) else {
        prog.funcs[fi].body = body;
        return false;
    };
    let mut var_tys = prog.funcs[fi].var_tys.clone();
    let params: BTreeSet<usize> = prog.funcs[fi].params.iter().copied().collect();
    let inner = uses(&mut region);
    let mut outer = uses(&mut body);
    outer.used.extend(&params);
    outer.used.extend(&outer.decl.clone());
    let line = region.iter().map(crate::gpromote::first_line).find(|&l| l != 0).unwrap_or(0);

    // shared variables: known to both sides
    let shared: Vec<usize> = inner.used.iter().copied().filter(|v| !inner.decl.contains(v) && outer.used.contains(v)).collect();
    // those the body assigns live in cells; the cell of a loop variable is copied back to it
    let mut cells: BTreeMap<usize, usize> = BTreeMap::new();
    for &v in shared.iter().filter(|v| inner.set.contains(v)) {
        if matches!(var_tys[v], Ty::Void | Ty::Never) {
            continue;
        }
        var_tys.push(Ty::Array(Box::new(var_tys[v].clone())));
        cells.insert(v, var_tys.len() - 1);
    }
    let mut cx = Cells { cells: &cells, var_tys: &mut var_tys, loops: Vec::new() };
    cx.list(&mut region);
    cx.list(&mut body);

    // the new function: environment -> locals, then the body
    let env = var_tys.len();
    var_tys.push(Ty::Int);
    let mut captures = Vec::new();
    let mut fbody = Vec::new();
    for &v in &shared {
        let c = cells.get(&v).copied().unwrap_or(v);
        let t = var_tys[c].clone();
        if matches!(t, Ty::Void | Ty::Never) {
            continue;
        }
        let load = ex(TK::Intr(Intr::EnvLoad(captures.len()), vec![ex(TK::Var(env), Ty::Int, line)]), t.clone(), line);
        fbody.push(TStmt::Let(c, Some(load)));
        captures.push(ex(TK::Var(c), t, line));
    }
    fbody.push(TStmt::While(ex(TK::Bool(true), Ty::Bool, line), region));
    let new = prog.funcs.len();

    // allocate the cells on entry, parameters with their value
    let mut head = Vec::new();
    for (&v, &c) in &cells {
        let len = ex(TK::Int(1), Ty::Int, line);
        head.push(TStmt::Let(c, Some(ex(TK::Intr(Intr::ArrNew, vec![len]), var_tys[c].clone(), line))));
        if params.contains(&v) {
            head.push(set_cell(c, &var_tys, ex(TK::Var(v), var_tys[v].clone(), line), line));
        }
    }
    head.append(&mut body);

    // and call it where the region was
    let clo = ex(TK::MakeClosure { func: new, captures }, Ty::Fn(vec![], Box::new(Ty::Void)), line);
    let mut call = Some(ex(TK::Intr(Intr::Rt("firefly_catch", false), vec![clo]), Ty::Bool, line));
    visit_lists(&mut head, &mut |list| {
        for s in list.iter_mut() {
            if let TStmt::Set(v, e) = s {
                if *v == fault && matches!(e.kind, TK::Intr(Intr::TryMark, _)) {
                    if let Some(c) = call.take() {
                        *e = c;
                    }
                }
            }
        }
    });

    let d = &mut prog.dbg;
    let name = d.fn_names.get(fi).cloned().unwrap_or_else(|| prog.funcs[fi].name.clone());
    d.fn_names.resize(new, String::new());
    d.fn_names.push(name);
    d.fn_lines.resize(new, 0);
    d.fn_lines.push(line);
    let mut names = d.var_names.get(fi).cloned().unwrap_or_default();
    names.resize(var_tys.len(), String::new());
    d.var_names.resize(new, Vec::new());
    d.var_names.push(names.clone());
    if let Some(n) = d.var_names.get_mut(fi) {
        *n = names;
    }
    let f = &mut prog.funcs[fi];
    f.body = head;
    f.var_tys = var_tys.clone();
    prog.funcs.push(TFunc { name: "try".into(), params: vec![env], ret: Ty::Void, body: fbody, var_tys });
    true
}

fn cell_place(c: usize, var_tys: &[Ty], line: u32) -> TExpr {
    let at = ex(TK::Var(c), var_tys[c].clone(), line);
    let zero = ex(TK::InBounds(Box::new(ex(TK::Int(0), Ty::Int, line))), Ty::Int, line);
    let Ty::Array(t) = &var_tys[c] else { unreachable!("cells are arrays") };
    ex(TK::Index(Box::new(at), Box::new(zero)), (**t).clone(), line)
}

fn set_cell(c: usize, var_tys: &[Ty], val: TExpr, line: u32) -> TStmt {
    let zero = ex(TK::InBounds(Box::new(ex(TK::Int(0), Ty::Int, line))), Ty::Int, line);
    TStmt::SetIndex { arr: ex(TK::Var(c), var_tys[c].clone(), line), idx: zero, op: None, val, line }
}

/// Replaces variables by their cells.
struct Cells<'a> {
    cells: &'a BTreeMap<usize, usize>,
    var_tys: &'a mut Vec<Ty>,
    /// enclosing `for` loops whose variable has a cell: (variable, the loop's own counter)
    loops: Vec<(usize, usize)>,
}

impl Cells<'_> {
    fn list(&mut self, ss: &mut Vec<TStmt>) {
        for mut s in std::mem::take(ss) {
            match &mut s {
                TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => self.expr(e),
                TStmt::SetIndex { arr, idx, val, .. } => {
                    self.expr(arr);
                    self.expr(idx);
                    self.expr(val);
                }
                TStmt::SetField { obj, val, .. } => {
                    self.expr(obj);
                    self.expr(val);
                }
                TStmt::While(c, b) => {
                    self.expr(c);
                    self.list(b);
                }
                TStmt::For { var, start, end, body, .. } => {
                    self.expr(start);
                    self.expr(end);
                    if let Some(&c) = self.cells.get(var) {
                        // count in a fresh variable; the body sees the cell
                        let own = self.fresh(self.var_tys[*var].clone());
                        self.loops.push((*var, own));
                        self.list(body);
                        self.loops.pop();
                        let v = ex(TK::Var(own), self.var_tys[own].clone(), start.line);
                        body.insert(0, set_cell(c, self.var_tys, v, start.line));
                        *var = own;
                    } else {
                        self.list(body);
                    }
                }
                _ => {}
            }
            let line = crate::gpromote::first_line(&s);
            match s {
                TStmt::Let(v, init) if self.cells.contains_key(&v) => {
                    let init = init.unwrap_or_else(|| {
                        let z = self.fresh(self.var_tys[v].clone());
                        ss.push(TStmt::Let(z, None));
                        ex(TK::Var(z), self.var_tys[z].clone(), line)
                    });
                    ss.push(set_cell(self.cells[&v], self.var_tys, init, line));
                }
                TStmt::Set(_, TExpr { kind: TK::Intr(Intr::TryMark, _), .. }) => {
                    ss.push(s);
                    self.sync_loops(ss, line);
                }
                TStmt::Set(v, e) if self.cells.contains_key(&v) => {
                    ss.push(set_cell(self.cells[&v], self.var_tys, e, line));
                    self.sync_loops(ss, line);
                }
                s => ss.push(s),
            }
        }
    }

    /// Assigning a loop variable moves the loop: copy changed cells back to the counters.
    fn sync_loops(&mut self, ss: &mut Vec<TStmt>, line: u32) {
        for &(v, own) in &self.loops {
            ss.push(TStmt::Set(own, cell_place(self.cells[&v], self.var_tys, line)));
        }
    }

    fn fresh(&mut self, t: Ty) -> usize {
        self.var_tys.push(t);
        self.var_tys.len() - 1
    }

    fn expr(&mut self, e: &mut TExpr) {
        match &mut e.kind {
            TK::Var(v) => {
                if let Some(&c) = self.cells.get(v) {
                    *e = cell_place(c, self.var_tys, e.line);
                }
                return;
            }
            TK::Block(ss, _) => self.list(ss),
            TK::Match { arms, .. } => {
                for a in arms.iter_mut() {
                    let mut vars = BTreeSet::new();
                    pat_vars(&a.pat, &mut vars);
                    let boxed: Vec<usize> = vars.into_iter().filter(|v| self.cells.contains_key(v)).collect();
                    if boxed.is_empty() {
                        continue;
                    }
                    // bind as before, then copy into the cell before the guard and the body
                    let line = a.body.line;
                    let copy: Vec<TStmt> = boxed.iter().map(|&v| set_cell(self.cells[&v], self.var_tys, ex(TK::Var(v), self.var_tys[v].clone(), line), line)).collect();
                    let first = if let Some(g) = &mut a.guard { g } else { &mut a.body };
                    let old = std::mem::replace(first, ex(TK::Unit, Ty::Void, line));
                    let ty = old.ty.clone();
                    // the copies read the pattern's variables themselves, so they are added last
                    let mut old = old;
                    self.expr(&mut old);
                    *first = ex(TK::Block(copy, Box::new(old)), ty, line);
                    if a.guard.is_some() {
                        self.expr(&mut a.body);
                    }
                }
                let TK::Match { scrut, arms } = &mut e.kind else { unreachable!() };
                self.expr(scrut);
                for a in arms.iter_mut() {
                    let mut vars = BTreeSet::new();
                    pat_vars(&a.pat, &mut vars);
                    if vars.iter().any(|v| self.cells.contains_key(v)) {
                        continue; // done above
                    }
                    if let Some(g) = &mut a.guard {
                        self.expr(g);
                    }
                    self.expr(&mut a.body);
                }
                return;
            }
            _ => {}
        }
        for c in crate::gpromote::kids_mut(e) {
            self.expr(c);
        }
    }
}
