//! Automatic bounds-check elimination on the typed IR, shared by both back ends.
//!
//! An array/list index operand that is proven to lie in `0..len` is wrapped in `TK::InBounds`;
//! code generation then omits its check. Two kinds of proof, both for counted `for` loops
//! (`for v in a..b`, any constant step, `..` or `..=`) whose variable is not assigned in the body:
//!
//! * **Static**: `for i in c0..x.len() - d` (also through `int n = x.len()` when `n` and the array
//!   `x` are never reassigned, and the for-each loops the checker generates) indexing `x[i + k]`
//!   with constants `c0 + k >= 0` and `k <= d`. No code is duplicated.
//! * **Loop versioning**: for accesses executed on every iteration (not under an `if`, `match`,
//!   `&&`/`||` or inner loop) whose index is affine in the loop variable, `x[C*v + E]` with `C`, `E`
//!   loop-invariant integer expressions (`+ - *` of constants and locals not assigned in the loop),
//!   a test is evaluated once before the loop:
//!   `loop is empty || (x != null && |C| <= 4096 && |E| <= 2^61 && |v| <= 2^40 &&
//!    0 <= C*lo+E < len(x) && 0 <= C*hi+E < len(x))`
//!   The magnitude bounds rule out wrap-around, so the index is exactly linear in `v` and its two
//!   endpoints bound every iteration. The test also covers the loops directly inside this one, as in
//!   `for i in 0..n { for j in i + 1..n { ... x[i] ... x[j] ... } }`: there `j` lies between the ends
//!   of its own loop, which are affine in `i`. So a short inner loop has no test of its own. If the test holds, a copy of the loop without those checks
//!   runs; otherwise the original, fully checked loop does (same behaviour, same error).
//!
//! The indexed value must be a local variable that is not assigned (or declared) in the loop.
//! Arrays never change length. For lists, the loop body must also be unable to change the list's
//! length: no calls to Firefly functions, closures, methods or foreign code, no runtime calls
//! that receive a non-scalar argument (push/pop/insert/remove/clear all are such calls), and none that
//! may wait and so let others change the list. Globals
//! and fields are not handled (another function or thread could reassign them).

use crate::ast::BinOp;
use crate::hir::*;
use std::collections::{HashMap, HashSet};

/// Bodies larger than this (IR nodes) are not duplicated.
const MAX_BODY: usize = 4000;
/// Total IR nodes duplicated per function.
const BUDGET: usize = 40000;
const MAX_COEF: i64 = 4096;
const MAX_OFF: i64 = 1 << 61;
const MAX_VAR: i64 = 1 << 40;

pub fn optimize(prog: &mut Program) {
    for f in prog.funcs.iter_mut() {
        optimize_func(f);
    }
}

fn optimize_func(f: &mut TFunc) {
    let mut defs = vec![0u32; f.var_tys.len()];
    let mut sets = vec![0u32; f.var_tys.len()];
    let mut inits: HashMap<usize, (usize, bool)> = HashMap::new();
    for &p in &f.params {
        defs[p] += 1;
    }
    count_stmts(&f.body, &mut defs, &mut sets, &mut inits);
    let stable = |v: usize| defs.get(v).copied().unwrap_or(2) <= 1 && sets.get(v).copied().unwrap_or(1) == 0;
    // n -> array c, where `int n = c.len()` and neither is ever reassigned
    let len_of: HashMap<usize, usize> =
        inits.iter().filter(|(n, (c, list))| !*list && stable(**n) && stable(*c)).map(|(n, (c, _))| (*n, *c)).collect();
    let mut cx = Cx { var_tys: std::mem::take(&mut f.var_tys), len_of, budget: BUDGET, inner: Default::default() };
    let mut body = std::mem::take(&mut f.body);
    cx.stmts(&mut body);
    f.body = body;
    f.var_tys = cx.var_tys;
}

// ------------------------------------------------------------------ whole-function facts

fn count_stmts(ss: &[TStmt], defs: &mut [u32], sets: &mut [u32], inits: &mut HashMap<usize, (usize, bool)>) {
    for s in ss {
        match s {
            TStmt::Let(v, e) => {
                bump(defs, *v);
                if let Some(e) = e {
                    if let TK::Intr(i @ (Intr::ArrLen | Intr::ListLen), a) = &e.kind {
                        if let TK::Var(c) = a[0].kind {
                            inits.insert(*v, (c, *i == Intr::ListLen));
                        }
                    }
                    count_expr(e, defs, sets, inits);
                }
            }
            TStmt::Set(v, e) => {
                bump(sets, *v);
                count_expr(e, defs, sets, inits);
            }
            TStmt::For { var, start, end, body, .. } => {
                bump(defs, *var);
                count_expr(start, defs, sets, inits);
                count_expr(end, defs, sets, inits);
                count_stmts(body, defs, sets, inits);
            }
            TStmt::While(c, body) => {
                count_expr(c, defs, sets, inits);
                count_stmts(body, defs, sets, inits);
            }
            _ => each_expr(s, &mut |e| count_expr(e, defs, sets, inits)),
        }
    }
}

