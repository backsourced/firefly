//! Global promotion: inside functions, read a *stable* global once, into a local.
//!
//! A global is stable when the whole program assigns it in exactly one place, in the top-level
//! code (its declaration), and it is not a value type (those live in several fields). While any other function runs it cannot change, so each
//! function loads it once on entry. That matters for speed in three ways: the C compiler cannot
//! keep a global in a register across stores (the runtime needs -fno-strict-aliasing), Cranelift
//! reloads it from memory every time, and bounds-check elimination (`bce.rs`) only reasons
//! about locals. A flag or counter that threads poll is assigned more than once (its declaration
//! and its updates), so it is never promoted.
//!
//! Runs on the checked program, before `bce::optimize`.

use crate::hir::*;

/// A global that is set once, by its declaration, to a plain number or bool, is replaced by
/// that value everywhere. So `int n = 5` costs nothing, and loops up to `n` can be unrolled.
pub fn constants(prog: &mut Program) {
    if std::env::var_os("FIREFLY_NO_GPROMOTE").is_some() {
        return;
    }
    let n = prog.globals.len();
    let mut sets = vec![0u32; n];
    let mut value: Vec<Option<TK>> = vec![None; n];
    for f in &prog.funcs {
        stmts(&f.body, &mut |s| {
            if let TStmt::SetGlobal(g, _) = s {
                if *g < n {
                    sets[*g] += 1;
                }
            }
        });
    }
    for s in &prog.funcs[prog.main].body {
        if let TStmt::SetGlobal(g, e) = s {
            let plain = match (&e.kind, &e.ty) {
                (TK::Int(_), Ty::Int) | (TK::Float(_), Ty::Float) | (TK::Bool(_), Ty::Bool) => true,
                (TK::Neg(a), Ty::Int) => matches!(a.kind, TK::Int(_)),
                (TK::Neg(a), Ty::Float) => matches!(a.kind, TK::Float(_)),
                _ => false,
            };
            if plain && *g < n && sets[*g] == 1 && prog.globals[*g] == e.ty {
                value[*g] = Some(e.kind.clone());
            }
        }
    }
    if value.iter().all(|v| v.is_none()) {
        return;
    }
    for f in prog.funcs.iter_mut() {
        stmts_mut(&mut f.body, &mut |e| {
            if let TK::Global(g) = e.kind {
                if let Some(v) = value.get(g).and_then(|v| v.clone()) {
                    e.kind = v;
                }
            }
        });
    }
}

pub fn promote(prog: &mut Program) {
    if std::env::var_os("FIREFLY_NO_GPROMOTE").is_some() {
        return;
    }
    let n = prog.globals.len();
    if n == 0 {
        return;
    }
    let mut sets = vec![0u32; n];
    let mut outside_main = vec![false; n];
    for (i, f) in prog.funcs.iter().enumerate() {
        let mut found = Vec::new();
        stmts(&f.body, &mut |s| {
            if let TStmt::SetGlobal(g, _) = s {
                found.push(*g);
            }
        });
        for g in found {
            if g < n {
                sets[g] += 1;
                if i != prog.main {
                    outside_main[g] = true;
                }
            }
        }
    }
    let stable: Vec<bool> = (0..n)
        .map(|g| {
            let t = &prog.globals[g];
            !prog.vl.is_value(t) && !matches!(t, Ty::Void | Ty::Never) && sets[g] == 1 && !outside_main[g]
        })
        .collect();
    if !stable.iter().any(|&s| s) {
        return;
    }
    for i in 0..prog.funcs.len() {
        if i == prog.main {
            continue;
        }
        let f = &mut prog.funcs[i];
        // globals read in this function -> their new local
        let mut map: Vec<Option<usize>> = vec![None; n];
        let mut order: Vec<usize> = Vec::new();
        let mut body = std::mem::take(&mut f.body);
        let var_tys = &mut f.var_tys;
        stmts_mut(&mut body, &mut |e| {
            if let TK::Global(g) = e.kind {
                if g < n && stable[g] {
                    let v = match map[g] {
                        Some(v) => v,
                        None => {
                            let v = var_tys.len();
                            var_tys.push(e.ty.clone());
                            map[g] = Some(v);
                            order.push(g);
                            v
                        }
                    };
                    e.kind = TK::Var(v);
                }
            }
        });
        if !order.is_empty() {
            let line = body.first().map(first_line).unwrap_or(0);
            let mut pre: Vec<TStmt> = order
                .iter()
                .map(|&g| {
                    let v = map[g].unwrap();
                    TStmt::Let(v, Some(TExpr { kind: TK::Global(g), ty: prog.globals[g].clone(), line }))
                })
                .collect();
            pre.append(&mut body);
            body = pre;
        }
        prog.funcs[i].body = body;
    }
}

pub fn first_line(s: &TStmt) -> u32 {
    match s {
        TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) | TStmt::While(e, _) => e.line,
        TStmt::SetIndex { line, .. } => *line,
        TStmt::For { start, .. } => start.line,
        _ => 0,
    }
}

