//! Functions with `yield`: turns their code into one that can stop and go on later.
//!
//! The parser wraps the body of such a function in a lambda `(__Generator<T> __g) -> { ... }`
//! that is called again for every value (see `__Generator` in std/core.ffx). Here that lambda
//! is cut into pieces at each `yield`, and at the loops and branches around one:
//!
//!     while (true) {
//!         if (state == 0) { ...; state = 1 }
//!         else if (state == 1) { __g.value = x; __g.state = 2; return true }
//!         ...
//!     }
//!
//! Variables that more than one piece uses live in a tuple that `__g` keeps between calls;
//! all others stay ordinary local variables. Loops without a `yield` in them are not cut, so
//! they run at full speed.
//!
//! Runs on the checked program before the passes that change it.

use crate::ast::BinOp;
use crate::error::{FireflyError, Result};
use crate::gpromote::{kids, stmts, stmts_mut};
use crate::hir::*;
use std::collections::{HashMap, HashSet};

pub fn lower(prog: &mut Program) -> Result<()> {
    for i in 0..prog.funcs.len() {
        if !prog.funcs[i].body.iter().any(yields) {
            continue;
        }
        let f = &mut prog.funcs[i];
        let g = f.params[1];
        let gty = f.var_tys[g].clone();
        let Some(AdtInfo::Struct { fields, .. }) = prog.adts.get(&gty) else {
            return Err(FireflyError::new(0, 0, "a generator has lost its type (this is a mistake in Firefly, please report it)"));
        };
        let field = |n: &str| fields.iter().position(|(f, _)| f == n).unwrap_or(0);
        let ids = Ids { g, gty, state: field("state"), locals: field("locals"), value: field("value") };
        function(f, ids)?;
    }
    Ok(())
}

struct Ids {
    g: usize,
    gty: Ty,
    state: usize,
    locals: usize,
    value: usize,
}

fn yields(s: &TStmt) -> bool {
    let e = |e: &TExpr| expr_yields(e);
    match s {
        TStmt::Let(_, Some(x)) | TStmt::Set(_, x) | TStmt::SetGlobal(_, x) | TStmt::Expr(x) | TStmt::Return(Some(x)) => e(x),
        TStmt::SetIndex { arr, idx, val, .. } => e(arr) || e(idx) || e(val),
        TStmt::SetField { obj, val, .. } => e(obj) || e(val),
        TStmt::While(c, b) => e(c) || b.iter().any(yields),
        TStmt::For { start, end, body, .. } => e(start) || e(end) || body.iter().any(yields),
        _ => false,
    }
}

fn expr_yields(e: &TExpr) -> bool {
    matches!(e.kind, TK::Intr(Intr::Yield, _)) || matches!(&e.kind, TK::Block(ss, _) if ss.iter().any(yields)) || kids(e).into_iter().any(expr_yields)
}

/// Does this statement leave a loop around it? (`depth`: loops inside the statement itself.)
fn leaves(s: &TStmt, depth: usize) -> bool {
    match s {
        TStmt::Break | TStmt::Continue => depth == 0,
        TStmt::BreakN(n) | TStmt::ContinueN(n) => *n >= depth,
        TStmt::While(c, b) => expr_leaves(c, depth) || b.iter().any(|s| leaves(s, depth + 1)),
        TStmt::For { start, end, body, .. } => expr_leaves(start, depth) || expr_leaves(end, depth) || body.iter().any(|s| leaves(s, depth + 1)),
        TStmt::Let(_, Some(x)) | TStmt::Set(_, x) | TStmt::SetGlobal(_, x) | TStmt::Expr(x) | TStmt::Return(Some(x)) => expr_leaves(x, depth),
        TStmt::SetIndex { arr, idx, val, .. } => expr_leaves(arr, depth) || expr_leaves(idx, depth) || expr_leaves(val, depth),
        TStmt::SetField { obj, val, .. } => expr_leaves(obj, depth) || expr_leaves(val, depth),
        _ => false,
    }
}