fn count_expr(e: &TExpr, defs: &mut [u32], sets: &mut [u32], inits: &mut HashMap<usize, (usize, bool)>) {
    match &e.kind {
        TK::Block(ss, v) => {
            count_stmts(ss, defs, sets, inits);
            count_expr(v, defs, sets, inits);
        }
        TK::Match { scrut, arms } => {
            count_expr(scrut, defs, sets, inits);
            for a in arms {
                pat_binds(&a.pat, &mut |v| bump(defs, v));
                if let Some(g) = &a.guard {
                    count_expr(g, defs, sets, inits);
                }
                count_expr(&a.body, defs, sets, inits);
            }
        }
        _ => children(e, &mut |c| count_expr(c, defs, sets, inits)),
    }
}

fn bump(v: &mut [u32], i: usize) {
    if let Some(x) = v.get_mut(i) {
        *x += 1;
    }
}

fn pat_binds(p: &TPatN, f: &mut dyn FnMut(usize)) {
    match &p.pat {
        TPat::Bind(v) => f(*v),
        TPat::Variant { fields, .. } | TPat::Tuple(fields) => {
            for x in fields {
                pat_binds(x, f);
            }
        }
        _ => {}
    }
}

/// The direct sub-expressions of a statement (not of nested statements).
fn each_expr(s: &TStmt, f: &mut dyn FnMut(&TExpr)) {
    match s {
        TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => f(e),
        TStmt::SetIndex { arr, idx, val, .. } => {
            f(arr);
            f(idx);
            f(val);
        }
        TStmt::SetField { obj, val, .. } => {
            f(obj);
            f(val);
        }
        TStmt::While(c, _) => f(c),
        TStmt::For { start, end, .. } => {
            f(start);
            f(end);
        }
        _ => {}
    }
}

/// The direct sub-expressions of an expression (statements inside blocks excluded).
fn children(e: &TExpr, f: &mut dyn FnMut(&TExpr)) {
    match &e.kind {
        TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) | TK::InBounds(a) => f(a),
        TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
            f(a);
            f(b);
        }
        TK::Call(_, xs) | TK::CallVirtual { args: xs, .. } | TK::Intr(_, xs) | TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } | TK::MakeClosure { captures: xs, .. } => {
            for x in xs {
                f(x);
            }
        }
        TK::CallClosure(g, xs) => {
            f(g);
            for x in xs {
                f(x);
            }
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
        TK::Block(_, v) => f(v),
        _ => {}
    }
}

// ------------------------------------------------------------------ loop-body facts

/// Variables declared or assigned anywhere in `ss` (including nested blocks, loops and patterns).
fn body_defs(ss: &[TStmt], out: &mut HashSet<usize>) {
    for s in ss {
        match s {
            TStmt::Let(v, _) | TStmt::Set(v, _) => {
                out.insert(*v);
            }
            TStmt::For { var, body, .. } => {
                out.insert(*var);
                body_defs(body, out);
            }
            TStmt::While(_, body) => body_defs(body, out),
            _ => {}
        }
        each_expr(s, &mut |e| expr_defs(e, out));
    }
}

fn expr_defs(e: &TExpr, out: &mut HashSet<usize>) {
    match &e.kind {
        TK::Block(ss, _) => body_defs(ss, out),
        TK::Match { arms, .. } => {
            for a in arms {
                pat_binds(&a.pat, &mut |v| {
                    out.insert(v);
                });
            }
        }
        _ => {}
    }
    children(e, &mut |c| expr_defs(c, out));
}

fn scalar(t: &Ty) -> bool {
    matches!(t, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Bool | Ty::Str | Ty::Void | Ty::Never)
}

