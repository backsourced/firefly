//! Static type checker. Lowers the AST into a typed tree (HIR) in which every
//! implicit int -> float promotion is an explicit node, so code generation is
//! purely mechanical.

use crate::ast::*;
use crate::error::{FireflyError, Result};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Void,
    IntArr,
    FloatArr,
    /// Only valid as a direct argument of `print` (string literals, `fmt(..)`).
    Str,
}

impl Ty {
    pub fn name(self) -> &'static str {
        match self {
            Ty::Int => "int",
            Ty::Float => "float",
            Ty::Bool => "bool",
            Ty::Void => "void",
            Ty::IntArr => "int[]",
            Ty::FloatArr => "float[]",
            Ty::Str => "string",
        }
    }
    pub fn is_arr(self) -> bool {
        matches!(self, Ty::IntArr | Ty::FloatArr)
    }
    pub fn elem(self) -> Ty {
        match self {
            Ty::IntArr => Ty::Int,
            Ty::FloatArr => Ty::Float,
            _ => unreachable!("elem of non-array"),
        }
    }
    pub fn arr_of(elem: Ty) -> Ty {
        match elem {
            Ty::Int => Ty::IntArr,
            Ty::Float => Ty::FloatArr,
            _ => unreachable!("array of non-numeric"),
        }
    }
    pub fn is_num(self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }
}

fn from_name(t: TypeName) -> Ty {
    match t {
        TypeName::Int => Ty::Int,
        TypeName::Float => Ty::Float,
        TypeName::Bool => Ty::Bool,
        TypeName::IntArr => Ty::IntArr,
        TypeName::FloatArr => Ty::FloatArr,
        TypeName::Void => Ty::Void,
        TypeName::Infer => unreachable!("var handled by caller"),
    }
}

// ------------------------------------------------------------------- HIR

#[derive(Debug)]
pub struct TFunc {
    pub name: String,
    pub params: Vec<usize>,
    pub ret: Ty,
    pub body: Vec<TStmt>,
    /// Type of every local variable, indexed by variable id (params first).
    pub var_tys: Vec<Ty>,
}

#[derive(Debug)]
pub enum TStmt {
    /// Declare (and optionally initialise); `None` means zero-initialise.
    Let(usize, Option<TExpr>),
    Set(usize, TExpr),
    SetIndex { arr: TExpr, idx: TExpr, op: Option<BinOp>, val: TExpr, line: u32 },
    Expr(TExpr),
    If(TExpr, Vec<TStmt>, Vec<TStmt>),
    While(TExpr, Vec<TStmt>),
    For { var: usize, start: TExpr, end: TExpr, inclusive: bool, step: i64, body: Vec<TStmt> },
    Break,
    Continue,
    Return(Option<TExpr>),
}