fn expr_leaves(e: &TExpr, depth: usize) -> bool {
    matches!(&e.kind, TK::Block(ss, _) if ss.iter().any(|s| leaves(s, depth))) || kids(e).into_iter().any(|k| expr_leaves(k, depth))
}

fn int(v: i64, line: u32) -> TExpr {
    TExpr { kind: TK::Int(v), ty: Ty::Int, line }
}

fn var(v: usize, ty: &Ty, line: u32) -> TExpr {
    TExpr { kind: TK::Var(v), ty: ty.clone(), line }
}

fn bin(op: BinOp, a: TExpr, b: TExpr, ty: Ty) -> TExpr {
    let line = a.line;
    TExpr { kind: TK::Bin(op, Box::new(a), Box::new(b)), ty, line }
}

fn block(ss: Vec<TStmt>, v: TExpr) -> TExpr {
    let (ty, line) = (v.ty.clone(), v.line);
    TExpr { kind: TK::Block(ss, Box::new(v)), ty, line }
}

struct Cut<'a> {
    ids: &'a Ids,
    tys: &'a mut Vec<Ty>,
    /// local variable with the number of the piece to run next
    next: usize,
    pieces: Vec<Vec<TStmt>>,
    cur: usize,
    /// (where `continue` goes, where `break` goes) of each cut loop around
    loops: Vec<(usize, usize)>,
}

