//! Statements, blocks, `if`, `match` and patterns.

use super::expr::{bx, mk};
use super::*;

fn irref(p: Option<&TPatN>) -> bool {
    match p {
        None => true,
        Some(p) => matches!(p.pat, TPat::Wild | TPat::Bind(_)),
    }
}

impl Checker {
    pub fn check_stmts(&mut self, stmts: &[Stmt]) -> Result<Vec<TStmt>> {
        self.push_scope();
        let r = self.check_stmts_noscope(stmts);
        self.pop_scope();
        r
    }

    pub fn check_stmts_noscope(&mut self, stmts: &[Stmt]) -> Result<Vec<TStmt>> {
        let mut out = Vec::new();
        for s in stmts {
            let m = self.diag_mark();
            if let Err(e) = self.check_stmt(s, &mut out) {
                // report it and go on with the next statement (see diag.rs)
                self.recover_stmt(m, s, e);
            }
            self.narrow_after_if(s);
        }
        Ok(out)
    }

    fn in_loop<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let lbl = self.ctx().pending_label.take();
        self.ctx().loop_depth += 1;
        self.ctx().labels.push(lbl);
        let r = f(self);
        self.ctx().labels.pop();
        self.ctx().loop_depth -= 1;
        r
    }

    fn check_stmt(&mut self, s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let line = s.line;
        match &s.kind {
            StmtKind::Decl { ty, name, init } => {
                let t = self.resolve_ty(ty)?;
                let is_global = self.global_names.contains(name) && self.ctx().is_main && self.ctx().scopes.len() == 1;
                let is_boxed = !is_global && self.shared_vars.contains(&(name.clone(), s.line, s.col));
                if is_global && self.globals.contains_key(name) && !self.repl {
                    return err(s.line, s.col, format!("'{name}' is already declared in this scope"));
                }
                match init {
                    Some(e) => {
                        let v = self.check_expr(e, Some(&t))?;
                        let v = self.coerce(v, &t, e.line, e.col)?;
                        if matches!(self.shallow(&v.ty), Ty::Void) {
                            return err(e.line, e.col, "cannot store a void value in a variable");
                        }
                        if is_global {
                            let g = self.global_tys.len();
                            self.global_tys.push(t);
                            self.globals.insert(name.clone(), g);
                            out.push(TStmt::SetGlobal(g, v));
                        } else if is_boxed {
                            self.declare_boxed(name, t, v, s, out)?;
                        } else {
                            let id = self.declare(name, t, s.line, s.col)?;
                            out.push(TStmt::Let(id, Some(v)));
                        }
                    }
                    None => {
                        let st = self.shallow(&t);
                        if !matches!(st, Ty::Int | Ty::Float | Ty::Bool | Ty::Str) {
                            return err(
                                s.line,
                                s.col,
                                format!("variable '{name}' needs an initial value (only int, float, bool and string can be left uninitialised)"),
                            );
                        }
                        if is_global {
                            let g = self.global_tys.len();
                            self.global_tys.push(t);
                            self.globals.insert(name.clone(), g);
                        } else if is_boxed {
                            let zero = zero_expr(&st, s.line);
                            self.declare_boxed(name, t, zero, s, out)?;
                        } else {
                            let id = self.declare(name, t, s.line, s.col)?;
                            out.push(TStmt::Let(id, None));
                        }
                    }
                }
            }
            StmtKind::DeclPat { pat, init } => {
                let v = self.check_expr(init, None)?;
                self.destructure(pat, v, out)?;
            }
            StmtKind::Assign { target, op, value } => self.check_assign(target, *op, value, s, out)?,
            StmtKind::Expr(e) => {
                let te = self.check_expr_w(e, &Want::Discard)?;
                if te.ty != Ty::Void && matches!(e.kind, ExprKind::Unary(UnOp::Neg, _)) {
                    return err(e.line, e.col, "nothing is done with this value; to go on with the line before, write the `-` at its end");
                }
                out.push(TStmt::Expr(te));
            }
            StmtKind::While { cond, body } => {
                self.unnarrow_assigned(body);
                let c = self.check_to(cond, &Ty::Bool)?;
                let (yes, _) = self.null_facts(cond);
                let b = self.with_narrowed(&yes, |s| s.in_loop(|s| s.check_stmts(body)))?;
                out.push(TStmt::While(c, b));
            }
            StmtKind::For { var, start, end, inclusive, step, body } => {
                self.unnarrow_assigned(body);
                let a = self.check_to(start, &Ty::Int)?;
                let b = self.check_to(end, &Ty::Int)?;
                self.push_scope();
                let r = (|| -> Result<TStmt> {
                    let id = self.declare(var, Ty::Int, s.line, s.col)?;
                    let body = self.in_loop(|s| s.check_stmts(body))?;
                    Ok(TStmt::For { var: id, start: a, end: b, inclusive: *inclusive, step: *step, body })
                })();
                self.pop_scope();
                out.push(r?);
            }
            StmtKind::ForEach { vars, iter, body } => {
                self.unnarrow_assigned(body);
                self.check_foreach(vars, iter, body, s, out)?
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.ctx().loop_depth == 0 {
                    let w = if matches!(s.kind, StmtKind::Break) { "break" } else { "continue" };
                    return err(s.line, s.col, format!("'{w}' can only be used inside a loop"));
                }
                // (crossing try blocks: see exc.rs)
                self.emit_loop_jump(matches!(s.kind, StmtKind::Break), out);
            }
            StmtKind::Throw(x) => self.check_throw(x, s, out)?,
            StmtKind::Try { body, catches, finally } => self.check_try_stmt(body, catches, finally.as_deref(), s, out)?,
            StmtKind::Unsafe(body) => {
                self.ctx().unsafe_depth += 1;
                let r = self.check_stmts(body);
                self.ctx().unsafe_depth -= 1;
                let mut r = r?;
                self.unsafe_lines.extend(r.iter().map(crate::gpromote::first_line));
                crate::gpromote::stmts_mut(&mut r, &mut |e| {
                    self.unsafe_lines.insert(e.line);
                });
                out.extend(r);
            }
            StmtKind::Labeled(l, inner) => {
                self.ctx().pending_label = Some(l.clone());
                let r = self.check_stmt(inner, out);
                self.ctx().pending_label = None;
                r?;
            }
            StmtKind::BreakTo(l) | StmtKind::ContinueTo(l) => {
                let is_break = matches!(s.kind, StmtKind::BreakTo(_));
                let labels = self.ctx().labels.clone();
                let Some(pos) = labels.iter().rposition(|x| x.as_deref() == Some(l.as_str())) else {
                    return err(s.line, s.col, format!("there is no enclosing loop labelled '{l}'"));
                };
                self.emit_jump(is_break, pos, out);
            }
            StmtKind::Return(e) if self.ctx().throws_inner.is_some() => {
                let v = self.throws_return(e.as_ref(), s)?;
                self.emit_return(Some(v), out);
            }
            StmtKind::Return(e) if self.ctx().is_generator && !matches!(e, Some(Expr { kind: ExprKind::Bool(false), .. })) => {
                if let Some(e) = e {
                    return err(e.line, e.col, "a function with `yield` hands out its values with `yield`; `return` alone ends it");
                }
                self.emit_return(Some(mk(TK::Bool(false), Ty::Bool, line)), out);
            }
            StmtKind::Return(e) => {
                let ret = self.ctx().ret.clone();
                let mut rs = Vec::new();
                match e {
                    None => {
                        if !self.try_unify(&ret, &Ty::Void) {
                            return err(s.line, s.col, format!("this function must return a {} value", self.show(&ret)));
                        }
                        rs.push(TStmt::Return(None));
                    }
                    Some(e) => {
                        if self.shallow(&ret) == Ty::Void {
                            return err(e.line, e.col, "a function that returns void cannot return a value");
                        }
                        let v = self.check_to(e, &ret)?;
                        rs.push(TStmt::Return(Some(v)));
                    }
                }
                // (leaving try blocks with `finally`: see exc.rs)
                if let Some(TStmt::Return(v)) = rs.pop() {
                    self.emit_return(v, out);
                }
            }
        }
        let _ = line;
        Ok(())
    }

    /// `var (a, (b, _)) = expr`
    fn destructure(&mut self, pat: &Pattern, v: TExpr, out: &mut Vec<TStmt>) -> Result<()> {
        match &pat.kind {
            PatKind::Wild => {
                out.push(TStmt::Expr(v));
                Ok(())
            }
            PatKind::Ident(name) => {
                if matches!(self.shallow(&v.ty), Ty::Void) {
                    return err(pat.line, pat.col, "cannot store a void value in a variable");
                }
                let id = self.declare(name, v.ty.clone(), pat.line, pat.col)?;
                out.push(TStmt::Let(id, Some(v)));
                Ok(())
            }
            PatKind::Tuple(ps) => {
                let t = self.shallow(&v.ty);
                let Ty::Tuple(ts) = t else {
                    return err(pat.line, pat.col, format!("cannot destructure a value of type {} as a tuple", self.show(&t)));
                };
                if ts.len() != ps.len() {
                    return err(pat.line, pat.col, format!("the tuple has {} elements, but the pattern has {}", ts.len(), ps.len()));
                }
                let tmp = self.new_var(v.ty.clone());
                let tty = v.ty.clone();
                out.push(TStmt::Let(tmp, Some(v)));
                for (i, p) in ps.iter().enumerate() {
                    let f = mk(TK::Field(bx(mk(TK::Var(tmp), tty.clone(), pat.line)), i), ts[i].clone(), pat.line);
                    self.destructure(p, f, out)?;
                }
                Ok(())
            }
            _ => err(pat.line, pat.col, "only names, `_` and tuples can be used to destructure in a declaration; use `match` for other patterns"),
        }
    }

    /// Declare a variable that closures assign: it lives in a one-element List shared with them.
    fn declare_boxed(&mut self, name: &str, t: Ty, init: TExpr, s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let lt = Ty::List(Box::new(t));
        let id = self.declare(name, lt.clone(), s.line, s.col)?;
        self.ctx().boxed.insert(id);
        out.push(TStmt::Let(id, Some(mk(TK::Intr(Intr::ListNew, vec![]), lt.clone(), s.line))));
        let cell = mk(TK::Var(id), lt, s.line);
        out.push(TStmt::Expr(mk(TK::Intr(Intr::Rt("firefly_list_push", false), vec![cell, init]), Ty::Void, s.line)));
        Ok(())
    }

    // --------------------------------------------------------- assignment

    fn check_assign(&mut self, target: &Expr, op: Option<BinOp>, value: &Expr, s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let line = s.line;
        match &target.kind {
            ExprKind::Ident(name) => {
                let Some((id, ty)) = self.lookup_var(name) else {
                    if let Some(fe) = self.implicit_field(name, target) {
                        return self.check_assign(&fe, op, value, s, out);
                    }
                    if let Some(m) = self.static_in_scope(name) {
                        if let Some(c) = self.current_class() {
                            crate::index::member((target.line, target.col), &c, name);
                        }
                        let id = Expr { kind: ExprKind::Ident(m), line: target.line, col: target.col };
                        return self.check_assign(&id, op, value, s, out);
                    }
                    let gid = if self.gstatics.contains_key(name) { Some(self.gstatic_in_scope(name, target.line, target.col)?.0) } else { self.globals.get(name).copied() };
                    if let Some(g) = gid {
                        let ty = self.global_tys[g].clone();
                        let v = match op {
                            None => self.check_to(value, &ty)?,
                            Some(op) => {
                                let rhs = self.check_expr(value, Some(&ty))?;
                                let cur = mk(TK::Global(g), ty.clone(), line);
                                let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                                self.coerce(r, &ty, value.line, value.col)?
                            }
                        };
                        out.push(TStmt::SetGlobal(g, v));
                        return Ok(());
                    }
                    if self.consts.contains_key(name) {
                        return err(target.line, target.col, format!("cannot assign to constant '{name}'"));
                    }
                    return err(target.line, target.col, format!("undefined variable '{name}'{}", self.hint_name(name)));
                };
                if self.ctx().boxed.contains(&id) {
                    let el = match self.shallow(&ty) {
                        Ty::List(e) => *e,
                        t => t,
                    };
                    let v = match op {
                        None => self.check_to(value, &el)?,
                        Some(op) => {
                            let rhs = self.check_expr(value, Some(&el))?;
                            let cur = self.var_expr(id, ty.clone(), line);
                            let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                            self.coerce(r, &el, value.line, value.col)?
                        }
                    };
                    let cell = mk(TK::Var(id), ty, line);
                    let zero = mk(TK::Int(0), Ty::Int, line);
                    out.push(TStmt::Expr(mk(TK::Intr(Intr::ListSet, vec![cell, zero, v]), Ty::Void, line)));
                    return Ok(());
                }
                if self.ctx().captured_ids.contains(&id) {
                    return err(
                        target.line,
                        target.col,
                        format!("cannot assign to '{name}' inside a lambda: it is a parameter, loop variable or pattern binding, which closures copy (copy it into a variable of its own first)"),
                    );
                }
                // a narrowed `T?` local takes nullable values again (and loses its narrowing)
                let declared = self.ctx().var_tys.get(id).cloned().unwrap_or(ty.clone());
                let ty = if self.ctx().narrowed.contains(&id) && op.is_none() { declared } else { ty };
                // `x = 5` for an `int? x`: known not to be null from here on
                let mut known = false;
                let v = match op {
                    None => {
                        let v = self.check_expr(value, Some(&ty))?;
                        known = matches!(self.shallow(&ty), Ty::Nullable(_)) && !matches!(self.shallow(&v.ty), Ty::Nullable(_) | Ty::Var(_) | Ty::Never) && !matches!(self.shallow(&v.ty), Ty::Adt(n, _) if n == "Option");
                        self.coerce(v, &ty, value.line, value.col)?
                    }
                    Some(op) => {
                        let rhs = self.check_expr(value, Some(&ty))?;
                        let cur = mk(TK::Var(id), ty.clone(), line);
                        let cur = if self.ctx().narrowed.contains(&id) { self.unwrap(cur) } else { cur };
                        let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                        self.coerce(r, &ty, value.line, value.col)?
                    }
                };
                if op.is_none() {
                    self.ctx().narrowed.remove(&id);
                }
                if known {
                    self.narrow(&[id]);
                }
                out.push(TStmt::Set(id, v));
            }
            ExprKind::Index(base, idx) => {
                let b = self.check_expr(base, None)?;
                let bt = self.shallow(&b.ty);
                match &bt {
                    Ty::Array(el) => {
                        let el = self.shallow(el);
                        let i = self.check_to(idx, &Ty::Int)?;
                        let numeric_op = op.map_or(true, |o| matches!(o, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::AddW | BinOp::SubW | BinOp::MulW | BinOp::Div | BinOp::Rem));
                        if numeric_op && (op.is_none() || el.is_num()) {
                            let val = self.check_to(value, &el)?;
                            out.push(TStmt::SetIndex { arr: b, idx: i, op, val, line });
                            return Ok(());
                        }
                        self.compound_via_temps(b, i, el, op, value, s, out, 0)?;
                    }
                    Ty::List(el) => {
                        let i = self.check_to(idx, &Ty::Int)?;
                        match op {
                            None => {
                                let val = self.check_to(value, el)?;
                                out.push(TStmt::Expr(mk(TK::Intr(Intr::ListSet, vec![b, i, val]), Ty::Void, line)));
                            }
                            Some(_) => self.compound_via_temps(b, i, (**el).clone(), op, value, s, out, 1)?,
                        }
                    }
                    Ty::Map(k, v) => {
                        let key = self.check_to(idx, k)?;
                        match op {
                            None => {
                                let val = self.check_to(value, v)?;
                                out.push(TStmt::Expr(mk(
                                    TK::Intr(Intr::Rt("firefly_map_set", false), vec![b, key, val]),
                                    Ty::Void,
                                    line,
                                )));
                            }
                            Some(_) => self.compound_via_temps(b, key, (**v).clone(), op, value, s, out, 2)?,
                        }
                    }
                    Ty::Adt(..) if self.find_method(&b.ty, "index_set").is_some() => {
                        // `m[k] = v` calls the class's own `void index_set(K k, V v)`
                        let i = self.check_expr(idx, None)?;
                        let tb = self.new_var(b.ty.clone());
                        let ti = self.new_var(i.ty.clone());
                        let (vb, vi) = (mk(TK::Var(tb), b.ty.clone(), line), mk(TK::Var(ti), i.ty.clone(), line));
                        out.push(TStmt::Let(tb, Some(b)));
                        out.push(TStmt::Let(ti, Some(i)));
                        let (decl, vars) = self.find_method(&vb.ty, "index_set").unwrap();
                        let (targs, ps, ret) = self.decl_sig(decl, vars)?;
                        if ps.len() != 3 {
                            return err(target.line, target.col, "`index_set` takes the index and the new value");
                        }
                        let me = self.coerce(vb.clone(), &ps[0], line, target.col)?;
                        let key = self.coerce(vi.clone(), &ps[1], idx.line, idx.col)?;
                        let val = match op {
                            None => self.check_to(value, &ps[2])?,
                            Some(op) => {
                                let get = if matches!(self.shallow(&vi.ty), Ty::Int) && self.find_method(&vb.ty, "index_int").is_some() { "index_int" } else { "index" };
                                let cur = self.operator_method(get, vb, Some(vi), target.line, target.col)?;
                                let rhs = self.check_expr(value, None)?;
                                let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                                self.coerce(r, &ps[2], value.line, value.col)?
                            }
                        };
                        out.push(TStmt::Expr(mk(TK::Call(FnRef::Pending(decl, targs), vec![me, key, val]), ret, line)));
                    }
                    Ty::Str => return err(target.line, target.col, "strings are immutable; build a new string instead"),
                    t => return err(target.line, target.col, format!("cannot index-assign a value of type {}", self.show(t))),
                }
            }
            ExprKind::Field(obj, name) => {
                self.note_static(obj, name, target);
                if let ExprKind::TypeName(te) = &obj.kind {
                    let Some((g, _)) = self.static_via_type(te, name, target.line, target.col)? else {
                        return err(target.line, target.col, format!("no static field '{name}' here"));
                    };
                    let ty = self.global_tys[g].clone();
                    let v = match op {
                        None => self.check_to(value, &ty)?,
                        Some(op) => {
                            let rhs = self.check_expr(value, Some(&ty))?;
                            let cur = mk(TK::Global(g), ty.clone(), line);
                            let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                            self.coerce(r, &ty, value.line, value.col)?
                        }
                    };
                    out.push(TStmt::SetGlobal(g, v));
                    return Ok(());
                }
                if let Some(m) = self.static_via_class(obj, name) {
                    let id = Expr { kind: ExprKind::Ident(m), line: target.line, col: target.col };
                    return self.check_assign(&id, op, value, s, out);
                }
                let o = self.check_expr(obj, None)?;
                let ot = self.shallow(&o.ty);
                let is_struct = matches!(&ot, Ty::Adt(n, _) if self.is_struct_like(n));
                if matches!(ot, Ty::Tuple(_)) {
                    return err(target.line, target.col, "tuples are immutable");
                }
                if matches!(&ot, Ty::Adt(n, _) if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Enum(_)))) {
                    return err(target.line, target.col, "what an enum value holds can't be changed; make a new value");
                }
                if !is_struct {
                    return err(target.line, target.col, format!("type '{}' has no assignable field '{name}'", self.show(&ot)));
                }
                if let Ty::Adt(n, _) = &ot {
                    crate::index::member((target.line, target.col), n, name);
                }
                let AdtInfo::Struct { fields, .. } = self.adt_info(&ot)? else { unreachable!() };
                let Some(i) = fields.iter().position(|f| &f.0 == name) else {
                    return err(target.line, target.col, format!("type '{}' has no field '{name}'", self.show(&ot)));
                };
                if let Ty::Adt(n, _) = &ot {
                    if let Some((vis, owner)) = self.field_owner(n, name) {
                        self.check_access(vis, &owner, &format!("field '{name}'"), target.line, target.col)?;
                    }
                }
                let fty = fields[i].1.clone();
                let o_value = self.is_value_ty(&ot);
                if o_value {
                    self.check_value_place(&o, target.line, target.col)?;
                }
                match op {
                    None => {
                        let val = self.check_to(value, &fty)?;
                        out.push(TStmt::SetField { obj: o, idx: i, val });
                    }
                    Some(op) if o_value => {
                        // a value place is updated in place: evaluate it twice (it must be pure)
                        if !super::values::is_pure_place(&o) {
                            return err(target.line, target.col, "compound assignment to a field of this value needs a simple place; use a temporary index variable");
                        }
                        let cur = mk(TK::Field(bx(o.clone()), i), fty.clone(), line);
                        let rhs = self.check_expr(value, Some(&fty))?;
                        let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                        let val = self.coerce(r, &fty, value.line, value.col)?;
                        out.push(TStmt::SetField { obj: o, idx: i, val });
                    }
                    Some(op) => {
                        let tmp = self.new_var(o.ty.clone());
                        let oty = o.ty.clone();
                        out.push(TStmt::Let(tmp, Some(o)));
                        let cur = mk(TK::Field(bx(mk(TK::Var(tmp), oty.clone(), line)), i), fty.clone(), line);
                        let rhs = self.check_expr(value, Some(&fty))?;
                        let r = self.bin_typed(op, cur, rhs, value.line, value.col)?;
                        let val = self.coerce(r, &fty, value.line, value.col)?;
                        out.push(TStmt::SetField { obj: mk(TK::Var(tmp), oty, line), idx: i, val });
                    }
                }
            }
            _ => return err(target.line, target.col, "cannot assign to this expression"),
        }
        Ok(())
    }

    /// `base[idx] op= value` for lists / maps / non-numeric arrays: evaluate base and index once.
    /// kind: 0 array, 1 list, 2 map
    #[allow(clippy::too_many_arguments)]
    fn compound_via_temps(
        &mut self,
        base: TExpr,
        idx: TExpr,
        el: Ty,
        op: Option<BinOp>,
        value: &Expr,
        s: &Stmt,
        out: &mut Vec<TStmt>,
        kind: u8,
    ) -> Result<()> {
        let line = s.line;
        let (bty, ity) = (base.ty.clone(), idx.ty.clone());
        let tb = self.new_var(bty.clone());
        let ti = self.new_var(ity.clone());
        out.push(TStmt::Let(tb, Some(base)));
        out.push(TStmt::Let(ti, Some(idx)));
        let vb = || mk(TK::Var(tb), bty.clone(), line);
        let vi = || mk(TK::Var(ti), ity.clone(), line);
        let cur = match kind {
            0 => mk(TK::Index(bx(vb()), bx(vi())), el.clone(), line),
            1 => mk(TK::Intr(Intr::ListGet, vec![vb(), vi()]), el.clone(), line),
            _ => mk(TK::Intr(Intr::Rt("firefly_map_get", true), vec![vb(), vi()]), el.clone(), line),
        };
        let rhs = self.check_expr(value, Some(&el))?;
        let r = self.bin_typed(op.expect("compound"), cur, rhs, value.line, value.col)?;
        let val = self.coerce(r, &el, value.line, value.col)?;
        match kind {
            0 => out.push(TStmt::SetIndex { arr: vb(), idx: vi(), op: None, val, line }),
            1 => out.push(TStmt::Expr(mk(TK::Intr(Intr::ListSet, vec![vb(), vi(), val]), Ty::Void, line))),
            _ => out.push(TStmt::Expr(mk(
                TK::Intr(Intr::Rt("firefly_map_set", false), vec![vb(), vi(), val]),
                Ty::Void,
                line,
            ))),
        }
        Ok(())
    }

    // ------------------------------------------------------------ for-each

    fn check_foreach(&mut self, vars: &[String], iter: &Expr, body: &[Stmt], s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let line = s.line;
        let it = self.check_expr(iter, None)?;
        let t = self.shallow(&it.ty);
        // an iterator hands out one value at a time
        let own = matches!(&t, Ty::Adt(..));
        if own && self.find_method(&t, "has_next").is_some() && self.find_method(&t, "next").is_some() {
            return self.foreach_next(vars, it, body, s, out);
        }
        if own && self.find_method(&t, "iterator").is_some() {
            self.push_scope();
            let r = (|| -> Result<TExpr> {
                let id = self.declare("__src", t.clone(), iter.line, iter.col)?;
                let mke = |kind| Expr { kind, line: iter.line, col: iter.col };
                let call = mke(ExprKind::MethodCall { recv: Box::new(mke(ExprKind::Ident("__src".into()))), name: "iterator".into(), args: vec![] });
                let v = self.check_expr(&call, None)?;
                let vt = v.ty.clone();
                Ok(mk(TK::Block(vec![TStmt::Let(id, Some(it))], bx(v)), vt, line))
            })();
            self.pop_scope();
            let it = r?;
            let t = self.shallow(&it.ty);
            if self.find_method(&t, "has_next").is_none() || self.find_method(&t, "next").is_none() {
                return err(iter.line, iter.col, format!("`iterator()` returns {}, which can't be iterated over: it needs the methods `bool has_next()` and `T next()`", self.show(&t)));
            }
            return self.foreach_next(vars, it, body, s, out);
        }
        // a map of the program's own (e.g. SortedMap): keys, or keys and values
        if own && self.find_method(&t, "items").is_some() && self.find_method(&t, "keys").is_some() {
            let name = if vars.len() == 2 { "items" } else { "keys" };
            let mke = |kind| Expr { kind, line: iter.line, col: iter.col };
            let call = mke(ExprKind::MethodCall { recv: Box::new(iter.clone()), name: name.into(), args: vec![] });
            if vars.len() == 1 {
                return self.check_foreach(vars, &call, body, s, out);
            }
            let bind = |n: &String| Pattern { kind: if n == "_" { PatKind::Wild } else { PatKind::Ident(n.clone()) }, line: s.line, col: s.col };
            let pat = Pattern { kind: PatKind::Tuple(vars.iter().map(bind).collect()), line: s.line, col: s.col };
            let mut full = vec![Stmt { kind: StmtKind::DeclPat { pat, init: mke(ExprKind::Ident("__entry".into())) }, line: s.line, col: s.col }];
            full.extend_from_slice(body);
            return self.check_foreach(&["__entry".into()], &call, &full, s, out);
        }
        // user types (e.g. Set) are iterable through their `to_list` method
        let (it, t) = if matches!(&t, Ty::Adt(..)) && self.find_method(&t, "to_list").is_some() {
            let call = Expr {
                kind: ExprKind::MethodCall { recv: Box::new(iter.clone()), name: "to_list".into(), args: vec![] },
                line: iter.line,
                col: iter.col,
            };
            let it2 = self.check_expr(&call, None)?;
            let t2 = self.shallow(&it2.ty);
            (it2, t2)
        } else {
            (it, t)
        };
        let i0 = |l| mk(TK::Int(0), Ty::Int, l);
        let (mut it, mut list_ty) = (Some(it), t.clone());
        // `kind`: 0 array, 1 list, 2 string, 3 map
        let (kind, el, val_ty) = match &t {
            Ty::Array(e) => (0, (**e).clone(), None),
            Ty::List(e) => (1, (**e).clone(), None),
            Ty::Str => (2, Ty::Str, None),
            Ty::Map(k, v) => {
                list_ty = Ty::List(k.clone());
                (3, (**k).clone(), Some((**v).clone()))
            }
            Ty::Var(_) => return err(iter.line, iter.col, "the type of this value is not known yet, so it cannot be iterated"),
            Ty::Nullable(_) => {
                let t = t.clone();
                return self.null_use_err(&t, "cannot iterate", iter.line, iter.col);
            }
            t if own => {
                return err(iter.line, iter.col, format!("cannot iterate over a value of type {}: give it a method `Iterator<T> iterator()`, or `List<T> to_list()`", self.show(t)))
            }
            t => return err(iter.line, iter.col, format!("cannot iterate over a value of type {}", self.show(t))),
        };
        let src = self.new_var(t.clone());
        out.push(TStmt::Let(src, it.take()));
        let sv = |l| mk(TK::Var(src), t.clone(), l);
        // the thing we index: for maps, the key list
        let (cont, cont_ty) = if kind == 3 {
            let kl = self.new_var(list_ty.clone());
            out.push(TStmt::Let(
                kl,
                Some(mk(TK::Intr(Intr::Rt("firefly_map_keys", false), vec![sv(line)]), list_ty.clone(), line)),
            ));
            (kl, list_ty.clone())
        } else {
            (src, t.clone())
        };
        let cv = |l| mk(TK::Var(cont), cont_ty.clone(), l);
        let len_kind = match kind {
            0 => Intr::ArrLen,
            2 => Intr::StrLen,
            _ => Intr::ListLen,
        };
        let n = self.new_var(Ty::Int);
        out.push(TStmt::Let(n, Some(mk(TK::Intr(len_kind, vec![cv(line)]), Ty::Int, line))));
        let ti = self.new_var(Ty::Int);
        let tiv = |l| mk(TK::Var(ti), Ty::Int, l);
        if vars.len() > 2 || (vars.len() == 2 && false) {
            return err(s.line, s.col, "a for-each loop has at most two variables");
        }
        self.push_scope();
        let r = (|| -> Result<TStmt> {
            let mut pre = Vec::new();
            let elem = match kind {
                0 => mk(TK::Index(bx(cv(line)), bx(tiv(line))), el.clone(), line),
                2 => mk(TK::Intr(Intr::Rt("firefly_str_char_at", true), vec![cv(line), tiv(line)]), Ty::Str, line),
                _ => mk(TK::Intr(Intr::ListGet, vec![cv(line), tiv(line)]), el.clone(), line),
            };
            if vars.len() == 1 {
                let v = self.declare(&vars[0], el.clone(), s.line, s.col)?;
                pre.push(TStmt::Let(v, Some(elem)));
            } else if kind == 3 {
                let k = self.declare(&vars[0], el.clone(), s.line, s.col)?;
                let vt = val_ty.clone().unwrap();
                let v = self.declare(&vars[1], vt.clone(), s.line, s.col)?;
                pre.push(TStmt::Let(k, Some(elem)));
                let get = mk(
                    TK::Intr(Intr::Rt("firefly_map_get", true), vec![sv(line), mk(TK::Var(k), el.clone(), line)]),
                    vt,
                    line,
                );
                pre.push(TStmt::Let(v, Some(get)));
            } else {
                let i = self.declare(&vars[0], Ty::Int, s.line, s.col)?;
                let v = self.declare(&vars[1], el.clone(), s.line, s.col)?;
                pre.push(TStmt::Let(i, Some(tiv(line))));
                pre.push(TStmt::Let(v, Some(elem)));
            }
            let b = self.in_loop(|s| s.check_stmts(body))?;
            pre.extend(b);
            Ok(TStmt::For { var: ti, start: i0(line), end: mk(TK::Var(n), Ty::Int, line), inclusive: false, step: 1, body: pre })
        })();
        self.pop_scope();
        out.push(r?);
        Ok(())
    }

    /// `for x in it` where `it` has `has_next()` and `next()`; `for i, x in it` counts too.
    fn foreach_next(&mut self, vars: &[String], it: TExpr, body: &[Stmt], s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let (line, col) = (s.line, s.col);
        let mke = |kind| Expr { kind, line, col };
        self.push_scope();
        let r = (|| -> Result<()> {
            let id = self.declare("__it", it.ty.clone(), line, col)?;
            out.push(TStmt::Let(id, Some(it)));
            let call = |name: &str| mke(ExprKind::MethodCall { recv: Box::new(mke(ExprKind::Ident("__it".into()))), name: name.into(), args: vec![] });
            let more = self.check_to(&call("has_next"), &Ty::Bool)?;
            let next = self.check_expr(&call("next"), None)?;
            let count = if vars.len() == 2 {
                let c = self.new_var(Ty::Int);
                out.push(TStmt::Let(c, Some(mk(TK::Int(-1), Ty::Int, line))));
                Some(c)
            } else {
                None
            };
            self.push_scope();
            let r = (|| -> Result<Vec<TStmt>> {
                let mut pre = Vec::new();
                if let Some(c) = count {
                    let i = self.declare(&vars[0], Ty::Int, line, col)?;
                    let cv = || mk(TK::Var(c), Ty::Int, line);
                    pre.push(TStmt::Set(c, mk(TK::Bin(BinOp::Add, bx(cv()), bx(mk(TK::Int(1), Ty::Int, line))), Ty::Int, line)));
                    pre.push(TStmt::Let(i, Some(cv())));
                }
                let v = self.declare(vars.last().unwrap(), next.ty.clone(), line, col)?;
                pre.push(TStmt::Let(v, Some(next)));
                let b = self.in_loop(|s| s.check_stmts(body))?;
                pre.extend(b);
                Ok(pre)
            })();
            self.pop_scope();
            out.push(TStmt::While(more, r?));
            Ok(())
        })();
        self.pop_scope();
        r
    }

    // --------------------------------------------------------- blocks, if

    pub fn check_block_value(&mut self, stmts: &[Stmt], want: &Want, line: u32) -> Result<TExpr> {
        self.push_scope();
        let r = self.block_inner(stmts, want, line);
        self.pop_scope();
        r
    }

    fn block_inner(&mut self, stmts: &[Stmt], want: &Want, line: u32) -> Result<TExpr> {
        let mut out = Vec::new();
        let n = stmts.len();
        let mut value = None;
        for (i, s) in stmts.iter().enumerate() {
            if i + 1 == n {
                if let (StmtKind::Expr(x), Want::Value(h)) = (&s.kind, want) {
                    value = Some(self.check_expr(x, h.as_ref())?);
                    continue;
                }
            }
            self.check_stmt(s, &mut out)?;
        }
        let value = match value {
            Some(v) => v,
            None => {
                let diverges = out.iter().any(|s| match s {
                    TStmt::Return(_) | TStmt::Break | TStmt::Continue | TStmt::BreakN(_) | TStmt::ContinueN(_) => true,
                    TStmt::Expr(e) => e.ty == Ty::Never,
                    _ => false,
                });
                mk(TK::Unit, if diverges { Ty::Never } else { Ty::Void }, line)
            }
        };
        let ty = value.ty.clone();
        Ok(mk(TK::Block(out, bx(value)), ty, line))
    }

    /// Give all branch values a common type (int branches promote to float; `never` branches are free).
    fn join(&mut self, items: &mut [&mut TExpr], hint: Option<&Ty>, line: u32, col: u32) -> Result<Ty> {
        let mut target: Option<Ty> = None;
        if let Some(h) = hint {
            if !matches!(self.shallow(h), Ty::Var(_)) {
                target = Some(h.clone());
            }
        }
        if target.is_none() {
            let tys: Vec<Ty> = items.iter().map(|i| self.shallow(&i.ty)).filter(|t| *t != Ty::Never).collect();
            if tys.is_empty() {
                return Ok(Ty::Never);
            }
            // `if ok { 1 } else { null }`
            if let (true, Some(t)) = (tys.iter().any(|t| matches!(t, Ty::Nullable(_))), tys.iter().find(|t| !matches!(t, Ty::Nullable(_) | Ty::Void))) {
                target = Some(self.nullable_of(t.clone(), line, col)?);
            }
        }
        if target.is_none() {
            let tys: Vec<Ty> = items.iter().map(|i| self.shallow(&i.ty)).filter(|t| *t != Ty::Never).collect();
            target = Some(if tys.contains(&Ty::Float) && tys.iter().all(|t| t.is_num()) { Ty::Float } else { tys[0].clone() });
        }
        let target = target.unwrap();
        for it in items.iter_mut() {
            if self.shallow(&it.ty) == Ty::Never {
                continue;
            }
            let (a, b) = (self.show(&target), self.show(&it.ty));
            if self.coerce_in_place(it, &target, line, col).is_err() {
                return err(line, col, format!("the branches have different types: {a} and {b}"));
            }
        }
        Ok(target)
    }

    pub fn check_if(&mut self, cond: &Expr, then_b: &[Stmt], else_b: Option<&[Stmt]>, want: &Want, e: &Expr) -> Result<TExpr> {
        let line = e.line;
        let c = self.check_to(cond, &Ty::Bool)?;
        let (yes, no) = self.null_facts(cond);
        match (else_b, want) {
            (Some(eb), Want::Value(h)) => {
                let mut a = self.with_narrowed(&yes, |s| s.check_block_value(then_b, want, line))?;
                let mut b = self.with_narrowed(&no, |s| s.check_block_value(eb, want, line))?;
                let ty = self.join(&mut [&mut a, &mut b], h.as_ref(), e.line, e.col)?;
                Ok(mk(TK::If(bx(c), bx(a), bx(b)), ty, line))
            }
            _ => {
                let a = self.with_narrowed(&yes, |s| s.check_block_value(then_b, &Want::Discard, line))?;
                let b = match else_b {
                    Some(eb) => self.with_narrowed(&no, |s| s.check_block_value(eb, &Want::Discard, line))?,
                    None => mk(TK::Unit, Ty::Void, line),
                };
                Ok(mk(TK::If(bx(c), bx(a), bx(b)), Ty::Void, line))
            }
        }
    }

    // --------------------------------------------------------------- match

    pub fn check_match(&mut self, scrut: &Expr, arms: &[Arm], want: &Want, e: &Expr) -> Result<TExpr> {
        let line = e.line;
        if arms.is_empty() {
            return err(e.line, e.col, "a match needs at least one arm");
        }
        let s = self.check_expr(scrut, None)?;
        let sty = s.ty.clone();
        let mut tarms = Vec::new();
        let mut expanded: Vec<Arm> = Vec::new();
        for arm in arms {
            for alt in expand_alts(&arm.pat) {
                expanded.push(Arm { pat: alt, guard: arm.guard.clone(), body: arm.body.clone() });
            }
        }
        for arm in &expanded {
            self.push_scope();
            let r = self.check_arm(arm, &sty, want, line);
            self.pop_scope();
            tarms.push(r?);
        }
        self.check_exhaustive(&tarms, &sty, e)?;
        let ty = match want {
            Want::Value(h) => {
                let mut refs: Vec<&mut TExpr> = tarms.iter_mut().map(|a| &mut a.body).collect();
                self.join(&mut refs, h.as_ref(), e.line, e.col)?
            }
            Want::Discard => Ty::Void,
        };
        Ok(mk(TK::Match { scrut: bx(s), arms: tarms }, ty, line))
    }

    fn check_arm(&mut self, arm: &Arm, sty: &Ty, want: &Want, line: u32) -> Result<TArm> {
        let mut pat = self.check_pattern(&arm.pat, sty)?;
        let mut bind = None;
        // a binding of a `T?` value (`if let p = maybe { }`) matches only non-null values
        let mut nn_guard = None;
        if let (TPat::Bind(id), Some(inner)) = (&pat.pat, self.nullable_inner(sty)) {
            let id = *id;
            self.ctx().var_tys[id] = inner;
            let raw = self.new_var(sty.clone());
            let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(raw), sty.clone(), line)]), Ty::Bool, line);
            nn_guard = Some(mk(TK::Not(bx(isnull)), Ty::Bool, line));
            let v = self.unwrap(mk(TK::Var(raw), sty.clone(), line));
            pat.pat = TPat::Bind(raw);
            bind = Some(TStmt::Let(id, Some(v)));
        }
        let with_bind = |e: TExpr| match &bind {
            Some(b) => {
                let (t, l) = (e.ty.clone(), e.line);
                mk(TK::Block(vec![b.clone()], bx(e)), t, l)
            }
            None => e,
        };
        let guard = match &arm.guard {
            Some(g) => Some(with_bind(self.check_to(g, &Ty::Bool)?)),
            None => None,
        };
        let guard = match (nn_guard, guard) {
            (Some(n), Some(g)) => Some(mk(TK::And(bx(n), bx(g)), Ty::Bool, line)),
            (Some(n), None) => Some(n),
            (None, g) => g,
        };
        let body = with_bind(self.check_block_value(&arm.body, want, line)?);
        Ok(TArm { pat, guard, body })
    }

    fn unit_variant_of(&mut self, name: &str, ty: &Ty, line: u32) -> Option<(String, usize)> {
        if let Ty::Adt(en, _) = self.shallow(ty) {
            if let Some(vi) = self.variant_index(&en, name) {
                return Some((en, vi));
            }
        }
        if matches!(self.shallow(ty), Ty::Var(_)) {
            return self.bare_variant(name, line);
        }
        None
    }

    /// The names of the fields of an enum's value `Rect(float width, float height)`; empty: it gives none.
    pub fn field_names(&self, en: &str, vi: usize) -> Vec<String> {
        match self.adts.get(en).map(|d| &d.kind) {
            Some(AdtKind::Enum(vs)) => vs[vi].names.iter().map(|n| n.0.clone()).collect(),
            _ => vec![],
        }
    }

    /// The parts of `Rect(height: h)` in the order of the fields; None: left out.
    fn order_patterns<'p>(&self, en: &str, vi: usize, subs: &'p [Pattern]) -> Result<Vec<Option<&'p Pattern>>> {
        let Some(first) = subs.iter().find(|s| matches!(s.kind, PatKind::Field(..))) else {
            return Ok(subs.iter().map(Some).collect());
        };
        let names = self.field_names(en, vi);
        let Some(AdtKind::Enum(vs)) = self.adts.get(en).map(|d| &d.kind) else { unreachable!() };
        let vname = &vs[vi].name;
        if names.is_empty() {
            return err(first.line, first.col, format!("the values of '{vname}' have no names; write them in order, or name them in the enum: `{vname}(int first, ...)`"));
        }
        let mut out = vec![None; names.len()];
        let mut named = false;
        for (i, s) in subs.iter().enumerate() {
            let (slot, p) = match &s.kind {
                PatKind::Field(n, p) => {
                    named = true;
                    let Some(k) = names.iter().position(|x| x == n) else {
                        return err(s.line, s.col, format!("'{vname}' has no value named '{n}'; it has {}", names.join(", ")));
                    };
                    crate::index::member((s.line, s.col), &format!("{en}.{vname}"), n);
                    (k, &**p)
                }
                _ if named => return err(s.line, s.col, "values without a name come before those with one"),
                _ if i >= names.len() => return err(s.line, s.col, format!("'{vname}' has only {} value(s)", names.len())),
                _ => (i, s),
            };
            if out[slot].is_some() {
                return err(s.line, s.col, format!("'{}' is given twice", names[slot]));
            }
            out[slot] = Some(p);
        }
        Ok(out)
    }

    pub fn check_pattern(&mut self, p: &Pattern, ty: &Ty) -> Result<TPatN> {
        let (line, col) = (p.line, p.col);
        let mismatch = |s: &Self, what: &str| -> Result<TPatN> {
            err(line, col, format!("this {what} pattern does not match a value of type {}", s.show(ty)))
        };
        let pat = match &p.kind {
            PatKind::Field(_, p) => return self.check_pattern(p, ty), // (order_patterns takes them out)
            PatKind::Wild => TPat::Wild,
            PatKind::Or(_) => return err(line, col, "or-patterns are only allowed in match arms and `if let`"),
            PatKind::Range(lo, hi) => {
                if matches!(self.shallow(ty), Ty::Char | Ty::Sized(_)) {
                    return Ok(TPatN { pat: TPat::Range(*lo, *hi), ty: ty.clone() });
                }
                if !self.try_unify(ty, &Ty::Int) {
                    return mismatch(self, "range");
                }
                TPat::Range(*lo, *hi)
            }
            PatKind::Ident(name) => match self.unit_variant_of(name, ty, line) {
                Some((en, vi)) => {
                    crate::index::member((line, col), &en, name);
                    let aty = self.fresh_adt(&en);
                    if !self.try_unify(&aty, ty) {
                        return mismatch(self, "variant");
                    }
                    let AdtInfo::Enum { variants, .. } = self.adt_info(&aty)? else { unreachable!() };
                    if !variants[vi].1.is_empty() {
                        return err(line, col, format!("variant '{name}' carries {} value(s); write {name}(...)", variants[vi].1.len()));
                    }
                    TPat::Variant { idx: vi, fields: vec![] }
                }
                None => TPat::Bind(self.declare(name, ty.clone(), line, col)?),
            },
            PatKind::Int(v) => {
                if matches!(self.shallow(ty), Ty::Char | Ty::Sized(_)) {
                    return Ok(TPatN { pat: TPat::Int(*v), ty: ty.clone() });
                }
                if !self.try_unify(ty, &Ty::Int) {
                    return mismatch(self, "int");
                }
                TPat::Int(*v)
            }
            PatKind::Float(v) => {
                if !self.try_unify(ty, &Ty::Float) {
                    return mismatch(self, "float");
                }
                TPat::Float(*v)
            }
            PatKind::Bool(v) => {
                if !self.try_unify(ty, &Ty::Bool) {
                    return mismatch(self, "bool");
                }
                TPat::Bool(*v)
            }
            PatKind::Str(v) => {
                if !self.try_unify(ty, &Ty::Str) {
                    return mismatch(self, "string");
                }
                TPat::Str(v.clone())
            }
            PatKind::Variant(path, subs) => {
                let (en, vi) = match path.len() {
                    1 => match self.unit_variant_of(&path[0], ty, line) {
                        Some(x) => x,
                        None => match self.bare_variant(&path[0], line) {
                            Some(x) => x,
                            None => return err(line, col, format!("unknown variant '{}'", path[0])),
                        },
                    },
                    2 => {
                        let Some(vi) = self.variant_index(&path[0], &path[1]) else {
                            return err(line, col, format!("'{}' is not a variant of '{}'", path[1], path[0]));
                        };
                        (path[0].clone(), vi)
                    }
                    _ => return err(line, col, "write an enum value as `Red` or `Color.Red`"),
                };
                if let Some(v) = path.last() {
                    crate::index::member_after((line, col), &en, v);
                }
                let aty = self.fresh_adt(&en);
                if !self.try_unify(&aty, ty) {
                    return mismatch(self, "variant");
                }
                let AdtInfo::Enum { variants, .. } = self.adt_info(&aty)? else { unreachable!() };
                let (vname, ftys) = variants[vi].clone();
                let ordered = self.order_patterns(&en, vi, subs)?;
                if ftys.len() != ordered.len() {
                    return err(line, col, format!("variant '{vname}' has {} value(s), but the pattern has {}", ftys.len(), subs.len()));
                }
                let mut fields = Vec::new();
                for (sp, ft) in ordered.iter().zip(&ftys) {
                    fields.push(match sp {
                        Some(sp) => self.check_pattern(sp, ft)?,
                        None => TPatN { pat: TPat::Wild, ty: ft.clone() },
                    });
                }
                TPat::Variant { idx: vi, fields }
            }
            PatKind::Tuple(ps) => {
                let st = self.shallow(ty);
                let ts = match st {
                    Ty::Tuple(ts) if ts.len() == ps.len() => ts,
                    Ty::Var(_) => {
                        let ts: Vec<Ty> = ps.iter().map(|_| self.fresh()).collect();
                        self.unify(ty, &Ty::Tuple(ts.clone()));
                        ts
                    }
                    _ => return mismatch(self, "tuple"),
                };
                let mut subs = Vec::new();
                for (sp, t) in ps.iter().zip(&ts) {
                    subs.push(self.check_pattern(sp, t)?);
                }
                TPat::Tuple(subs)
            }
        };
        Ok(TPatN { pat, ty: ty.clone() })
    }

    fn check_exhaustive(&mut self, arms: &[TArm], sty: &Ty, e: &Expr) -> Result<()> {
        let rows: Vec<Vec<Option<&TPatN>>> = arms.iter().filter(|a| a.guard.is_none()).map(|a| vec![Some(&a.pat)]).collect();
        if self.exh(rows, vec![sty.clone()]) {
            Ok(())
        } else {
            err(e.line, e.col, "this match is not exhaustive; add a `_ =>` arm (or cover every variant)")
        }
    }

    fn exh(&mut self, rows: Vec<Vec<Option<&TPatN>>>, tys: Vec<Ty>) -> bool {
        if rows.is_empty() {
            return false;
        }
        if tys.is_empty() {
            return true;
        }
        let t = self.shallow(&tys[0]);
        let rest_tys: Vec<Ty> = tys[1..].to_vec();
        if rows.iter().all(|r| irref(r[0])) {
            // nothing to split on in this column (also stops infinite descent into recursive types)
            let d: Vec<Vec<Option<&TPatN>>> = rows.iter().map(|r| r[1..].to_vec()).collect();
            return self.exh(d, rest_tys);
        }
        match &t {
            Ty::Adt(n, _) if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Enum(_))) => {
                let Ok(AdtInfo::Enum { variants, .. }) = self.adt_info(&t) else { return true };
                for (vi, (_, ftys)) in variants.iter().enumerate() {
                    let mut sub: Vec<Vec<Option<&TPatN>>> = Vec::new();
                    for r in &rows {
                        match r[0] {
                            Some(TPatN { pat: TPat::Variant { idx, fields }, .. }) if *idx == vi => {
                                let mut nr: Vec<Option<&TPatN>> = fields.iter().map(Some).collect();
                                nr.extend(r[1..].iter().copied());
                                sub.push(nr);
                            }
                            p if irref(p) => {
                                let mut nr: Vec<Option<&TPatN>> = vec![None; ftys.len()];
                                nr.extend(r[1..].iter().copied());
                                sub.push(nr);
                            }
                            _ => {}
                        }
                    }
                    let mut ntys = ftys.clone();
                    ntys.extend(rest_tys.iter().cloned());
                    if !self.exh(sub, ntys) {
                        return false;
                    }
                }
                true
            }
            Ty::Bool => {
                for b in [true, false] {
                    let sub: Vec<Vec<Option<&TPatN>>> = rows
                        .iter()
                        .filter(|r| irref(r[0]) || matches!(r[0], Some(TPatN { pat: TPat::Bool(x), .. }) if *x == b))
                        .map(|r| r[1..].to_vec())
                        .collect();
                    if !self.exh(sub, rest_tys.clone()) {
                        return false;
                    }
                }
                true
            }
            Ty::Tuple(ts) => {
                let mut sub: Vec<Vec<Option<&TPatN>>> = Vec::new();
                for r in &rows {
                    match r[0] {
                        Some(TPatN { pat: TPat::Tuple(fs), .. }) => {
                            let mut nr: Vec<Option<&TPatN>> = fs.iter().map(Some).collect();
                            nr.extend(r[1..].iter().copied());
                            sub.push(nr);
                        }
                        p if irref(p) => {
                            let mut nr: Vec<Option<&TPatN>> = vec![None; ts.len()];
                            nr.extend(r[1..].iter().copied());
                            sub.push(nr);
                        }
                        _ => {}
                    }
                }
                let mut ntys = ts.clone();
                ntys.extend(rest_tys);
                self.exh(sub, ntys)
            }
            _ => {
                let d: Vec<Vec<Option<&TPatN>>> = rows.iter().filter(|r| irref(r[0])).map(|r| r[1..].to_vec()).collect();
                self.exh(d, rest_tys)
            }
        }
    }
}