#[derive(Debug)]
pub struct TExpr {
    pub kind: TK,
    pub ty: Ty,
    pub line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// array op array
    AA,
    /// array op scalar
    AS,
    /// scalar op array
    SA,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bi {
    Print,
    Fmt,
    Sqrt,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Exp,
    Ln,
    Log10,
    Floor,
    Ceil,
    Round,
    Abs,
    Pow,
    Atan2,
    Min,
    Max,
    Len,
    Sum,
    Dot,
    Copy,
    Rand,
    Seed,
    Clock,
}

#[derive(Debug)]
pub enum TK {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Var(usize),
    Neg(Box<TExpr>),
    Not(Box<TExpr>),
    /// Scalar arithmetic / comparison; both operands have the same type.
    Bin(BinOp, Box<TExpr>, Box<TExpr>),
    /// Element-wise array arithmetic.
    ArrBin(BinOp, Shape, Box<TExpr>, Box<TExpr>),
    And(Box<TExpr>, Box<TExpr>),
    Or(Box<TExpr>, Box<TExpr>),
    Call(usize, Vec<TExpr>),
    Builtin(Bi, Vec<TExpr>),
    Index(Box<TExpr>, Box<TExpr>),
    NewArr(Box<TExpr>),
    ArrLit(Vec<TExpr>),
    IntToFloat(Box<TExpr>),
    FloatToInt(Box<TExpr>),
}

pub struct Checked {
    pub funcs: Vec<TFunc>,
    /// Index of the implicit main function inside `funcs`.
    pub main: usize,
}

// --------------------------------------------------------------- checker

struct Sig {
    params: Vec<Ty>,
    ret: Ty,
}

struct Checker {
    sigs: Vec<Sig>,
    names: HashMap<String, usize>,
}

struct FnCtx {
    scopes: Vec<HashMap<String, usize>>,
    var_tys: Vec<Ty>,
    ret: Ty,
    loop_depth: u32,
}

impl FnCtx {
    fn declare(&mut self, name: &str, ty: Ty, line: u32, col: u32) -> Result<usize> {
        if self.scopes.last().unwrap().contains_key(name) {
            return Err(FireflyError::new(line, col, format!("'{name}' is already declared in this scope")));
        }
        for s in &self.scopes {
            if s.contains_key(name) {
                return Err(FireflyError::new(
                    line,
                    col,
                    format!("'{name}' shadows a variable from an enclosing scope; pick another name"),
                ));
            }
        }
        let id = self.var_tys.len();
        self.var_tys.push(ty);
        self.scopes.last_mut().unwrap().insert(name.to_string(), id);
        Ok(id)
    }
    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }
}

fn te(kind: TK, ty: Ty, line: u32) -> TExpr {
    TExpr { kind, ty, line }
}

pub fn check(prog: &Program) -> Result<Checked> {
    let mut ck = Checker { sigs: Vec::new(), names: HashMap::new() };

    // pass 1: collect signatures
    for f in &prog.funcs {
        if is_builtin_name(&f.name) {
            return Err(FireflyError::new(f.line, f.col, format!("'{}' is a built-in function name", f.name)));
        }
        if ck.names.contains_key(&f.name) {
            return Err(FireflyError::new(f.line, f.col, format!("function '{}' is defined twice", f.name)));
        }
        let params = f.params.iter().map(|p| from_name(p.ty)).collect();
        ck.names.insert(f.name.clone(), ck.sigs.len());
        ck.sigs.push(Sig { params, ret: from_name(f.ret) });
    }

    // pass 2: check bodies
    let mut funcs = Vec::new();
    for f in &prog.funcs {
        funcs.push(ck.check_func(f)?);
    }

    // implicit main
    let mut cx = FnCtx { scopes: vec![HashMap::new()], var_tys: Vec::new(), ret: Ty::Void, loop_depth: 0 };
    let body = ck.check_block_noscope(&prog.main, &mut cx)?;
    funcs.push(TFunc { name: "__main".into(), params: vec![], ret: Ty::Void, body, var_tys: cx.var_tys });
    let main = funcs.len() - 1;
    Ok(Checked { funcs, main })
}

fn is_builtin_name(n: &str) -> bool {
    builtin_of(n).is_some() || matches!(n, "print" | "fmt" | "int" | "float" | "PI" | "E" | "TAU")
}

fn builtin_of(n: &str) -> Option<Bi> {
    Some(match n {
        "sqrt" => Bi::Sqrt,
        "sin" => Bi::Sin,
        "cos" => Bi::Cos,
        "tan" => Bi::Tan,
        "asin" => Bi::Asin,
        "acos" => Bi::Acos,
        "atan" => Bi::Atan,
        "exp" => Bi::Exp,
        "ln" => Bi::Ln,
        "log10" => Bi::Log10,
        "floor" => Bi::Floor,
        "ceil" => Bi::Ceil,
        "round" => Bi::Round,
        "abs" => Bi::Abs,
        "pow" => Bi::Pow,
        "atan2" => Bi::Atan2,
        "min" => Bi::Min,
        "max" => Bi::Max,
        "len" => Bi::Len,
        "sum" => Bi::Sum,
        "dot" => Bi::Dot,
        "copy" => Bi::Copy,
        "rand" => Bi::Rand,
        "seed" => Bi::Seed,
        "clock" => Bi::Clock,
        _ => return None,
    })
}