impl Cut<'_> {
    fn piece(&mut self) -> usize {
        self.pieces.push(Vec::new());
        self.pieces.len() - 1
    }
    fn put(&mut self, s: TStmt) {
        self.pieces[self.cur].push(s);
    }
    fn go(&mut self, to: usize, line: u32) {
        self.put(TStmt::Set(self.next, int(to as i64, line)));
    }
    fn new_var(&mut self, t: Ty) -> usize {
        self.tys.push(t);
        self.tys.len() - 1
    }

    fn stmts(&mut self, ss: Vec<TStmt>) -> Result<()> {
        for s in ss {
            self.stmt(s)?;
        }
        Ok(())
    }

    fn stmt(&mut self, s: TStmt) -> Result<()> {
        let line = crate::gpromote::first_line(&s);
        if !yields(&s) && (self.loops.is_empty() || !leaves(&s, 0)) {
            self.put(s);
            return Ok(());
        }
        match s {
            TStmt::Break | TStmt::Continue | TStmt::BreakN(_) | TStmt::ContinueN(_) => {
                let (n, brk) = match s {
                    TStmt::Break => (0, true),
                    TStmt::Continue => (0, false),
                    TStmt::BreakN(n) => (n, true),
                    TStmt::ContinueN(n) => (n, false),
                    _ => unreachable!(),
                };
                let (cont, end) = self.loops[self.loops.len() - 1 - n];
                self.go(if brk { end } else { cont }, line);
                // what follows never runs
                self.cur = self.piece();
            }
            TStmt::While(c, body) => {
                let (head, inner, end) = (self.piece(), self.piece(), self.piece());
                self.go(head, line);
                self.cur = head;
                self.branch(c, inner, end)?;
                self.cur = inner;
                self.loops.push((head, end));
                self.stmts(body)?;
                self.loops.pop();
                self.go(head, line);
                self.cur = end;
            }
            TStmt::For { var: v, start, end: e, inclusive, step, body } => {
                let last = self.new_var(Ty::Int);
                self.put(TStmt::Let(v, Some(start)));
                self.put(TStmt::Let(last, Some(e)));
                let (head, inner, cont, end) = (self.piece(), self.piece(), self.piece(), self.piece());
                self.go(head, line);
                self.cur = head;
                let op = match (step > 0, inclusive) {
                    (true, false) => BinOp::Lt,
                    (true, true) => BinOp::Le,
                    (false, false) => BinOp::Gt,
                    (false, true) => BinOp::Ge,
                };
                let vty = self.tys[v].clone();
                self.branch(bin(op, var(v, &vty, line), var(last, &Ty::Int, line), Ty::Bool), inner, end)?;
                self.cur = inner;
                self.loops.push((cont, end));
                self.stmts(body)?;
                self.loops.pop();
                self.go(cont, line);
                self.cur = cont;
                self.put(TStmt::Set(v, bin(BinOp::Add, var(v, &vty, line), int(step, line), vty.clone())));
                self.go(head, line);
                self.cur = end;
            }
            TStmt::Expr(e) => self.expr(e)?,
            _ => return self.misplaced(line),
        }
        Ok(())
    }

    /// A statement-like expression with a `yield` (or a jump) in it.
    fn expr(&mut self, e: TExpr) -> Result<()> {
        let line = e.line;
        match e.kind {
            TK::Intr(Intr::Yield, mut args) => {
                let v = args.pop().unwrap();
                if expr_yields(&v) {
                    return self.misplaced(line);
                }
                let after = self.piece();
                let g = || var(self.ids.g, &self.ids.gty, line);
                let ss = [
                    TStmt::SetField { obj: g(), idx: self.ids.value, val: v },
                    TStmt::SetField { obj: g(), idx: self.ids.state, val: int(after as i64, line) },
                    TStmt::Return(Some(TExpr { kind: TK::Bool(true), ty: Ty::Bool, line })),
                ];
                self.pieces[self.cur].extend(ss);
                self.cur = after;
            }
            TK::Block(ss, v) => {
                self.stmts(ss)?;
                self.stmt(TStmt::Expr(*v))?;
            }
            TK::If(c, a, b) => {
                let (yes, no, end) = (self.piece(), self.piece(), self.piece());
                self.branch(*c, yes, no)?;
                for (at, x) in [(yes, *a), (no, *b)] {
                    self.cur = at;
                    self.stmt(TStmt::Expr(x))?;
                    self.go(end, line);
                }
                self.cur = end;
            }
            TK::Match { scrut, mut arms } => {
                if expr_yields(&scrut) || arms.iter().any(|a| a.guard.as_ref().is_some_and(expr_yields)) {
                    return self.misplaced(line);
                }
                // the match itself only chooses the piece
                let end = self.piece();
                let mut bodies = Vec::new();
                for a in arms.iter_mut() {
                    let at = self.piece();
                    // names in the pattern are copied to variables that can outlive this piece
                    let mut names = Vec::new();
                    binds(&mut a.pat, &mut |v, ty| {
                        let new = {
                            self.tys.push(ty.clone());
                            self.tys.len() - 1
                        };
                        names.push((std::mem::replace(v, new), new, ty.clone()));
                    });
                    if let Some(g) = &mut a.guard {
                        rename(g, &names);
                    }
                    let copy = names.iter().map(|(old, new, t)| TStmt::Let(*old, Some(var(*new, t, line)))).collect();
                    bodies.push((at, std::mem::replace(&mut a.body, block(copy, int(at as i64, line)))));
                }
                self.put(TStmt::Set(self.next, TExpr { kind: TK::Match { scrut, arms }, ty: Ty::Int, line }));
                for (at, b) in bodies {
                    self.cur = at;
                    self.stmt(TStmt::Expr(b))?;
                    self.go(end, line);
                }
                self.cur = end;
            }
            _ => return self.misplaced(line),
        }
        Ok(())
    }

    fn branch(&mut self, c: TExpr, yes: usize, no: usize) -> Result<()> {
        if expr_yields(&c) {
            return self.misplaced(c.line);
        }
        let line = c.line;
        let pick = TExpr { kind: TK::If(Box::new(c), Box::new(int(yes as i64, line)), Box::new(int(no as i64, line))), ty: Ty::Int, line };
        self.put(TStmt::Set(self.next, pick));
        Ok(())
    }

    fn misplaced(&self, line: u32) -> Result<()> {
        Err(FireflyError::new(line, 1, "`yield` is a statement: it can't be part of another expression"))
    }
}

fn binds(p: &mut TPatN, f: &mut dyn FnMut(&mut usize, &Ty)) {
    let ty = p.ty.clone();
    match &mut p.pat {
        TPat::Bind(v) => f(v, &ty),
        TPat::Variant { fields, .. } | TPat::Tuple(fields) => fields.iter_mut().for_each(|x| binds(x, f)),
        _ => {}
    }
}