/// Expand or-patterns into the list of plain patterns they stand for.
pub fn expand_alts(p: &Pattern) -> Vec<Pattern> {
    fn product(parts: &[Pattern]) -> Vec<Vec<Pattern>> {
        let mut acc: Vec<Vec<Pattern>> = vec![vec![]];
        for part in parts {
            let alts = expand_alts(part);
            let mut next = Vec::new();
            for a in &acc {
                for b in &alts {
                    let mut v = a.clone();
                    v.push(b.clone());
                    next.push(v);
                }
            }
            acc = next;
        }
        acc
    }
    match &p.kind {
        PatKind::Or(ps) => ps.iter().flat_map(expand_alts).collect(),
        PatKind::Field(n, x) => expand_alts(x).into_iter().map(|v| Pattern { kind: PatKind::Field(n.clone(), Box::new(v)), line: p.line, col: p.col }).collect(),
        PatKind::Variant(path, subs) => product(subs)
            .into_iter()
            .map(|v| Pattern { kind: PatKind::Variant(path.clone(), v), line: p.line, col: p.col })
            .collect(),
        PatKind::Tuple(subs) => product(subs)
            .into_iter()
            .map(|v| Pattern { kind: PatKind::Tuple(v), line: p.line, col: p.col })
            .collect(),
        _ => vec![p.clone()],
    }
}

fn zero_expr(t: &Ty, line: u32) -> TExpr {
    match t {
        Ty::Float => mk(TK::Float(0.0), Ty::Float, line),
        Ty::Bool => mk(TK::Bool(false), Ty::Bool, line),
        Ty::Str => mk(TK::Str(String::new()), Ty::Str, line),
        _ => mk(TK::Int(0), Ty::Int, line),
    }
}