/// Runtime functions that neither wait nor call back. While one waits (`sleep_ms`, a socket, a
/// process, ...) other threads and light tasks run, and these may well change a list; so this names
/// what is known to be harmless, and a new function is not until somebody looked at it.
fn returns_at_once(name: &str) -> bool {
    let n = name.strip_prefix("firefly_").unwrap_or(name);
    ["str_", "hash_", "json_fmt_", "json_quote", "f64_", "gfx_"].iter().any(|p| n.starts_with(p)) && !matches!(n, "gfx_open" | "gfx_poll" | "gfx_present" | "gfx_end_update" | "gfx_shutdown" | "gfx_run_async" | "gfx_script")
        || matches!(
            n,
            "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "atan2" | "sinh" | "cosh" | "tanh" | "exp" | "ln" | "log10" | "round" | "cbrt" | "pow" | "ipow" | "fmod" | "hypot"
                | "rand" | "seed" | "crypto_random_int" | "clock" | "now_ms" | "unix_time_ms" | "eprint" | "heap_bytes" | "url_encode" | "url_decode" | "html_escape"
                | "load64" | "store64" | "load8" | "store8" | "loadf64" | "storef64" | "ffi_load" | "ffi_store" | "ffi_loadf" | "ffi_storef"
                | "is_instance" | "panic_noreturn" | "cov_hit" | "cpu_count" | "thread_current" | "in_task"
        )
}

/// Can executing `ss` not change the length of any list? (No calls that could reach one.)
fn list_safe(ss: &[TStmt]) -> bool {
    let mut ok = true;
    for s in ss {
        match s {
            TStmt::For { body, .. } | TStmt::While(_, body) => ok &= list_safe(body),
            _ => {}
        }
        each_expr(s, &mut |e| ok &= list_safe_expr(e));
    }
    ok
}

fn list_safe_expr(e: &TExpr) -> bool {
    let here = match &e.kind {
        TK::Call(..) | TK::CallClosure(..) | TK::CallVirtual { .. } => false,
        TK::Intr(Intr::Extern(_) | Intr::Asm(_), _) => false,
        TK::Intr(Intr::Rt(name, _), args) => returns_at_once(name) && args.iter().all(|a| scalar(&a.ty)),
        TK::Block(ss, _) => list_safe(ss),
        _ => true,
    };
    let mut ok = here;
    if ok {
        children(e, &mut |c| ok &= list_safe_expr(c));
    }
    ok
}

fn size_stmts(ss: &[TStmt]) -> usize {
    let mut n = 0;
    for s in ss {
        n += 1;
        if let TStmt::For { body, .. } | TStmt::While(_, body) = s {
            n += size_stmts(body);
        }
        each_expr(s, &mut |e| n += size_expr(e));
    }
    n
}

fn size_expr(e: &TExpr) -> usize {
    let mut n = 1;
    if let TK::Block(ss, _) = &e.kind {
        n += size_stmts(ss);
    }
    children(e, &mut |c| n += size_expr(c));
    n
}

// ------------------------------------------------------------------ affine index forms

/// The arithmetic of an index that is known to be in bounds needs no overflow checks.
fn no_overflow(e: &mut TExpr) {
    if e.ty != Ty::Int {
        return;
    }
    if let TK::Bin(op, a, b) = &mut e.kind {
        let wraps = match op {
            BinOp::Add => BinOp::AddW,
            BinOp::Sub => BinOp::SubW,
            BinOp::Mul => BinOp::MulW,
            _ => return,
        };
        *op = wraps;
        no_overflow(a);
        no_overflow(b);
    }
}

/// A loop-invariant integer quantity: a constant or an IR expression.
#[derive(Clone)]
enum Sym {
    K(i64),
    E(TExpr),
}

fn int(v: i64, line: u32) -> TExpr {
    TExpr { kind: TK::Int(v), ty: Ty::Int, line }
}
fn bin(op: BinOp, a: TExpr, b: TExpr) -> TExpr {
    // what this pass computes itself is guarded in another way
    let op = match op {
        BinOp::Add => BinOp::AddW,
        BinOp::Sub => BinOp::SubW,
        BinOp::Mul => BinOp::MulW,
        op => op,
    };
    let (ty, line) = (if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne) { Ty::Bool } else { Ty::Int }, a.line);
    TExpr { kind: TK::Bin(op, Box::new(a), Box::new(b)), ty, line }
}
fn and(a: TExpr, b: TExpr) -> TExpr {
    let line = a.line;
    TExpr { kind: TK::And(Box::new(a), Box::new(b)), ty: Ty::Bool, line }
}
fn or(a: TExpr, b: TExpr) -> TExpr {
    let line = a.line;
    TExpr { kind: TK::Or(Box::new(a), Box::new(b)), ty: Ty::Bool, line }
}
fn var(v: usize, ty: Ty, line: u32) -> TExpr {
    TExpr { kind: TK::Var(v), ty, line }
}