impl Checker {
    fn check_func(&self, f: &Func) -> Result<TFunc> {
        let ret = from_name(f.ret);
        let mut cx = FnCtx { scopes: vec![HashMap::new()], var_tys: Vec::new(), ret, loop_depth: 0 };
        let mut params = Vec::new();
        for p in &f.params {
            let id = cx.declare(&p.name, from_name(p.ty), p.line, p.col)?;
            params.push(id);
        }
        let body = self.check_block(&f.body, &mut cx)?;
        if ret != Ty::Void && !always_returns(&body) {
            return Err(FireflyError::new(
                f.line,
                f.col,
                format!("function '{}' may reach its end without returning a {} value", f.name, ret.name()),
            ));
        }
        Ok(TFunc { name: f.name.clone(), params, ret, body, var_tys: cx.var_tys })
    }

    fn check_block(&self, stmts: &[Stmt], cx: &mut FnCtx) -> Result<Vec<TStmt>> {
        cx.scopes.push(HashMap::new());
        let r = self.check_block_noscope(stmts, cx);
        cx.scopes.pop();
        r
    }

    fn check_block_noscope(&self, stmts: &[Stmt], cx: &mut FnCtx) -> Result<Vec<TStmt>> {
        let mut out = Vec::new();
        for s in stmts {
            if let Some(t) = self.check_stmt(s, cx)? {
                out.push(t);
            }
        }
        Ok(out)
    }

    /// Convert `e` to type `want` (allowing int -> float), or error.
    fn coerce(&self, e: TExpr, want: Ty, what: &str, col_line: (u32, u32)) -> Result<TExpr> {
        if e.ty == want {
            return Ok(e);
        }
        if e.ty == Ty::Int && want == Ty::Float {
            let line = e.line;
            return Ok(te(TK::IntToFloat(Box::new(e)), Ty::Float, line));
        }
        let hint = if e.ty == Ty::Float && want == Ty::Int { " (use int(x) to truncate explicitly)" } else { "" };
        Err(FireflyError::new(
            col_line.0,
            col_line.1,
            format!("{what}: expected {}, found {}{hint}", want.name(), e.ty.name()),
        ))
    }

