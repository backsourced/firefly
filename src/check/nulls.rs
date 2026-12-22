//! Null safety.
//!
//! `T?` (`Ty::Nullable`) is a reference that may be null; a plain class / struct / list / ...
//! type may not. Nullable types exist only in the checker: they are erased to `T` (same
//! representation, null = 0) before code generation, so they cost nothing at run time.
//!
//! * `T` converts to `T?` implicitly; `T?` to `T` only through `!!` (checked at run time),
//!   `?? default`, or narrowing: inside `if x != null { ... }` (and after
//!   `if x == null { return/throw/break/continue }`, in the right operand of `x != null && ...`,
//!   in a `while x != null` body) a local variable or parameter `x` has type `T`.
//!   An assignment of a nullable value ends the narrowing.
//! * `x?.f` / `x?.m()`: null if `x` is null; on a non-nullable result type it must be followed by
//!   `??` (`p?.score ?? 0`). `x?` on Option / Result keeps its old meaning.
//! * `if let p = x { }` / match arms binding a `T?` value: match only non-null values.
//! * Only reference types can be nullable: not numbers, bools, chars, strings (an unset string
//!   is "", never null) or value structs — use Option<T> for those.
//! * Migration: class fields of a non-nullable reference type with no initializer must be
//!   assigned in every constructor (see class.rs), and such locals need an initializer.

use super::expr::{bx, mk};
use super::*;