impl Sym {
    fn expr(&self, line: u32) -> TExpr {
        match self {
            Sym::K(k) => int(*k, line),
            Sym::E(e) => e.clone(),
        }
    }
    fn add(a: Sym, b: Sym, line: u32) -> Sym {
        match (a, b) {
            (Sym::K(x), Sym::K(y)) => Sym::K(x.wrapping_add(y)),
            (Sym::K(0), e) | (e, Sym::K(0)) => e,
            (a, b) => Sym::E(bin(BinOp::Add, a.expr(line), b.expr(line))),
        }
    }
    fn neg(a: Sym, line: u32) -> Sym {
        match a {
            Sym::K(x) => Sym::K(x.wrapping_neg()),
            e => Sym::E(bin(BinOp::Sub, int(0, line), e.expr(line))),
        }
    }
    fn mul(a: Sym, b: Sym, line: u32) -> Sym {
        match (a, b) {
            (Sym::K(x), Sym::K(y)) => Sym::K(x.wrapping_mul(y)),
            (Sym::K(0), _) | (_, Sym::K(0)) => Sym::K(0),
            (Sym::K(1), e) | (e, Sym::K(1)) => e,
            (a, b) => Sym::E(bin(BinOp::Mul, a.expr(line), b.expr(line))),
        }
    }
}

/// `index = c * v + e`
#[derive(Clone)]
struct Aff {
    c: Sym,
    e: Sym,
}

impl Aff {
    /// As far as it is known: the test before the loop looks at the rest.
    fn small(&self) -> bool {
        !matches!(self.c, Sym::K(c) if c.unsigned_abs() > MAX_COEF as u64) && !matches!(self.e, Sym::K(e) if e.unsigned_abs() > MAX_OFF as u64)
    }
    fn add(self, o: Aff, line: u32) -> Aff {
        Aff { c: Sym::add(self.c, o.c, line), e: Sym::add(self.e, o.e, line) }
    }
}

/// `a` is at least 0 (`low`) and less than the length (`high`) for every value of the loop variable.
struct Need {
    a: Aff,
    low: bool,
    high: bool,
    /// What `a` is the sum of: each part has to be small too, or the sum could wrap around.
    parts: Vec<Aff>,
}

/// How often an access runs: perhaps not at all, in every round of an inner loop, in every round.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Runs {
    Maybe,
    Inner,
    Always,
}

/// A loop directly in the body of the one looked at: its variable, start and end.
struct Inner {
    var: usize,
    start: TExpr,
    end: TExpr,
    inclusive: bool,
}

/// Is `e` a pure integer expression of constants and the variables accepted by `inv`?
fn inv_expr(e: &TExpr, inv: &dyn Fn(usize) -> bool) -> bool {
    match &e.kind {
        TK::Int(_) => true,
        TK::Var(x) => inv(*x) && e.ty.is_intlike(),
        TK::Bin(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::AddW | BinOp::SubW | BinOp::MulW, a, b) => e.ty == Ty::Int && inv_expr(a, inv) && inv_expr(b, inv),
        TK::Neg(a) => e.ty == Ty::Int && inv_expr(a, inv),
        TK::Conv(a) => e.ty == Ty::Int && a.ty.is_intlike() && inv_expr(a, inv),
        _ => false,
    }
}