fn rename(e: &mut TExpr, names: &[(usize, usize, Ty)]) {
    let mut s = [TStmt::Expr(std::mem::replace(e, int(0, 0)))];
    stmts_mut(&mut s, &mut |x| {
        if let TK::Var(v) = &mut x.kind {
            if let Some((_, new, _)) = names.iter().find(|(old, _, _)| old == v) {
                *v = *new;
            }
        }
    });
    let [TStmt::Expr(x)] = s else { unreachable!() };
    *e = x;
}

/// The variables a piece mentions.
fn mentions(ss: &mut [TStmt], out: &mut HashSet<usize>) {
    stmts(ss, &mut |s| match s {
        TStmt::Let(v, _) | TStmt::Set(v, _) | TStmt::For { var: v, .. } => {
            out.insert(*v);
        }
        _ => {}
    });
    stmts_mut(ss, &mut |e| {
        if let TK::Var(v) = e.kind {
            out.insert(v);
        }
    });
}

/// Assignments to kept variables become assignments to their place in the tuple.
fn keep_sets(ss: &mut Vec<TStmt>, slot: &HashMap<usize, usize>, tup: usize, tup_ty: &Ty, tys: &mut Vec<Ty>) {
    let mut out = Vec::with_capacity(ss.len());
    for mut s in std::mem::take(ss) {
        match &mut s {
            TStmt::While(_, b) | TStmt::For { body: b, .. } => keep_sets(b, slot, tup, tup_ty, tys),
            _ => {}
        }
        match s {
            TStmt::Let(v, Some(e)) | TStmt::Set(v, e) if slot.contains_key(&v) => {
                let line = e.line;
                out.push(TStmt::SetField { obj: var(tup, tup_ty, line), idx: slot[&v], val: e });
            }
            TStmt::Let(v, None) if slot.contains_key(&v) => {
                let t = tys[v].clone();
                tys.push(t.clone());
                let tmp = tys.len() - 1;
                out.push(TStmt::Let(tmp, None));
                out.push(TStmt::SetField { obj: var(tup, tup_ty, 0), idx: slot[&v], val: var(tmp, &t, 0) });
            }
            s => out.push(s),
        }
    }
    *ss = out;
    // statements inside expressions
    for s in ss.iter_mut() {
        let mut one = |e: &mut TExpr| keep_in_expr(e, slot, tup, tup_ty, tys);
        match s {
            TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) | TStmt::While(e, _) => one(e),
            TStmt::SetIndex { arr, idx, val, .. } => {
                one(arr);
                one(idx);
                one(val);
            }
            TStmt::SetField { obj, val, .. } => {
                one(obj);
                one(val);
            }
            TStmt::For { start, end, .. } => {
                one(start);
                one(end);
            }
            _ => {}
        }
    }
}

fn keep_in_expr(e: &mut TExpr, slot: &HashMap<usize, usize>, tup: usize, tup_ty: &Ty, tys: &mut Vec<Ty>) {
    if let TK::Block(ss, _) = &mut e.kind {
        keep_sets(ss, slot, tup, tup_ty, tys);
    }
    for k in crate::gpromote::kids_mut(e) {
        keep_in_expr(k, slot, tup, tup_ty, tys);
    }
}