impl Checker {
    /// `deep` with every `T?` replaced by `T` (derived JSON and reflection treat a null
    /// reference as `null` whatever the static type says).
    pub fn deep_nn(&self, t: &Ty) -> Ty {
        fn strip(t: Ty) -> Ty {
            match t {
                Ty::Nullable(x) => strip(*x),
                Ty::Array(x) => Ty::Array(Box::new(strip(*x))),
                Ty::List(x) => Ty::List(Box::new(strip(*x))),
                Ty::Map(k, v) => Ty::Map(Box::new(strip(*k)), Box::new(strip(*v))),
                Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(strip).collect()),
                Ty::Fn(ps, r) => Ty::Fn(ps.into_iter().map(strip).collect(), Box::new(strip(*r))),
                Ty::Adt(n, a) => Ty::Adt(n, a.into_iter().map(strip).collect()),
                o => o,
            }
        }
        strip(self.deep(t))
    }

    /// Can values of type `t` be null (pointer representation)? `None`: not known yet.
    pub fn ref_like(&self, t: &Ty) -> Option<bool> {
        match self.shallow(t) {
            Ty::Var(_) => None,
            Ty::Adt(n, _) => Some(!self.values.contains(&n)),
            Ty::List(_) | Ty::Map(..) | Ty::Array(_) | Ty::Fn(..) | Ty::Tuple(_) | Ty::Nullable(_) => Some(true),
            _ => Some(false),
        }
    }

    fn not_nullable_msg(&self, t: &Ty) -> String {
        let why = match self.shallow(t) {
            Ty::Str => "a string is never null (an unset string is \"\")".to_string(),
            Ty::Adt(n, _) if self.values.contains(&n) => format!("'{n}' is a value struct, which is never null"),
            Ty::Nullable(_) => "it is already nullable".to_string(),
            _ => format!("{} is not a reference type", self.show(t)),
        };
        format!("type '{}?' is not allowed: {why}; use Option<{}> for an optional value", self.show(t), self.show(t))
    }

    /// `T?` from a type expression.
    pub fn nullable_of(&mut self, t: Ty, line: u32, col: u32) -> Result<Ty> {
        if let Ty::Nullable(_) = self.shallow(&t) {
            return Ok(self.shallow(&t));
        }
        if self.ref_like(&t) == Some(false) {
            return err(line, col, self.not_nullable_msg(&t));
        }
        Ok(Ty::Nullable(Box::new(t)))
    }

    /// After inference (generic instances): `T?` with `T` bound to a non-reference type.
    pub fn check_nullable_inner(&mut self, t: &Ty) -> Result<()> {
        if self.ref_like(t) == Some(false) {
            return err(self.st.zline, 1, self.not_nullable_msg(t));
        }
        Ok(())
    }

    pub fn nullable_inner(&self, t: &Ty) -> Option<Ty> {
        match self.shallow(t) {
            Ty::Nullable(x) => Some(*x),
            _ => None,
        }
    }

    pub fn null_lit(&mut self, hint: Option<&Ty>, line: u32) -> TExpr {
        let ty = match hint.map(|h| self.shallow(h)) {
            Some(Ty::Nullable(x)) => Ty::Nullable(x),
            _ => {
                let v = self.fresh();
                Ty::Nullable(Box::new(v))
            }
        };
        mk(TK::Int(0), ty, line)
    }

    pub fn is_null_ident(&mut self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Ident(n) if n == "null") && self.lookup_var("null").is_none()
    }

    /// `x == null` / `x != null` (either order); None if neither side is `null`.
    pub fn check_null_compare(&mut self, op: BinOp, a: &Expr, b: &Expr, e: &Expr) -> Result<Option<TExpr>> {
        if !matches!(op, BinOp::Eq | BinOp::Ne) {
            return Ok(None);
        }
        let other = if self.is_null_ident(b) {
            a
        } else if self.is_null_ident(a) {
            b
        } else {
            return Ok(None);
        };
        let x = self.check_expr(other, None)?;
        if self.ref_like(&x.ty) == Some(false) {
            return err(e.line, e.col, format!("a {} value is never null", self.show(&x.ty)));
        }
        let t = mk(TK::Intr(Intr::IsNull, vec![x]), Ty::Bool, e.line);
        Ok(Some(if op == BinOp::Ne { mk(TK::Not(bx(t)), Ty::Bool, e.line) } else { t }))
    }

    /// Error for using a nullable value where a non-null one is required.
    pub fn null_use_err<T>(&self, t: &Ty, what: &str, line: u32, col: u32) -> Result<T> {
        err(
            line,
            col,
            format!("{what}: this value has type {} and may be null; use `?.`, `!!`, `?? default`, or check `!= null` first", self.show(t)),
        )
    }

    /// `x!!`
    pub fn check_not_null(&mut self, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let line = e.line;
        let x = self.check_expr(&args[0].value, None)?;
        let Some(inner) = self.nullable_inner(&x.ty) else {
            return Ok(x);
        };
        let tmp = self.new_var(inner.clone());
        let fail = mk(TK::Intr(Intr::Panic, vec![mk(TK::Str("null value (`!!` on a null reference)".into()), Ty::Str, line)]), Ty::Never, line);
        let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), inner.clone(), line)]), Ty::Bool, line);
        let body = mk(TK::If(bx(isnull), bx(fail), bx(mk(TK::Var(tmp), inner.clone(), line))), inner.clone(), line);
        let mut x = x;
        x.ty = inner.clone();
        Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(x))], bx(body)), inner, line))
    }

    /// `a ?? b`
    pub fn check_coalesce(&mut self, args: &[Arg], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let line = e.line;
        let (a, b) = (&args[0].value, &args[1].value);
        let safe = match &a.kind {
            ExprKind::Field(o, _) | ExprKind::MethodCall { recv: o, .. } => matches!(o.kind, ExprKind::Try(_)),
            _ => false,
        };
        if safe {
            self.null_scalar_ok = true;
        }
        let x = self.check_expr(a, None);
        self.null_scalar_ok = false;
        let x = x?;
        // `p?.score ?? 0`: the safe-navigation node's null branch becomes the default
        if let TK::Block(stmts, body) = &x.kind {
            if let TK::If(c, _, v) = &body.kind {
                if matches!(&c.kind, TK::Intr(Intr::IsNull, _)) && self.ref_like(&v.ty) == Some(false) {
                    let vt = v.ty.clone();
                    let d = self.check_to(b, &vt)?;
                    let body = mk(TK::If(c.clone(), bx(d), v.clone()), vt.clone(), line);
                    return Ok(mk(TK::Block(stmts.clone(), bx(body)), vt, line));
                }
            }
        }
        let Some(inner) = self.nullable_inner(&x.ty) else {
            return err(a.line, a.col, format!("the left side of `??` has type {}, which is never null", self.show(&x.ty)));
        };
        // the result is `T` unless the default itself may be null
        let d = self.check_expr(b, Some(hint.cloned().as_ref().unwrap_or(&inner)))?;
        let (rty, d) = if self.nullable_inner(&d.ty).is_some() {
            let t = Ty::Nullable(Box::new(inner.clone()));
            (t.clone(), self.coerce(d, &t, b.line, b.col)?)
        } else {
            (inner.clone(), self.coerce(d, &inner, b.line, b.col)?)
        };
        let tmp = self.new_var(inner.clone());
        let mut x = x;
        x.ty = inner.clone();
        let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), inner.clone(), line)]), Ty::Bool, line);
        let body = mk(TK::If(bx(isnull), bx(d), bx(mk(TK::Var(tmp), rty.clone(), line))), rty.clone(), line);
        Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(x))], bx(body)), rty, line))
    }

    /// `recv?.<rest>` where `recv` is nullable: `rest` is checked against a non-null temporary.
    pub fn safe_nav(&mut self, recv: TExpr, e: &Expr, rest: impl FnOnce(&mut Self, TExpr) -> Result<TExpr>) -> Result<TExpr> {
        let line = e.line;
        let scalar_ok = std::mem::take(&mut self.null_scalar_ok);
        let inner = self.nullable_inner(&recv.ty).expect("nullable receiver");
        let tmp = self.new_var(inner.clone());
        let mut recv = recv;
        recv.ty = inner.clone();
        let v = rest(self, mk(TK::Var(tmp), inner.clone(), line))?;
        let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), inner.clone(), line)]), Ty::Bool, line);
        let vty = self.shallow(&v.ty);
        let body = if matches!(vty, Ty::Void) {
            mk(TK::If(bx(isnull), bx(mk(TK::Unit, Ty::Void, line)), bx(v)), Ty::Void, line)
        } else {
            let (rty, v) = match self.ref_like(&vty) {
                Some(false) if !scalar_ok => {
                    return err(
                        e.line,
                        e.col,
                        format!("`?.` gives {} here, which cannot be null; add a default: `... ?? value` (or use `!!.`)", self.show(&vty)),
                    )
                }
                Some(false) => (vty.clone(), v),
                _ => match vty {
                    Ty::Nullable(_) => (vty.clone(), v),
                    _ => {
                        let t = Ty::Nullable(Box::new(vty.clone()));
                        let mut v = v;
                        v.ty = t.clone();
                        (t, v)
                    }
                },
            };
            let null = mk(TK::Int(0), rty.clone(), line);
            mk(TK::If(bx(isnull), bx(null), bx(v)), rty, line)
        };
        let ty = body.ty.clone();
        Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(recv))], bx(body)), ty, line))
    }

    // ------------------------------------------------------------ narrowing

    /// Local variables proven non-null when `cond` is true (`.0`) / false (`.1`).
    pub fn null_facts(&mut self, cond: &Expr) -> (Vec<usize>, Vec<usize>) {
        match &cond.kind {
            ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), a, b) => {
                let name = if self.is_null_ident(b) {
                    a
                } else if self.is_null_ident(a) {
                    b
                } else {
                    return (vec![], vec![]);
                };
                let ExprKind::Ident(n) = &name.kind else { return (vec![], vec![]) };
                let Some(id) = self.nullable_local(n) else { return (vec![], vec![]) };
                if *op == BinOp::Ne {
                    (vec![id], vec![])
                } else {
                    (vec![], vec![id])
                }
            }
            ExprKind::Binary(BinOp::And, a, b) => {
                let (mut t1, _) = self.null_facts(a);
                let (t2, _) = self.null_facts(b);
                t1.extend(t2);
                (t1, vec![])
            }
            ExprKind::Binary(BinOp::Or, a, b) => {
                let (_, mut f1) = self.null_facts(a);
                let (_, f2) = self.null_facts(b);
                f1.extend(f2);
                (vec![], f1)
            }
            ExprKind::Unary(UnOp::Not, x) => {
                let (t, f) = self.null_facts(x);
                (f, t)
            }
            _ => (vec![], vec![]),
        }
    }

    /// A local (of the current function) whose declared type is nullable.
    fn nullable_local(&mut self, name: &str) -> Option<usize> {
        let c = self.st.ctxs.last()?;
        let id = c.scopes.iter().rev().find_map(|s| s.get(name).copied()).or_else(|| c.cap_names.get(name).copied())?;
        matches!(self.shallow(&c.var_tys[id]), Ty::Nullable(_)).then_some(id)
    }

    pub fn narrow(&mut self, ids: &[usize]) {
        let c = self.ctx();
        for &id in ids {
            c.narrowed.insert(id);
        }
    }

    /// Run `f` with `ids` narrowed, restoring the narrowing state afterwards.
    pub fn with_narrowed<T>(&mut self, ids: &[usize], f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.ctx().narrowed.clone();
        self.narrow(ids);
        let r = f(self);
        self.ctx().narrowed = saved;
        r
    }

    /// The type a variable is seen with: `T` for a narrowed `T?`.
    pub fn narrowed_ty(&self, level: usize, id: usize, ty: Ty) -> Ty {
        if self.st.ctxs[level].narrowed.contains(&id) {
            if let Ty::Nullable(x) = self.shallow(&ty) {
                return *x;
            }
        }
        ty
    }

    /// Statement-level narrowing: after `if x == null { <exits> }` (no else), `x` is non-null.
    pub fn narrow_after_if(&mut self, s: &Stmt) {
        if let StmtKind::Expr(Expr { kind: ExprKind::If { cond, then_b, else_b: None }, .. }) = &s.kind {
            if super::exc::ast_exits(then_b) {
                let (_, f) = self.null_facts(cond);
                self.narrow(&f);
            }
        }
    }

    /// A class field of a non-nullable reference type without an initializer must be assigned
    /// by every constructor (statement at the top level of its body, `f = ...` or
    /// `this.f = ...`, or a call of another constructor with `this(...)`).
    pub fn check_field_init(&mut self, c: &ClassItem) -> Result<()> {
        for f in &c.fields {
            if f.is_static || f.init.is_some() {
                continue;
            }
            let env: HashMap<String, Ty> = c.generics.iter().map(|g| (g.name.clone(), self.fresh())).collect();
            if !matches!(&f.ty.kind, TyKind::Named(n, _) if n != "?") && !matches!(f.ty.kind, TyKind::Array(_) | TyKind::Fn(..) | TyKind::Tuple(_)) {
                continue;
            }
            let t = match self.with_env(env, |s| s.resolve_ty(&f.ty)) {
                Ok(t) => t,
                Err(_) => continue,
            };
            if self.ref_like(&t) != Some(true) || matches!(t, Ty::Var(_)) {
                continue;
            }
            let assigns = |body: &Option<Vec<Stmt>>| -> bool {
                body.as_ref().is_some_and(|b| {
                    b.iter().any(|s| match &s.kind {
                        StmtKind::Assign { target, op: None, .. } => match &target.kind {
                            ExprKind::Ident(n) => *n == f.name,
                            ExprKind::Field(o, n) => *n == f.name && matches!(&o.kind, ExprKind::Ident(t) if t == "this" || t == "self"),
                            _ => false,
                        },
                        StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. }) => matches!(&callee.kind, ExprKind::Ident(n) if n == "this" || n == "self"),
                        _ => false,
                    })
                })
            };
            let (fname, ts) = (f.name.clone(), self.show(&t));
            let fix = format!("give it an initializer, assign it in every constructor, or declare it `{ts}?` (may be null)");
            if c.ctors.is_empty() {
                return err(f.line, f.col, format!("field '{fname}' of type {ts} is never initialized: {fix}"));
            }
            for k in &c.ctors {
                if !assigns(&k.body) {
                    return err(k.line, k.col, format!("this constructor does not initialize field '{fname}' of type {ts}: {fix}"));
                }
            }
        }
        Ok(())
    }

    /// Entering a loop: variables assigned anywhere in its body are no longer narrowed (the
    /// assignment may run before a later iteration's uses).
    pub fn unnarrow_assigned(&mut self, body: &[Stmt]) {
        if self.st.ctxs.is_empty() || self.ctx().narrowed.is_empty() {
            return;
        }
        let mut names = HashSet::new();
        assigned_in(body, &mut names);
        for n in names {
            if let Some(id) = self.nullable_local(&n) {
                self.ctx().narrowed.remove(&id);
            }
        }
    }

    /// `str(x)` for a reference that may be null: a cached function `if x == null "null" else ...`.
    pub fn null_safe_str(&mut self, x: TExpr, quote: bool, line: u32) -> Result<TExpr> {
        let ty = x.ty.clone();
        let key = (Ty::Nullable(Box::new(ty.clone())), quote);
        let idx = match self.repr_cache.get(&key) {
            Some(&i) => i,
            None => {
                let idx = self.funcs.len();
                self.funcs.push(None);
                self.repr_cache.insert(key, idx);
                let v = || mk(TK::Var(0), ty.clone(), line);
                let inner = self.lower_to_str_raw(v(), quote, line)?;
                let isnull = mk(TK::Intr(Intr::IsNull, vec![v()]), Ty::Bool, line);
                let body = mk(TK::If(bx(isnull), bx(mk(TK::Str("null".into()), Ty::Str, line)), bx(inner)), Ty::Str, line);
                let mut f = TFunc { name: format!("str?<{}>", ty.display()), params: vec![0], ret: Ty::Str, body: vec![TStmt::Return(Some(body))], var_tys: vec![ty.clone()] };
                self.zonk_func(&mut f)?;
                self.funcs[idx] = Some(f);
                idx
            }
        };
        Ok(mk(TK::Call(FnRef::Done(idx), vec![x]), Ty::Str, line))
    }
}