    fn check_stmt(&self, s: &Stmt, cx: &mut FnCtx) -> Result<Option<TStmt>> {
        let (line, col) = (s.line, s.col);
        Ok(Some(match &s.kind {
            StmtKind::Decl { ty, name, init } => {
                if *ty == TypeName::Infer {
                    let Some(init) = init else {
                        return Err(FireflyError::new(line, col, "`var` needs an initial value to infer its type"));
                    };
                    let e = self.check_expr(init, cx)?;
                    if matches!(e.ty, Ty::Void | Ty::Str) {
                        return Err(FireflyError::new(init.line, init.col, format!("cannot store a {} value in a variable", e.ty.name())));
                    }
                    let id = cx.declare(name, e.ty, line, col)?;
                    TStmt::Let(id, Some(e))
                } else {
                    let want = from_name(*ty);
                    let init_e = match init {
                        Some(i) => Some(self.check_to(i, cx, want, &format!("initialising '{name}'"))?),
                        None => {
                            if want.is_arr() {
                                return Err(FireflyError::new(
                                    line,
                                    col,
                                    format!("array '{name}' needs an initial value, e.g. `new {}[n]`", want.elem().name()),
                                ));
                            }
                            None
                        }
                    };
                    // declare after checking the initialiser so `int x = x` is an error
                    let id = cx.declare(name, want, line, col)?;
                    TStmt::Let(id, init_e)
                }
            }
            StmtKind::Assign { target, op, value } => {
                if let (ExprKind::Ident(name), None) = (&target.kind, op) {
                    let Some(id) = cx.lookup(name) else {
                        return Err(FireflyError::new(target.line, target.col, format!("unknown variable '{name}'")));
                    };
                    let vty = cx.var_tys[id];
                    let rhs = self.check_to(value, cx, vty, &format!("assigning to '{name}'"))?;
                    return Ok(Some(TStmt::Set(id, rhs)));
                }
                let v = self.check_expr(value, cx)?;
                match &target.kind {
                    ExprKind::Ident(name) => {
                        let Some(id) = cx.lookup(name) else {
                            return Err(FireflyError::new(target.line, target.col, format!("unknown variable '{name}'")));
                        };
                        let vty = cx.var_tys[id];
                        let rhs = match op {
                            None => unreachable!("plain assignment handled above"),
                            Some(bop) => {
                                let cur = te(TK::Var(id), vty, target.line);
                                self.arith(*bop, cur, v, line, col)?
                            }
                        };
                        let rhs = self.coerce(rhs, vty, &format!("assigning to '{name}'"), (value.line, value.col))?;
                        TStmt::Set(id, rhs)
                    }
                    ExprKind::Index(a, i) => {
                        let arr = self.check_expr(a, cx)?;
                        if !arr.ty.is_arr() {
                            return Err(FireflyError::new(a.line, a.col, format!("cannot index a {}", arr.ty.name())));
                        }
                        let idx = self.check_expr(i, cx)?;
                        let idx = self.coerce(idx, Ty::Int, "array index", (i.line, i.col))?;
                        let ety = arr.ty.elem();
                        let val = self.coerce(v, ety, "assigning to array element", (value.line, value.col))?;
                        if let Some(bop) = op {
                            if !matches!(bop, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem) {
                                return Err(FireflyError::new(line, col, "unsupported compound assignment"));
                            }
                        }
                        TStmt::SetIndex { arr, idx, op: *op, val, line }
                    }
                    _ => unreachable!("parser only builds assignments to idents / indexes"),
                }
            }
            StmtKind::Expr(e) => {
                // the parser emits `true` for empty statements; drop those
                if let ExprKind::Bool(true) = e.kind {
                    return Ok(None);
                }
                if !matches!(e.kind, ExprKind::Call(..)) {
                    return Err(FireflyError::new(e.line, e.col, "this expression has no effect; only calls can be statements"));
                }
                TStmt::Expr(self.check_expr(e, cx)?)
            }
            StmtKind::If { cond, then_body, else_body } => {
                let c = self.check_cond(cond, cx, "if")?;
                let t = self.check_block(then_body, cx)?;
                let e = self.check_block(else_body, cx)?;
                TStmt::If(c, t, e)
            }
            StmtKind::While { cond, body } => {
                let c = self.check_cond(cond, cx, "while")?;
                cx.loop_depth += 1;
                let b = self.check_block(body, cx);
                cx.loop_depth -= 1;
                TStmt::While(c, b?)
            }
            StmtKind::For { var, start, end, inclusive, step, body } => {
                let st = self.check_expr(start, cx)?;
                let st = self.coerce(st, Ty::Int, "loop start", (start.line, start.col))?;
                let en = self.check_expr(end, cx)?;
                let en = self.coerce(en, Ty::Int, "loop end", (end.line, end.col))?;
                cx.scopes.push(HashMap::new());
                let id = cx.declare(var, Ty::Int, line, col);
                let id = match id {
                    Ok(i) => i,
                    Err(e) => {
                        cx.scopes.pop();
                        return Err(e);
                    }
                };
                cx.loop_depth += 1;
                let b = self.check_block(body, cx);
                cx.loop_depth -= 1;
                cx.scopes.pop();
                TStmt::For { var: id, start: st, end: en, inclusive: *inclusive, step: *step, body: b? }
            }
            StmtKind::Break => {
                if cx.loop_depth == 0 {
                    return Err(FireflyError::new(line, col, "`break` outside of a loop"));
                }
                TStmt::Break
            }
            StmtKind::Continue => {
                if cx.loop_depth == 0 {
                    return Err(FireflyError::new(line, col, "`continue` outside of a loop"));
                }
                TStmt::Continue
            }
            StmtKind::Return(v) => match (v, cx.ret) {
                (None, Ty::Void) => TStmt::Return(None),
                (None, r) => {
                    return Err(FireflyError::new(line, col, format!("this function must return a {}", r.name())));
                }
                (Some(e), Ty::Void) => {
                    return Err(FireflyError::new(e.line, e.col, "a void function cannot return a value"));
                }
                (Some(e), r) => TStmt::Return(Some(self.check_to(e, cx, r, "return value")?)),
            },
        }))
    }

