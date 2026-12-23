//! `firefly test --coverage`: counts how often each line of the program runs. A call of
//! `firefly_cov_hit(n)` goes in front of every statement that starts on a new line. Runs on the
//! checked program before anything is removed or optimized, so code that nothing calls counts as
//! not run. The lines are listed in `<file>.lines`, the counts later in `<file>` (rt/src/testing.rs).

use crate::hir::*;
use std::collections::HashMap;

struct Cover {
    /// encoded line -> its counter
    ids: HashMap<u32, usize>,
    lines: Vec<u32>,
}

fn call(sym: &'static str, args: Vec<TExpr>) -> TStmt {
    TStmt::Expr(TExpr { kind: TK::Intr(Intr::Rt(sym, false), args), ty: Ty::Void, line: 0 })
}

fn int(n: usize) -> TExpr {
    TExpr { kind: TK::Int(n as i64), ty: Ty::Int, line: 0 }
}

/// The first line an expression is on. (That of a method chain is the line of its last call.)
fn line_of(e: &TExpr) -> u32 {
    let mut l = e.line;
    let mut see = |x: &TExpr| {
        let n = line_of(x);
        if n != 0 && n >> 20 != 1 && (l == 0 || l >> 20 == 1 || (n < l && n >> 20 == l >> 20)) {
            l = n;
        }
    };
    match &e.kind {
        TK::Call(_, a) | TK::Intr(_, a) => a.iter().take(1).for_each(&mut see),
        TK::CallVirtual { args, .. } => args.iter().take(1).for_each(&mut see),
        TK::CallClosure(f, _) => see(f),
        TK::Field(a, _) | TK::Index(a, _) | TK::Bin(_, a, _) | TK::And(a, _) | TK::Or(a, _) | TK::Not(a) | TK::Neg(a) => see(a),
        _ => {}
    }
    l
}

impl Cover {
    fn hit(&mut self, line: u32) -> Option<TStmt> {
        if line & 0xFFFFF == 0 || line >> 20 == 1 {
            return None;
        }
        let next = self.lines.len();
        let id = *self.ids.entry(line).or_insert(next);
        if id == next {
            self.lines.push(line);
        }
        Some(call("firefly_cov_hit", vec![int(id)]))
    }

    fn block(&mut self, ss: &mut Vec<TStmt>) {
        let mut last = 0;
        for s in std::mem::take(ss) {
            let line = match &s {
                TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => line_of(e),
                TStmt::SetIndex { line, .. } => *line,
                TStmt::SetField { obj, val, .. } => [line_of(obj), line_of(val)].into_iter().find(|&l| l != 0 && l >> 20 != 1).unwrap_or(0),
                TStmt::While(c, _) => line_of(c),
                TStmt::For { start, .. } => line_of(start),
                _ => 0,
            };
            let mut s = s;
            self.stmt(&mut s);
            if line != last {
                if let Some(h) = self.hit(line) {
                    ss.push(h);
                    last = line;
                }
            }
            ss.push(s);
        }
    }

    fn stmt(&mut self, s: &mut TStmt) {
        match s {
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
                // the marks of a `try` and of a generator stay as they are
                self.expr(c);
                self.block(b);
            }
            TStmt::For { start, end, body, .. } => {
                self.expr(start);
                self.expr(end);
                self.block(body);
            }
            TStmt::Let(_, None) | TStmt::Return(None) | TStmt::Break | TStmt::Continue | TStmt::BreakN(_) | TStmt::ContinueN(_) => {}
        }
    }

    /// One side of an `if` or `match`: counted when it is on a line of its own.
    fn side(&mut self, e: &mut TExpr, outer: u32) {
        let line = line_of(e);
        let block = matches!(e.kind, TK::Block(..));
        self.expr(e);
        if block || line == outer {
            return;
        }
        if let Some(h) = self.hit(line) {
            let (ty, l) = (e.ty.clone(), e.line);
            let inner = std::mem::replace(e, TExpr { kind: TK::Unit, ty: ty.clone(), line: l });
            *e = TExpr { kind: TK::Block(vec![h], Box::new(inner)), ty, line: l };
        }
    }

    fn expr(&mut self, e: &mut TExpr) {
        let here = e.line;
        match &mut e.kind {
            TK::Int(_) | TK::Float(_) | TK::Bool(_) | TK::Str(_) | TK::Unit | TK::Var(_) | TK::Global(_) | TK::ClassAlloc | TK::FuncValue(_) => {}
            TK::Neg(a) | TK::Not(a) | TK::Field(a, _) | TK::IntToFloat(a) | TK::Conv(a) | TK::Wrap(a) | TK::FloatToInt(a) | TK::InBounds(a) => self.expr(a),
            TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            TK::Call(_, v) | TK::CallVirtual { args: v, .. } | TK::Intr(_, v) | TK::ArrLit(v) | TK::StructNew(v) | TK::TupleNew(v) => v.iter_mut().for_each(|x| self.expr(x)),
            TK::MakeClosure { captures: v, .. } | TK::EnumNew { fields: v, .. } => v.iter_mut().for_each(|x| self.expr(x)),
            TK::CallClosure(f, v) => {
                self.expr(f);
                v.iter_mut().for_each(|x| self.expr(x));
            }
            TK::If(c, a, b) => {
                self.expr(c);
                self.side(a, here);
                self.side(b, here);
            }
            TK::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms {
                    if let Some(g) = &mut a.guard {
                        self.expr(g);
                    }
                    self.side(&mut a.body, here);
                }
            }
            TK::Block(ss, last) => {
                self.block(ss);
                let before = ss.iter().rev().find_map(|s| match s {
                    TStmt::Expr(e) if e.line != 0 => Some(e.line),
                    _ => None,
                });
                let line = line_of(last);
                self.expr(last);
                if !matches!(last.kind, TK::Unit | TK::Block(..)) && before != Some(line) {
                    ss.extend(self.hit(line));
                }
            }
        }
    }
}

/// Add the counters. `to`: where the program will write its counts.
pub fn instrument(prog: &mut Program, to: &std::path::Path) {
    let mut c = Cover { ids: HashMap::new(), lines: Vec::new() };
    let mut funcs = std::mem::take(&mut prog.funcs);
    for f in funcs.iter_mut() {
        c.block(&mut f.body);
    }
    funcs[prog.main].body.splice(0..0, [call("firefly_cov_start", vec![int(c.lines.len())])]);
    prog.funcs = funcs;
    let text: String = c.lines.iter().map(|l| format!("{} {}\n", l >> 20, l & 0xFFFFF)).collect();
    let _ = std::fs::write(to.with_extension("lines"), text);
}