fn function(f: &mut TFunc, ids: Ids) -> Result<()> {
    let line = f.body.iter().map(crate::gpromote::first_line).find(|&l| l != 0).unwrap_or(0);
    let body = std::mem::take(&mut f.body);
    // reading captured variables comes first and happens on every call
    let n = body.iter().take_while(|s| matches!(s, TStmt::Let(_, Some(TExpr { kind: TK::Intr(Intr::EnvLoad(_), _), .. })))).count();
    let mut body = body;
    let rest = body.split_off(n);
    let mut out = body;
    let env: HashSet<usize> = out.iter().filter_map(|s| if let TStmt::Let(v, _) = s { Some(*v) } else { None }).chain(f.params.iter().copied()).collect();

    f.var_tys.push(Ty::Int);
    let next = f.var_tys.len() - 1;
    let mut cut = Cut { ids: &ids, tys: &mut f.var_tys, next, pieces: vec![Vec::new()], cur: 0, loops: Vec::new() };
    cut.stmts(rest)?;
    let mut pieces = cut.pieces;

    // variables of more than one piece are kept in the tuple
    let mut seen: HashMap<usize, usize> = HashMap::new();
    let mut kept: Vec<usize> = Vec::new();
    for (i, p) in pieces.iter_mut().enumerate() {
        let mut m = HashSet::new();
        mentions(p, &mut m);
        for v in m {
            if v != next && !env.contains(&v) && *seen.entry(v).or_insert(i) != i && !kept.contains(&v) {
                kept.push(v);
            }
        }
    }
    kept.sort();
    let slot: HashMap<usize, usize> = kept.iter().enumerate().map(|(i, v)| (*v, i)).collect();
    let tup_ty = Ty::Tuple(kept.iter().map(|&v| f.var_tys[v].clone()).collect());
    f.var_tys.push(tup_ty.clone());
    let tup = f.var_tys.len() - 1;
    for p in pieces.iter_mut() {
        keep_sets(p, &slot, tup, &tup_ty, &mut f.var_tys);
        stmts_mut(p, &mut |e| {
            if let TK::Var(v) = e.kind {
                if let Some(&i) = slot.get(&v) {
                    e.kind = TK::Field(Box::new(var(tup, &tup_ty, e.line)), i);
                }
            }
        });
    }

    let g = || var(ids.g, &ids.gty, line);
    let get = |idx: usize, ty: Ty| TExpr { kind: TK::Field(Box::new(g()), idx), ty, line };
    let unit = || TExpr { kind: TK::Unit, ty: Ty::Void, line };
    out.push(TStmt::Let(next, Some(get(ids.state, Ty::Int))));
    if !kept.is_empty() {
        // the first call makes the tuple, all empty
        let mut make = Vec::new();
        let mut fields = Vec::new();
        for &v in &kept {
            let t = f.var_tys[v].clone();
            f.var_tys.push(t.clone());
            let tmp = f.var_tys.len() - 1;
            make.push(TStmt::Let(tmp, None));
            fields.push(var(tmp, &t, line));
        }
        make.push(TStmt::SetField { obj: g(), idx: ids.locals, val: TExpr { kind: TK::TupleNew(fields), ty: tup_ty.clone(), line } });
        let first = bin(BinOp::Eq, var(next, &Ty::Int, line), int(0, line), Ty::Bool);
        out.push(TStmt::Expr(TExpr { kind: TK::If(Box::new(first), Box::new(block(make, unit())), Box::new(block(vec![], unit()))), ty: Ty::Void, line }));
        out.push(TStmt::Let(tup, Some(get(ids.locals, tup_ty.clone()))));
    }
    // choose the piece by halves
    fn choose(pieces: &mut [Vec<TStmt>], lo: usize, next: usize, line: u32) -> TExpr {
        let unit = TExpr { kind: TK::Unit, ty: Ty::Void, line };
        if pieces.len() == 1 {
            return block(std::mem::take(&mut pieces[0]), unit);
        }
        let mid = pieces.len() / 2;
        let (a, b) = pieces.split_at_mut(mid);
        let c = bin(BinOp::Lt, var(next, &Ty::Int, line), int((lo + mid) as i64, line), Ty::Bool);
        let (a, b) = (choose(a, lo, next, line), choose(b, lo + mid, next, line));
        TExpr { kind: TK::If(Box::new(c), Box::new(a), Box::new(b)), ty: Ty::Void, line }
    }
    let run = choose(&mut pieces, 0, next, line);
    out.push(TStmt::While(TExpr { kind: TK::Bool(true), ty: Ty::Bool, line }, vec![TStmt::Expr(run)]));
    f.body = out;
    Ok(())
}