    /// Check an array literal. `force` fixes the element type (from context).
    fn array_lit(&self, e: &Expr, items: &[Expr], cx: &mut FnCtx, force: Option<Ty>) -> Result<TExpr> {
        if items.is_empty() && force.is_none() {
            return Err(FireflyError::new(e.line, e.col, "empty array literal: use `new int[0]` or `new float[0]`"));
        }
        let mut xs = Vec::new();
        for it in items {
            xs.push((self.check_expr(it, cx)?, it.line, it.col));
        }
        let ety = force.unwrap_or_else(|| {
            if xs.iter().any(|(x, _, _)| x.ty == Ty::Float) { Ty::Float } else { Ty::Int }
        });
        let mut out = Vec::new();
        for (x, l, c) in xs {
            if !x.ty.is_num() {
                return Err(FireflyError::new(l, c, format!("array elements must be int or float, found {}", x.ty.name())));
            }
            out.push(self.coerce(x, ety, "array element", (l, c))?);
        }
        Ok(te(TK::ArrLit(out), Ty::arr_of(ety), e.line))
    }

    /// Check `e` and convert it to `want`; array literals adopt the wanted element type.
    fn check_to(&self, e: &Expr, cx: &mut FnCtx, want: Ty, what: &str) -> Result<TExpr> {
        if let (ExprKind::ArrayLit(items), true) = (&e.kind, want.is_arr()) {
            return self.array_lit(e, items, cx, Some(want.elem()));
        }
        let x = self.check_expr(e, cx)?;
        self.coerce(x, want, what, (e.line, e.col))
    }

    fn check_cond(&self, e: &Expr, cx: &mut FnCtx, what: &str) -> Result<TExpr> {
        let c = self.check_expr(e, cx)?;
        if c.ty != Ty::Bool {
            return Err(FireflyError::new(
                e.line,
                e.col,
                format!("`{what}` condition must be bool, found {} (write an explicit comparison)", c.ty.name()),
            ));
        }
        Ok(c)
    }

    /// Type an arithmetic/comparison operation on two already-checked operands.
    fn arith(&self, op: BinOp, l: TExpr, r: TExpr, line: u32, col: u32) -> Result<TExpr> {
        let bad = |l: &TExpr, r: &TExpr| {
            FireflyError::new(line, col, format!("cannot apply this operator to {} and {}", l.ty.name(), r.ty.name()))
        };
        let is_cmp = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne);

