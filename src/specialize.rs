//! Lambda specialization: `xs.map(n -> n * 3)` gets its own copy of `map` that calls the lambda
//! directly.
//!
//! A function that takes a lambda calls it through a pointer, so the lambda can never be inlined
//! into the loop that runs it, and that call costs more than the work of a typical lambda. Where a
//! lambda is written right in the call, the callee is known: this pass copies the called function
//! once per (function, lambda) and turns the calls through the parameter into direct calls, which
//! the C compiler then inlines. Only functions that call the parameter inside a loop are copied, so
//! functions that merely keep a callback (`button.on_click`) cost nothing.
//!
//! Runs on the checked program, before `gpromote` and `bce`.

use crate::gpromote::{kids, stmts_mut};
use crate::hir::*;
use std::collections::HashMap;

/// Functions with more statements than this are not copied.
const MAX_STMTS: usize = 120;
const MAX_COPIES: usize = 4000;

/// `a + b + c + d` on texts, and `"{a} and {b}"`: one join of all the parts instead of a new text
/// for every `+`.
pub fn join_texts(prog: &mut Program) {
    fn parts(e: TExpr, out: &mut Vec<TExpr>) {
        match e.kind {
            TK::Intr(Intr::Rt("firefly_str_concat", _), args) => args.into_iter().for_each(|a| parts(a, out)),
            _ => out.push(e),
        }
    }
    for f in &mut prog.funcs {
        stmts_mut(&mut f.body, &mut |e| {
            let is_join = |e: &TExpr| matches!(e.kind, TK::Intr(Intr::Rt("firefly_str_concat", _), _));
            if !is_join(e) || !kids(e).into_iter().any(is_join) {
                return;
            }
            let (ty, line) = (e.ty.clone(), e.line);
            let mut ps = Vec::new();
            parts(std::mem::replace(e, TExpr { kind: TK::Unit, ty: Ty::Void, line }), &mut ps);
            let join = |ps: Vec<TExpr>| {
                let name = match ps.len() {
                    2 => "firefly_str_concat",
                    3 => "firefly_str_concat3",
                    _ => "firefly_str_concat4",
                };
                TExpr { kind: TK::Intr(Intr::Rt(name, false), ps), ty: ty.clone(), line }
            };
            // four at a time, from the left, so that they are worked out in order
            let mut rest = ps.into_iter();
            let mut acc = join(rest.by_ref().take(4).collect());
            loop {
                let mut next: Vec<TExpr> = rest.by_ref().take(3).collect();
                if next.is_empty() {
                    break;
                }
                next.insert(0, acc);
                acc = join(next);
            }
            *e = acc;
        });
    }
}

pub fn specialize(prog: &mut Program) {
    if std::env::var_os("FIREFLY_NO_SPECIALIZE").is_some() {
        return;
    }
    // (function, parameter position) -> is it worth a copy?
    let mut worth: HashMap<(usize, usize), bool> = HashMap::new();
    // (function, parameter position, lambda) -> the copy
    let mut copies: HashMap<(usize, usize, usize), usize> = HashMap::new();
    let mut i = 0;
    // copies are appended and visited too: a function with two lambdas is copied twice
    while i < prog.funcs.len() {
        let mut body = std::mem::take(&mut prog.funcs[i].body);
        stmts_mut(&mut body, &mut |e| {
            let TK::Call(FnRef::Done(callee), args) = &mut e.kind else { return };
            let f = *callee;
            if f == i {
                return;
            }
            for (k, a) in args.iter().enumerate() {
                let TK::MakeClosure { func: lambda, .. } = &a.kind else { continue };
                // inside a copy, the call of a lambda that makes another one could go on for ever
                if *lambda == i || !*worth.entry((f, k)).or_insert_with(|| is_worth(&prog.funcs[f], k)) {
                    continue;
                }
                let new = match copies.get(&(f, k, *lambda)) {
                    Some(&n) => n,
                    None if copies.len() >= MAX_COPIES => return,
                    None => {
                        let n = copy(prog, f, k, *lambda);
                        copies.insert((f, k, *lambda), n);
                        n
                    }
                };
                *callee = new;
                return;
            }
        });
        prog.funcs[i].body = body;
        i += 1;
    }
}

fn copy(prog: &mut Program, f: usize, k: usize, lambda: usize) -> usize {
    let src = &prog.funcs[f];
    let mut new = TFunc { name: src.name.clone(), params: src.params.clone(), ret: src.ret.clone(), body: src.body.clone(), var_tys: src.var_tys.clone() };
    let p = src.params[k];
    stmts_mut(&mut new.body, &mut |e| {
        if matches!(&e.kind, TK::CallClosure(g, _) if matches!(g.kind, TK::Var(v) if v == p)) {
            let TK::CallClosure(g, mut args) = std::mem::replace(&mut e.kind, TK::Unit) else { unreachable!() };
            // a lambda's first parameter is its closure object
            args.insert(0, *g);
            e.kind = TK::Call(FnRef::Done(lambda), args);
        }
    });
    let n = prog.funcs.len();
    prog.funcs.push(new);
    let d = &mut prog.dbg;
    if d.fn_names.len() == n {
        d.fn_names.push(d.fn_names[f].clone());
    }
    if d.fn_lines.len() == n {
        d.fn_lines.push(d.fn_lines[f]);
    }
    if d.var_names.len() == n {
        d.var_names.push(d.var_names[f].clone());
    }
    n
}

/// Is parameter `k` a function that `f` calls in a loop and never replaces?
fn is_worth(f: &TFunc, k: usize) -> bool {
    let Some(&p) = f.params.get(k) else { return false };
    let mut u = Uses { p, called_in_loop: false, assigned: false, stmts: 0 };
    u.stmts(&f.body, false);
    u.called_in_loop && !u.assigned && u.stmts <= MAX_STMTS
}

struct Uses {
    p: usize,
    called_in_loop: bool,
    assigned: bool,
    stmts: usize,
}

impl Uses {
    fn stmts(&mut self, ss: &[TStmt], in_loop: bool) {
        for s in ss {
            self.stmts += 1;
            match s {
                TStmt::Let(v, e) => {
                    self.assigned |= *v == self.p;
                    if let Some(e) = e {
                        self.expr(e, in_loop);
                    }
                }
                TStmt::Set(v, e) => {
                    self.assigned |= *v == self.p;
                    self.expr(e, in_loop);
                }
                TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => self.expr(e, in_loop),
                TStmt::SetIndex { arr, idx, val, .. } => {
                    self.expr(arr, in_loop);
                    self.expr(idx, in_loop);
                    self.expr(val, in_loop);
                }
                TStmt::SetField { obj, val, .. } => {
                    self.expr(obj, in_loop);
                    self.expr(val, in_loop);
                }
                TStmt::While(c, b) => {
                    self.expr(c, true);
                    self.stmts(b, true);
                }
                TStmt::For { start, end, body, .. } => {
                    self.expr(start, in_loop);
                    self.expr(end, in_loop);
                    self.stmts(body, true);
                }
                _ => {}
            }
        }
    }

    fn expr(&mut self, e: &TExpr, in_loop: bool) {
        match &e.kind {
            TK::CallClosure(g, _) if in_loop && matches!(g.kind, TK::Var(v) if v == self.p) => self.called_in_loop = true,
            TK::Block(ss, _) => self.stmts(ss, in_loop),
            _ => {}
        }
        for c in kids(e) {
            self.expr(c, in_loop);
        }
    }
}