fn assigned_in(stmts: &[Stmt], out: &mut HashSet<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::Assign { target: Expr { kind: ExprKind::Ident(n), .. }, value, .. } => {
                out.insert(n.clone());
                assigned_expr(value, out);
            }
            StmtKind::Assign { value, .. } | StmtKind::Expr(value) | StmtKind::Throw(value) => assigned_expr(value, out),
            StmtKind::Decl { init: Some(e), .. } | StmtKind::Return(Some(e)) => assigned_expr(e, out),
            StmtKind::DeclPat { init, .. } => assigned_expr(init, out),
            StmtKind::While { body, .. } | StmtKind::For { body, .. } | StmtKind::ForEach { body, .. } | StmtKind::Unsafe(body) => assigned_in(body, out),
            StmtKind::Labeled(_, b) => assigned_in(std::slice::from_ref(&**b), out),
            StmtKind::Try { body, catches, finally } => {
                assigned_in(body, out);
                for c in catches {
                    assigned_in(&c.body, out);
                }
                if let Some(f) = finally {
                    assigned_in(f, out);
                }
            }
            _ => {}
        }
    }
}

fn assigned_expr(e: &Expr, out: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::If { then_b, else_b, .. } => {
            assigned_in(then_b, out);
            if let Some(b) = else_b {
                assigned_in(b, out);
            }
        }
        ExprKind::Match { arms, .. } => {
            for a in arms {
                assigned_in(&a.body, out);
            }
        }
        ExprKind::Lambda { body: LambdaBody::Block(b), .. } => assigned_in(b, out),
        _ => {}
    }
}