        // element-wise array arithmetic
        if l.ty.is_arr() || r.ty.is_arr() {
            if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
                return Err(FireflyError::new(line, col, "arrays support only + - * / element-wise (use a loop for anything else)"));
            }
            let (shape, arr_ty) = match (l.ty.is_arr(), r.ty.is_arr()) {
                (true, true) => {
                    if l.ty != r.ty {
                        return Err(bad(&l, &r));
                    }
                    (Shape::AA, l.ty)
                }
                (true, false) => (Shape::AS, l.ty),
                (false, true) => (Shape::SA, r.ty),
                _ => unreachable!(),
            };
            let ety = arr_ty.elem();
            let (l, r) = match shape {
                Shape::AA => (l, r),
                Shape::AS => {
                    let r = self.coerce(r, ety, "array operand", (line, col))?;
                    (l, r)
                }
                Shape::SA => {
                    let l = self.coerce(l, ety, "array operand", (line, col))?;
                    (l, r)
                }
            };
            return Ok(te(TK::ArrBin(op, shape, Box::new(l), Box::new(r)), arr_ty, line));
        }

        // scalar
        if l.ty == Ty::Bool && r.ty == Ty::Bool && matches!(op, BinOp::Eq | BinOp::Ne) {
            return Ok(te(TK::Bin(op, Box::new(l), Box::new(r)), Ty::Bool, line));
        }
        if !l.ty.is_num() || !r.ty.is_num() {
            return Err(bad(&l, &r));
        }
        let (l, r, ty) = if l.ty == r.ty {
            let t = l.ty;
            (l, r, t)
        } else if l.ty == Ty::Int {
            let ln = l.line;
            (te(TK::IntToFloat(Box::new(l)), Ty::Float, ln), r, Ty::Float)
        } else {
            let rn = r.line;
            (l, te(TK::IntToFloat(Box::new(r)), Ty::Float, rn), Ty::Float)
        };
        let out_ty = if is_cmp { Ty::Bool } else { ty };
        Ok(te(TK::Bin(op, Box::new(l), Box::new(r)), out_ty, line))
    }

    fn check_expr(&self, e: &Expr, cx: &mut FnCtx) -> Result<TExpr> {
        let line = e.line;
        Ok(match &e.kind {
            ExprKind::Int(v) => te(TK::Int(*v), Ty::Int, line),
            ExprKind::Float(v) => te(TK::Float(*v), Ty::Float, line),
            ExprKind::Bool(v) => te(TK::Bool(*v), Ty::Bool, line),
            ExprKind::Str(s) => te(TK::Str(s.clone()), Ty::Str, line),
            ExprKind::Ident(name) => {
                if let Some(id) = cx.lookup(name) {
                    te(TK::Var(id), cx.var_tys[id], line)
                } else {
                    match name.as_str() {
                        "PI" => te(TK::Float(std::f64::consts::PI), Ty::Float, line),
                        "E" => te(TK::Float(std::f64::consts::E), Ty::Float, line),
                        "TAU" => te(TK::Float(std::f64::consts::TAU), Ty::Float, line),
                        _ => {
                            return Err(FireflyError::new(
                                e.line,
                                e.col,
                                format!("unknown variable '{name}' (functions cannot see top-level variables; pass them as parameters)"),
                            ));
                        }
                    }
                }
            }
            ExprKind::Unary(op, inner) => {
                let x = self.check_expr(inner, cx)?;
                match op {
                    UnOp::Neg => {
                        if !x.ty.is_num() {
                            return Err(FireflyError::new(e.line, e.col, format!("cannot negate a {}", x.ty.name())));
                        }
                        let t = x.ty;
                        te(TK::Neg(Box::new(x)), t, line)
                    }
                    UnOp::Not => {
                        if x.ty != Ty::Bool {
                            return Err(FireflyError::new(e.line, e.col, format!("`!` needs a bool, found {}", x.ty.name())));
                        }
                        te(TK::Not(Box::new(x)), Ty::Bool, line)
                    }
                }
            }
            ExprKind::Binary(op, l, r) => {
                let lt = self.check_expr(l, cx)?;
                let rt = self.check_expr(r, cx)?;
                match op {
                    BinOp::And | BinOp::Or => {
                        if lt.ty != Ty::Bool || rt.ty != Ty::Bool {
                            return Err(FireflyError::new(
                                e.line,
                                e.col,
                                format!("&& and || need bool operands, found {} and {}", lt.ty.name(), rt.ty.name()),
                            ));
                        }
                        if *op == BinOp::And {
                            te(TK::And(Box::new(lt), Box::new(rt)), Ty::Bool, line)
                        } else {
                            te(TK::Or(Box::new(lt), Box::new(rt)), Ty::Bool, line)
                        }
                    }
                    _ => self.arith(*op, lt, rt, e.line, e.col)?,
                }
            }
            ExprKind::Index(a, i) => {
                let arr = self.check_expr(a, cx)?;
                if !arr.ty.is_arr() {
                    return Err(FireflyError::new(a.line, a.col, format!("cannot index a {}", arr.ty.name())));
                }
                let idx = self.check_expr(i, cx)?;
                let idx = self.coerce(idx, Ty::Int, "array index", (i.line, i.col))?;
                let ety = arr.ty.elem();
                te(TK::Index(Box::new(arr), Box::new(idx)), ety, line)
            }
            ExprKind::New(elem, len) => {
                let n = self.check_expr(len, cx)?;
                let n = self.coerce(n, Ty::Int, "array length", (len.line, len.col))?;
                let ety = from_name(*elem);
                te(TK::NewArr(Box::new(n)), Ty::arr_of(ety), line)
            }
            ExprKind::ArrayLit(items) => self.array_lit(e, items, cx, None)?,
            ExprKind::Call(name, args) => self.check_call(e, name, args, cx)?,
        })
    }

    fn check_call(&self, e: &Expr, name: &str, args: &[Expr], cx: &mut FnCtx) -> Result<TExpr> {
        let line = e.line;
        let (el, ec) = (e.line, e.col);

        // user-defined function
        if let Some(&fid) = self.names.get(name) {
            let sig = &self.sigs[fid];
            if args.len() != sig.params.len() {
                return Err(FireflyError::new(
                    el,
                    ec,
                    format!("'{name}' takes {} argument(s), but {} were given", sig.params.len(), args.len()),
                ));
            }
            let mut targs = Vec::new();
            for (i, a) in args.iter().enumerate() {
                targs.push(self.check_to(a, cx, sig.params[i], &format!("argument {} of '{name}'", i + 1))?);
            }
            return Ok(te(TK::Call(fid, targs), sig.ret, line));
        }

        let arity = |n: usize| -> Result<()> {
            if args.len() != n {
                Err(FireflyError::new(el, ec, format!("'{name}' takes {n} argument(s), but {} were given", args.len())))
            } else {
                Ok(())
            }
        };

        match name {
            "print" => {
                let mut xs = Vec::new();
                for a in args {
                    let x = self.check_expr(a, cx)?;
                    if x.ty == Ty::Void {
                        return Err(FireflyError::new(a.line, a.col, "cannot print a void value"));
                    }
                    xs.push(x);
                }
                Ok(te(TK::Builtin(Bi::Print, xs), Ty::Void, line))
            }
            "fmt" => {
                arity(2)?;
                let x = self.check_expr(&args[0], cx)?;
                let x = self.coerce(x, Ty::Float, "fmt value", (args[0].line, args[0].col))?;
                let d = self.check_expr(&args[1], cx)?;
                let d = self.coerce(d, Ty::Int, "fmt digits", (args[1].line, args[1].col))?;
                Ok(te(TK::Builtin(Bi::Fmt, vec![x, d]), Ty::Str, line))
            }
            "int" => {
                arity(1)?;
                let x = self.check_expr(&args[0], cx)?;
                match x.ty {
                    Ty::Int => Ok(x),
                    Ty::Float => Ok(te(TK::FloatToInt(Box::new(x)), Ty::Int, line)),
                    t => Err(FireflyError::new(el, ec, format!("cannot convert {} to int", t.name()))),
                }
            }
            "float" => {
                arity(1)?;
                let x = self.check_expr(&args[0], cx)?;
                match x.ty {
                    Ty::Float => Ok(x),
                    Ty::Int => Ok(te(TK::IntToFloat(Box::new(x)), Ty::Float, line)),
                    t => Err(FireflyError::new(el, ec, format!("cannot convert {} to float", t.name()))),
                }
            }
            "rand" | "clock" => {
                arity(0)?;
                let b = if name == "rand" { Bi::Rand } else { Bi::Clock };
                Ok(te(TK::Builtin(b, vec![]), Ty::Float, line))
            }
            "seed" => {
                arity(1)?;
                let x = self.check_expr(&args[0], cx)?;
                let x = self.coerce(x, Ty::Int, "seed", (args[0].line, args[0].col))?;
                Ok(te(TK::Builtin(Bi::Seed, vec![x]), Ty::Void, line))
            }
            "len" | "sum" | "copy" => {
                arity(1)?;
                let x = self.check_expr(&args[0], cx)?;
                if !x.ty.is_arr() {
                    return Err(FireflyError::new(args[0].line, args[0].col, format!("'{name}' needs an array, found {}", x.ty.name())));
                }
                Ok(match name {
                    "len" => te(TK::Builtin(Bi::Len, vec![x]), Ty::Int, line),
                    "sum" => {
                        let t = x.ty.elem();
                        te(TK::Builtin(Bi::Sum, vec![x]), t, line)
                    }
                    _ => {
                        let t = x.ty;
                        te(TK::Builtin(Bi::Copy, vec![x]), t, line)
                    }
                })
            }
            "dot" => {
                arity(2)?;
                let a = self.check_expr(&args[0], cx)?;
                let b = self.check_expr(&args[1], cx)?;
                if !a.ty.is_arr() || a.ty != b.ty {
                    return Err(FireflyError::new(el, ec, "dot(a, b) needs two arrays of the same type"));
                }
                let t = a.ty.elem();
                Ok(te(TK::Builtin(Bi::Dot, vec![a, b]), t, line))
            }
            "abs" => {
                arity(1)?;
                let x = self.check_expr(&args[0], cx)?;
                if !x.ty.is_num() {
                    return Err(FireflyError::new(el, ec, format!("abs needs a number, found {}", x.ty.name())));
                }
                let t = x.ty;
                Ok(te(TK::Builtin(Bi::Abs, vec![x]), t, line))
            }
            "min" | "max" => {
                arity(2)?;
                let a = self.check_expr(&args[0], cx)?;
                let b = self.check_expr(&args[1], cx)?;
                if !a.ty.is_num() || !b.ty.is_num() {
                    return Err(FireflyError::new(el, ec, format!("{name} needs two numbers")));
                }
                let bi = if name == "min" { Bi::Min } else { Bi::Max };
                if a.ty == Ty::Int && b.ty == Ty::Int {
                    Ok(te(TK::Builtin(bi, vec![a, b]), Ty::Int, line))
                } else {
                    let a = self.coerce(a, Ty::Float, "argument", (el, ec))?;
                    let b = self.coerce(b, Ty::Float, "argument", (el, ec))?;
                    Ok(te(TK::Builtin(bi, vec![a, b]), Ty::Float, line))
                }
            }
            "pow" | "atan2" => {
                arity(2)?;
                let mut xs = Vec::new();
                for a in args {
                    let x = self.check_expr(a, cx)?;
                    xs.push(self.coerce(x, Ty::Float, &format!("argument of '{name}'"), (a.line, a.col))?);
                }
                let bi = if name == "pow" { Bi::Pow } else { Bi::Atan2 };
                Ok(te(TK::Builtin(bi, xs), Ty::Float, line))
            }
            _ => {
                if let Some(bi) = builtin_of(name) {
                    // remaining: one-argument float math functions
                    arity(1)?;
                    let x = self.check_expr(&args[0], cx)?;
                    let x = self.coerce(x, Ty::Float, &format!("argument of '{name}'"), (args[0].line, args[0].col))?;
                    Ok(te(TK::Builtin(bi, vec![x]), Ty::Float, line))
                } else {
                    Err(FireflyError::new(el, ec, format!("unknown function '{name}'")))
                }
            }
        }
    }
}

// ------------------------------------------------------ return analysis

fn always_returns(stmts: &[TStmt]) -> bool {
    stmts.iter().any(stmt_returns)
}

fn stmt_returns(s: &TStmt) -> bool {
    match s {
        TStmt::Return(_) => true,
        TStmt::If(_, t, e) => always_returns(t) && always_returns(e),
        // `while true { ... }` never falls through unless it contains a break
        TStmt::While(c, body) => matches!(c.kind, TK::Bool(true)) && !has_break(body),
        _ => false,
    }
}

fn has_break(stmts: &[TStmt]) -> bool {
    stmts.iter().any(|s| match s {
        TStmt::Break => true,
        TStmt::If(_, t, e) => has_break(t) || has_break(e),
        _ => false, // breaks inside nested loops belong to those loops
    })
}