fn affine(e: &TExpr, v: usize, inv: &dyn Fn(usize) -> bool) -> Option<Aff> {
    if e.ty != Ty::Int {
        return None;
    }
    let line = e.line;
    match &e.kind {
        TK::Var(x) if *x == v => return Some(Aff { c: Sym::K(1), e: Sym::K(0) }),
        TK::Int(k) => return Some(Aff { c: Sym::K(0), e: Sym::K(*k) }),
        _ => {}
    }
    if inv_expr(e, inv) {
        return Some(Aff { c: Sym::K(0), e: Sym::E(e.clone()) });
    }
    match &e.kind {
        // (the forms that wrap around are the same: the test makes sure that nothing does)
        TK::Bin(op @ (BinOp::Add | BinOp::Sub | BinOp::AddW | BinOp::SubW), a, b) => {
            let x = affine(a, v, inv)?;
            let mut y = affine(b, v, inv)?;
            if matches!(op, BinOp::Sub | BinOp::SubW) {
                y = Aff { c: Sym::neg(y.c, line), e: Sym::neg(y.e, line) };
            }
            Some(Aff { c: Sym::add(x.c, y.c, line), e: Sym::add(x.e, y.e, line) })
        }
        TK::Bin(BinOp::Mul | BinOp::MulW, a, b) => {
            let x = affine(a, v, inv)?;
            let y = affine(b, v, inv)?;
            let (k, z) = match (&x.c, &y.c) {
                (Sym::K(0), _) => (x.e, y),
                (_, Sym::K(0)) => (y.e, x),
                _ => return None,
            };
            Some(Aff { c: Sym::mul(k.clone(), z.c, line), e: Sym::mul(k, z.e, line) })
        }
        TK::Neg(a) => {
            let x = affine(a, v, inv)?;
            Some(Aff { c: Sym::neg(x.c, line), e: Sym::neg(x.e, line) })
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ the transformation

struct Cx {
    var_tys: Vec<Ty>,
    len_of: HashMap<usize, usize>,
    budget: usize,
    /// while accesses are visited: the inner loop they are in
    inner: std::cell::RefCell<Option<Inner>>,
}

/// What a loop's analysis needs about the loop.
struct LoopInfo<'a> {
    v: usize,
    defs: &'a HashSet<usize>,
    list_ok: bool,
    /// `end == len(var) - d`, with whether `var` is a list
    end_len: Option<(usize, bool, i64)>,
    start_const: Option<i64>,
    step: i64,
    inclusive: bool,
}

impl LoopInfo<'_> {
    fn inv(&self, x: usize) -> bool {
        x != self.v && !self.defs.contains(&x)
    }
}

enum Verdict {
    No,
    Static,
    Versioned(Vec<Need>),
}

/// `ArrLen(Var c)` / `ListLen(Var c)` minus a constant.
fn len_minus(e: &TExpr, len_of: &HashMap<usize, usize>, prev: Option<(usize, usize, bool)>) -> Option<(usize, bool, i64)> {
    match &e.kind {
        TK::Intr(i @ (Intr::ArrLen | Intr::ListLen), a) => match a[0].kind {
            TK::Var(c) => Some((c, *i == Intr::ListLen, 0)),
            _ => None,
        },
        TK::Bin(BinOp::Sub, a, b) => match b.kind {
            TK::Int(k) if (0..1 << 32).contains(&k) => len_minus(a, len_of, prev).map(|(c, l, d)| (c, l, d + k)),
            _ => None,
        },
        TK::Var(n) => match prev {
            Some((pn, c, l)) if pn == *n => Some((c, l, 0)),
            _ => len_of.get(n).map(|&c| (c, false, 0)),
        },
        _ => None,
    }
}

impl Cx {
    fn new_var(&mut self, t: Ty) -> usize {
        self.var_tys.push(t);
        self.var_tys.len() - 1
    }

    fn judge(&self, li: &LoopInfo, x: usize, is_list: bool, idx: &TExpr, runs: Runs) -> Verdict {
        if !li.inv(x) || (is_list && !li.list_ok) || matches!(idx.kind, TK::InBounds(_)) {
            return Verdict::No;
        }
        let inv = |y: usize| li.inv(y);
        let Some(a) = affine(idx, li.v, &inv) else {
            return if runs == Runs::Inner { self.in_inner(li, idx) } else { Verdict::No };
        };
        // static: for v in s0..len(x) - d, index v + k
        if let (Sym::K(1), Sym::K(k), Some(s0), Some((c, l, d))) = (&a.c, &a.e, li.start_const, li.end_len) {
            if c == x && l == is_list && li.step > 0 && s0 >= 0 && s0.checked_add(*k).is_some_and(|z| z >= 0) {
                let max_k = if li.inclusive { d - 1 } else { d };
                if *k <= max_k {
                    return Verdict::Static;
                }
            }
        }
        if runs == Runs::Maybe {
            return Verdict::No;
        }
        if !a.small() {
            return Verdict::No;
        }
        Verdict::Versioned(vec![Need { a, low: true, high: true, parts: Vec::new() }])
    }

    /// An index `j + e` where `j` counts the inner loop, and `e` and the ends of that loop are
    /// affine in the variable of the outer one.
    fn in_inner(&self, li: &LoopInfo, idx: &TExpr) -> Verdict {
        let inner = self.inner.borrow();
        let Some(l) = inner.as_ref() else { return Verdict::No };
        let (inv, line) = (|y: usize| li.inv(y), idx.line);
        let outer = |e: &TExpr| affine(e, li.v, &inv);
        let Some(Aff { c: Sym::K(1), e }) = affine(idx, l.var, &|y| y == li.v || li.inv(y)) else { return Verdict::No };
        let (Some(e), Some(first), Some(mut last)) = (outer(&e.expr(line)), outer(&l.start), outer(&l.end)) else { return Verdict::No };
        if !l.inclusive {
            last.e = Sym::add(last.e, Sym::K(-1), line);
        }
        let parts = vec![first.clone(), last.clone(), e.clone()];
        let (low, high) = (first.add(e.clone(), line), last.add(e, line));
        if !low.small() || !high.small() || !parts.iter().all(Aff::small) {
            return Verdict::No;
        }
        Verdict::Versioned(vec![Need { a: low, low: true, high: false, parts }, Need { a: high, low: false, high: true, parts: Vec::new() }])
    }

    /// Visit every array/list access in `ss` (relative to loop `li`); `f` decides and may wrap.
    fn visit_stmts(&self, ss: &mut [TStmt], runs: Runs, f: &mut dyn FnMut(&Self, usize, bool, &mut TExpr, Runs)) {
        for s in ss.iter_mut() {
            match s {
                TStmt::SetIndex { arr, idx, val, .. } => {
                    self.visit_expr(arr, runs, f);
                    self.visit_expr(idx, runs, f);
                    self.visit_expr(val, runs, f);
                    if let TK::Var(x) = arr.kind {
                        f(self, x, false, idx, runs);
                    }
                }
                TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => self.visit_expr(e, runs, f),
                TStmt::SetField { obj, val, .. } => {
                    self.visit_expr(obj, runs, f);
                    self.visit_expr(val, runs, f);
                }
                TStmt::While(c, body) => {
                    self.visit_expr(c, Runs::Maybe, f);
                    self.visit_stmts(body, Runs::Maybe, f);
                }
                TStmt::For { var, start, end, inclusive, step, body } => {
                    self.visit_expr(start, runs, f);
                    self.visit_expr(end, runs, f);
                    let mut defs = HashSet::new();
                    body_defs(body, &mut defs);
                    if runs == Runs::Always && *step > 0 && !defs.contains(var) && self.var_tys.get(*var) == Some(&Ty::Int) {
                        *self.inner.borrow_mut() = Some(Inner { var: *var, start: start.clone(), end: end.clone(), inclusive: *inclusive });
                        self.visit_stmts(body, Runs::Inner, f);
                        *self.inner.borrow_mut() = None;
                    } else {
                        self.visit_stmts(body, Runs::Maybe, f);
                    }
                }
                _ => {}
            }
        }
    }

    fn visit_expr(&self, e: &mut TExpr, runs: Runs, f: &mut dyn FnMut(&Self, usize, bool, &mut TExpr, Runs)) {
        match &mut e.kind {
            TK::Index(a, i) => {
                self.visit_expr(a, runs, f);
                self.visit_expr(i, runs, f);
                if let TK::Var(x) = a.kind {
                    f(self, x, false, i, runs);
                }
            }
            TK::Intr(Intr::ListGet | Intr::ListSet, args) => {
                for a in args.iter_mut() {
                    self.visit_expr(a, runs, f);
                }
                if let TK::Var(x) = args[0].kind {
                    f(self, x, true, &mut args[1], runs);
                }
            }
            TK::If(c, a, b) => {
                self.visit_expr(c, runs, f);
                self.visit_expr(a, Runs::Maybe, f);
                self.visit_expr(b, Runs::Maybe, f);
            }
            TK::And(a, b) | TK::Or(a, b) => {
                self.visit_expr(a, runs, f);
                self.visit_expr(b, Runs::Maybe, f);
            }
            TK::Match { scrut, arms } => {
                self.visit_expr(scrut, runs, f);
                for arm in arms.iter_mut() {
                    if let Some(g) = &mut arm.guard {
                        self.visit_expr(g, Runs::Maybe, f);
                    }
                    self.visit_expr(&mut arm.body, Runs::Maybe, f);
                }
            }
            TK::Block(ss, v) => {
                self.visit_stmts(ss, runs, f);
                self.visit_expr(v, runs, f);
            }
            TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) | TK::InBounds(a) => {
                self.visit_expr(a, runs, f)
            }
            TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) => {
                self.visit_expr(a, runs, f);
                self.visit_expr(b, runs, f);
            }
            TK::Call(_, xs) | TK::CallVirtual { args: xs, .. } | TK::Intr(_, xs) | TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } | TK::MakeClosure { captures: xs, .. } => {
                for x in xs.iter_mut() {
                    self.visit_expr(x, runs, f);
                }
            }
            TK::CallClosure(g, xs) => {
                self.visit_expr(g, runs, f);
                for x in xs.iter_mut() {
                    self.visit_expr(x, runs, f);
                }
            }
            _ => {}
        }
    }

    /// Transform a statement list: version / annotate every counted loop in it (recursively).
    fn stmts(&mut self, ss: &mut Vec<TStmt>) {
        let old = std::mem::take(ss);
        let mut prev: Option<(usize, usize, bool)> = None;
        for mut s in old {
            let fact = match &s {
                TStmt::Let(n, Some(e)) => match &e.kind {
                    TK::Intr(i @ (Intr::ArrLen | Intr::ListLen), a) => match a[0].kind {
                        TK::Var(c) => Some((*n, c, *i == Intr::ListLen)),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            if let TStmt::For { .. } = s {
                self.for_loop(s, prev, ss);
            } else {
                self.nested(&mut s);
                ss.push(s);
            }
            prev = fact;
        }
    }

    /// Recurse into the statement lists nested in a non-`for` statement.
    fn nested(&mut self, s: &mut TStmt) {
        match s {
            TStmt::While(c, body) => {
                self.nested_expr(c);
                self.stmts(body);
            }
            TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => self.nested_expr(e),
            TStmt::SetIndex { arr, idx, val, .. } => {
                self.nested_expr(arr);
                self.nested_expr(idx);
                self.nested_expr(val);
            }
            TStmt::SetField { obj, val, .. } => {
                self.nested_expr(obj);
                self.nested_expr(val);
            }
            _ => {}
        }
    }

    fn nested_expr(&mut self, e: &mut TExpr) {
        match &mut e.kind {
            TK::Block(ss, v) => {
                self.stmts(ss);
                self.nested_expr(v);
            }
            TK::If(a, b, c) => {
                self.nested_expr(a);
                self.nested_expr(b);
                self.nested_expr(c);
            }
            TK::Match { scrut, arms } => {
                self.nested_expr(scrut);
                for a in arms.iter_mut() {
                    if let Some(g) = &mut a.guard {
                        self.nested_expr(g);
                    }
                    self.nested_expr(&mut a.body);
                }
            }
            TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) | TK::InBounds(a) => self.nested_expr(a),
            TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
                self.nested_expr(a);
                self.nested_expr(b);
            }
            TK::Call(_, xs) | TK::CallVirtual { args: xs, .. } | TK::Intr(_, xs) | TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } | TK::MakeClosure { captures: xs, .. } => {
                for x in xs.iter_mut() {
                    self.nested_expr(x);
                }
            }
            TK::CallClosure(g, xs) => {
                self.nested_expr(g);
                for x in xs.iter_mut() {
                    self.nested_expr(x);
                }
            }
            _ => {}
        }
    }

    fn for_loop(&mut self, s: TStmt, prev: Option<(usize, usize, bool)>, out: &mut Vec<TStmt>) {
        let TStmt::For { var, mut start, mut end, inclusive, step, mut body } = s else { unreachable!() };
        self.nested_expr(&mut start);
        self.nested_expr(&mut end);
        let mut defs = HashSet::new();
        body_defs(&body, &mut defs);
        if self.var_tys.get(var) != Some(&Ty::Int) || defs.contains(&var) || step == 0 {
            self.stmts(&mut body);
            out.push(TStmt::For { var, start, end, inclusive, step, body });
            return;
        }
        let li = LoopInfo {
            v: var,
            defs: &defs,
            list_ok: list_safe(&body),
            end_len: len_minus(&end, &self.len_of, prev),
            start_const: match start.kind {
                TK::Int(k) => Some(k),
                _ => None,
            },
            step,
            inclusive,
        };
        // pass 1: annotate statically proven accesses, collect the versioning conditions
        let mut conds: Vec<(usize, bool, Need)> = Vec::new();
        self.visit_stmts(&mut body, Runs::Always, &mut |cx, x, is_list, idx, runs| match cx.judge(&li, x, is_list, idx, runs) {
            Verdict::Static => wrap(idx),
            Verdict::Versioned(a) => conds.extend(a.into_iter().map(|a| (x, is_list, a))),
            Verdict::No => {}
        });
        let size = size_stmts(&body);
        if conds.is_empty() || size > MAX_BODY || size > self.budget {
            self.stmts(&mut body);
            out.push(TStmt::For { var, start, end, inclusive, step, body });
            return;
        }
        self.budget -= size;
        // pass 2: the fast copy, with the versioned accesses annotated too
        let mut fast = body.clone();
        self.visit_stmts(&mut fast, Runs::Always, &mut |cx, x, is_list, idx, runs| {
            if let Verdict::Versioned(_) | Verdict::Static = cx.judge(&li, x, is_list, idx, runs) {
                wrap(idx)
            }
        });
        drop(li);
        let line = start.line;
        let ts = self.new_var(Ty::Int);
        let te = self.new_var(Ty::Int);
        out.push(TStmt::Let(ts, Some(start)));
        let (known, fixed_end) = (matches!(end.kind, TK::Int(_)), end.clone());
        out.push(TStmt::Let(te, Some(end)));
        let pre = self.precondition(ts, te, step, inclusive, &conds, line);
        self.stmts(&mut fast);
        self.stmts(&mut body);
        // (a constant end stays visible: loops of a few rounds need no polls, see cgen.rs)
        let last = if known { fixed_end } else { var_int(te, line) };
        let lp = |body: Vec<TStmt>| TStmt::For { var, start: var_int(ts, line), end: last.clone(), inclusive, step, body };
        let block = |s: TStmt| TExpr { kind: TK::Block(vec![s], Box::new(TExpr { kind: TK::Unit, ty: Ty::Void, line })), ty: Ty::Void, line };
        out.push(TStmt::Expr(TExpr { kind: TK::If(Box::new(pre), Box::new(block(lp(fast))), Box::new(block(lp(body)))), ty: Ty::Void, line }));
    }

    fn precondition(&self, ts: usize, te: usize, step: i64, inclusive: bool, conds: &[(usize, bool, Need)], line: u32) -> TExpr {
        let s = || var_int(ts, line);
        let e = || var_int(te, line);
        let (empty, lo, hi) = match (step > 0, inclusive) {
            (true, false) => (bin(BinOp::Ge, s(), e()), s(), bin(BinOp::Sub, e(), int(1, line))),
            (true, true) => (bin(BinOp::Gt, s(), e()), s(), e()),
            (false, false) => (bin(BinOp::Le, s(), e()), bin(BinOp::Add, e(), int(1, line)), s()),
            (false, true) => (bin(BinOp::Lt, s(), e()), e(), s()),
        };
        let within = |x: TExpr, lim: i64| and(bin(BinOp::Ge, x.clone(), int(-lim, line)), bin(BinOp::Le, x, int(lim, line)));
        let mut ok = and(bin(BinOp::Ge, lo.clone(), int(-MAX_VAR, line)), bin(BinOp::Le, hi.clone(), int(MAX_VAR, line)));
        // (many accesses ask for the same)
        let mut seen: HashSet<String> = HashSet::new();
        for (x, is_list, Need { a, low, high, parts }) in conds {
            let xt = self.var_tys[*x].clone();
            let xv = || var(*x, xt.clone(), line);
            let null = TExpr { kind: TK::Intr(Intr::IsNull, vec![xv()]), ty: Ty::Bool, line };
            let mut tests = vec![TExpr { kind: TK::Not(Box::new(null)), ty: Ty::Bool, line }];
            for a in parts.iter().chain([a]) {
                if let Sym::E(c) = &a.c {
                    tests.push(within(c.clone(), MAX_COEF));
                }
                if let Sym::E(o) = &a.e {
                    tests.push(within(o.clone(), MAX_OFF));
                }
            }
            let len = TExpr { kind: TK::Intr(if *is_list { Intr::ListLen } else { Intr::ArrLen }, vec![xv()]), ty: Ty::Int, line };
            for end in [&lo, &hi] {
                let ix = Sym::add(Sym::mul(a.c.clone(), Sym::E(end.clone()), line), a.e.clone(), line).expr(line);
                if *low {
                    tests.push(bin(BinOp::Ge, ix.clone(), int(0, line)));
                }
                if *high {
                    tests.push(bin(BinOp::Lt, ix, len.clone()));
                }
            }
            for t in tests {
                if seen.insert(without_lines(&t)) {
                    ok = and(ok, t);
                }
            }
        }
        or(empty, ok)
    }
}

/// An expression as text, the same wherever it stands in the program.
fn without_lines(e: &TExpr) -> String {
    let text = format!("{:?}", e.kind);
    let mut parts = text.split("line: ");
    let mut out = parts.next().unwrap_or_default().to_string();
    for p in parts {
        out.push_str(p.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    out
}

fn var_int(v: usize, line: u32) -> TExpr {
    var(v, Ty::Int, line)
}

fn wrap(idx: &mut TExpr) {
    if matches!(idx.kind, TK::InBounds(_)) {
        return;
    }
    let line = idx.line;
    let inner = std::mem::replace(idx, int(0, line));
    let mut inner = inner;
    no_overflow(&mut inner);
    *idx = TExpr { kind: TK::InBounds(Box::new(inner)), ty: Ty::Int, line };
}