/// Visit every statement (recursively, including statements inside expression blocks).
pub fn stmts(ss: &[TStmt], f: &mut dyn FnMut(&TStmt)) {
    for s in ss {
        f(s);
        match s {
            TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => expr_stmts(e, f),
            TStmt::SetIndex { arr, idx, val, .. } => {
                expr_stmts(arr, f);
                expr_stmts(idx, f);
                expr_stmts(val, f);
            }
            TStmt::SetField { obj, val, .. } => {
                expr_stmts(obj, f);
                expr_stmts(val, f);
            }
            TStmt::While(c, b) => {
                expr_stmts(c, f);
                stmts(b, f);
            }
            TStmt::For { start, end, body, .. } => {
                expr_stmts(start, f);
                expr_stmts(end, f);
                stmts(body, f);
            }
            _ => {}
        }
    }
}

fn expr_stmts(e: &TExpr, f: &mut dyn FnMut(&TStmt)) {
    if let TK::Block(ss, _) = &e.kind {
        stmts(ss, f);
    }
    each_kid(e, &mut |c| expr_stmts(c, f));
}

pub fn kids(e: &TExpr) -> Vec<&TExpr> {
    let mut v = Vec::new();
    each_kid(e, &mut |x| v.push(x));
    v
}

fn each_kid<'a>(e: &'a TExpr, f: &mut dyn FnMut(&'a TExpr)) {
    match &e.kind {
        TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) | TK::InBounds(a) => f(a),
        TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
            f(a);
            f(b);
        }
        TK::Call(_, xs) | TK::CallVirtual { args: xs, .. } | TK::Intr(_, xs) | TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } | TK::MakeClosure { captures: xs, .. } => xs.iter().for_each(f),
        TK::CallClosure(g, xs) => {
            f(g);
            xs.iter().for_each(f);
        }
        TK::Match { scrut, arms } => {
            f(scrut);
            for a in arms {
                if let Some(g) = &a.guard {
                    f(g);
                }
                f(&a.body);
            }
        }
        TK::If(a, b, c) => {
            f(a);
            f(b);
            f(c);
        }
        TK::Block(_, r) => f(r),
        _ => {}
    }
}

/// Direct subexpressions (for a block: only its value, not its statements).
pub fn kids_mut(e: &mut TExpr) -> Vec<&mut TExpr> {
    let mut v: Vec<&mut TExpr> = Vec::new();
    match &mut e.kind {
        TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) | TK::InBounds(a) => v.push(a),
        TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
            v.push(a);
            v.push(b);
        }
        TK::Call(_, xs) | TK::CallVirtual { args: xs, .. } | TK::Intr(_, xs) | TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } | TK::MakeClosure { captures: xs, .. } => v.extend(xs.iter_mut()),
        TK::CallClosure(g, xs) => {
            v.push(g);
            v.extend(xs.iter_mut());
        }
        TK::Match { scrut, arms } => {
            v.push(scrut);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    v.push(g);
                }
                v.push(&mut a.body);
            }
        }
        TK::If(a, b, c) => {
            v.push(a);
            v.push(b);
            v.push(c);
        }
        TK::Block(_, r) => v.push(r),
        _ => {}
    }
    v
}

/// Visit every expression (recursively, also inside nested statements), mutably.
pub fn stmts_mut(ss: &mut [TStmt], f: &mut dyn FnMut(&mut TExpr)) {
    for s in ss.iter_mut() {
        match s {
            TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => expr_mut(e, f),
            TStmt::SetIndex { arr, idx, val, .. } => {
                expr_mut(arr, f);
                expr_mut(idx, f);
                expr_mut(val, f);
            }
            TStmt::SetField { obj, val, .. } => {
                expr_mut(obj, f);
                expr_mut(val, f);
            }
            TStmt::While(c, b) => {
                expr_mut(c, f);
                stmts_mut(b, f);
            }
            TStmt::For { start, end, body, .. } => {
                expr_mut(start, f);
                expr_mut(end, f);
                stmts_mut(body, f);
            }
            _ => {}
        }
    }
}

fn expr_mut(e: &mut TExpr, f: &mut dyn FnMut(&mut TExpr)) {
    f(e);
    match &mut e.kind {
        TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) | TK::InBounds(a) => expr_mut(a, f),
        TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
            expr_mut(a, f);
            expr_mut(b, f);
        }
        TK::Call(_, xs) | TK::CallVirtual { args: xs, .. } | TK::Intr(_, xs) | TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } | TK::MakeClosure { captures: xs, .. } => {
            for x in xs.iter_mut() {
                expr_mut(x, f);
            }
        }
        TK::CallClosure(g, xs) => {
            expr_mut(g, f);
            for x in xs.iter_mut() {
                expr_mut(x, f);
            }
        }
        TK::Match { scrut, arms } => {
            expr_mut(scrut, f);
            for a in arms.iter_mut() {
                if let Some(g) = &mut a.guard {
                    expr_mut(g, f);
                }
                expr_mut(&mut a.body, f);
            }
        }
        TK::If(a, b, c) => {
            expr_mut(a, f);
            expr_mut(b, f);
            expr_mut(c, f);
        }
        TK::Block(ss, r) => {
            stmts_mut(ss, f);
            expr_mut(r, f);
        }
        _ => {}
    }
}
