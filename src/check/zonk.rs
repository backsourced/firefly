//! After inference: resolve every type, instantiate generic callees, and lower the
//! deferred nodes (string conversion, structural equality, function values, print).

use super::expr::{bx, mk};
use super::nulls::{cell_value, is_cell};
use super::*;

pub fn has_var(t: &Ty) -> bool {
    match t {
        Ty::Var(_) => true,
        Ty::Array(x) | Ty::List(x) | Ty::Nullable(x) => has_var(x),
        Ty::Map(k, v) => has_var(k) || has_var(v),
        Ty::Tuple(ts) => ts.iter().any(has_var),
        Ty::Fn(ps, r) => ps.iter().any(has_var) || has_var(r),
        Ty::Adt(_, a) => a.iter().any(has_var),
        _ => false,
    }
}

impl Checker {
    pub fn zonk_func(&mut self, f: &mut TFunc) -> Result<()> {
        self.check_must_ref()?;
        for s in f.body.iter_mut() {
            self.zonk_stmt(s)?;
        }
        for t in f.var_tys.iter_mut() {
            *t = self.zonk_ty(t)?;
        }
        f.ret = self.zonk_ty(&f.ret.clone())?;
        Ok(())
    }

    /// Fully resolve a type and register the layouts of every struct/enum it mentions.
    pub fn zonk_ty(&mut self, t: &Ty) -> Result<Ty> {
        let d = self.deep(t);
        if has_var(&d) {
            return err(self.st.zline, 1, "cannot infer a type here; add a type annotation");
        }
        self.validate(&d)?;
        Ok(super::units::erase_units(d))
    }

    pub(super) fn validate(&mut self, t: &Ty) -> Result<()> {
        match t {
            Ty::Nullable(x) => {
                self.validate(x)
            }
            Ty::Array(x) | Ty::List(x) => self.validate(x),
            Ty::Map(k, v) => {
                self.check_map_key(k)?;
                self.validate(v)
            }
            Ty::Tuple(ts) => {
                for x in ts {
                    self.validate(x)?;
                }
                Ok(())
            }
            Ty::Fn(ps, r) => {
                for x in ps {
                    self.validate(x)?;
                }
                self.validate(r)
            }
            Ty::Adt(..) => {
                if self.adt_cache.contains_key(t) {
                    return Ok(());
                }
                let info = self.adt_info(t)?;
                self.adt_cache.insert(t.clone(), info.clone());
                self.check_value_type(t)?;
                self.check_adt_bounds(t)?;
                match info {
                    AdtInfo::Struct { fields, .. } => {
                        for (_, ft) in fields {
                            let d = self.deep(&ft);
                            self.validate(&d)?;
                        }
                    }
                    AdtInfo::Enum { variants, .. } => {
                        for (_, fs) in variants {
                            for ft in fs {
                                let d = self.deep(&ft);
                                self.validate(&d)?;
                            }
                        }
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn zonk_stmt(&mut self, s: &mut TStmt) -> Result<()> {
        match s {
            TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) => self.zonk_expr(e),
            TStmt::SetIndex { arr, idx, val, .. } => {
                self.zonk_expr(arr)?;
                self.zonk_expr(idx)?;
                self.zonk_expr(val)
            }
            TStmt::SetField { obj, val, .. } => {
                self.zonk_expr(obj)?;
                self.zonk_expr(val)
            }
            TStmt::While(c, b) => {
                self.zonk_expr(c)?;
                for s in b.iter_mut() {
                    self.zonk_stmt(s)?;
                }
                Ok(())
            }
            TStmt::For { start, end, body, .. } => {
                self.zonk_expr(start)?;
                self.zonk_expr(end)?;
                for s in body.iter_mut() {
                    self.zonk_stmt(s)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn zonk_pat(&mut self, p: &mut TPatN) -> Result<()> {
        p.ty = self.zonk_ty(&p.ty.clone())?;
        match &mut p.pat {
            TPat::Variant { fields, .. } | TPat::Tuple(fields) => {
                for f in fields.iter_mut() {
                    self.zonk_pat(f)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn concrete_targs(&mut self, targs: &[Ty], line: u32, what: &str) -> Result<Vec<Ty>> {
        let mut out = Vec::new();
        for t in targs {
            let d = self.deep(t);
            if has_var(&d) {
                return err(line, 1, format!("cannot infer the type arguments of '{what}'; add a type annotation"));
            }
            self.st.zline = line;
            self.validate(&d)?;
            out.push(d);
        }
        Ok(out)
    }

    pub fn zonk_expr(&mut self, e: &mut TExpr) -> Result<()> {
        self.st.zline = e.line;
        // quantities print with their unit; remember it before the types are erased
        let labels: Vec<Option<String>> = match &e.kind {
            TK::Intr(Intr::ToStr(_) | Intr::Print { .. }, args) => args
                .iter()
                .map(|a| match self.deep(&a.ty) {
                    Ty::Unit(d) => Some(unit_label(&d)),
                    _ => None,
                })
                .collect(),
            _ => vec![],
        };
        // so is the `?` of the operands of == and !=
        let nullable = matches!(&e.kind, TK::Intr(Intr::EqOp(_), args) if args.iter().any(|a| matches!(self.shallow(&a.ty), Ty::Nullable(_))));
        e.ty = self.zonk_ty(&e.ty.clone())?;
        let line = e.line;
        match &mut e.kind {
            TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::Field(a, _) => self.zonk_expr(a)?,
            TK::Bin(_, a, b) | TK::ArrBin(_, _, a, b) | TK::And(a, b) | TK::Or(a, b) | TK::Index(a, b) => {
                self.zonk_expr(a)?;
                self.zonk_expr(b)?;
            }
            TK::Call(r, args) => {
                for a in args.iter_mut() {
                    self.zonk_expr(a)?;
                }
                if let FnRef::Pending(d, targs) = r {
                    let name = self.fns[*d].item.name.clone();
                    let targs = self.concrete_targs(targs, line, &name)?;
                    self.check_decl_bounds(*d, &targs, line)?;
                    *r = FnRef::Done(self.instance(*d, targs));
                }
            }
            TK::CallVirtual { args, .. } => {
                for a in args.iter_mut() {
                    self.zonk_expr(a)?;
                }
            }
            TK::ClassAlloc => {
                let t = e.ty.clone();
                self.register_live(&t);
            }
            TK::CallClosure(f, args) => {
                self.zonk_expr(f)?;
                for a in args.iter_mut() {
                    self.zonk_expr(a)?;
                }
            }
            TK::FuncValue(_) => {}
            TK::MakeClosure { captures, .. } => {
                for a in captures.iter_mut() {
                    self.zonk_expr(a)?;
                }
            }
            TK::Intr(_, args) => {
                for a in args.iter_mut() {
                    self.zonk_expr(a)?;
                }
            }
            TK::ArrLit(xs) | TK::StructNew(xs) | TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } => {
                for a in xs.iter_mut() {
                    self.zonk_expr(a)?;
                }
            }
            TK::Match { scrut, arms } => {
                self.zonk_expr(scrut)?;
                for a in arms.iter_mut() {
                    self.zonk_pat(&mut a.pat)?;
                    if let Some(g) = &mut a.guard {
                        self.zonk_expr(g)?;
                    }
                    self.zonk_expr(&mut a.body)?;
                }
            }
            TK::If(a, b, c) => {
                self.zonk_expr(a)?;
                self.zonk_expr(b)?;
                self.zonk_expr(c)?;
            }
            TK::Block(stmts, v) => {
                for s in stmts.iter_mut() {
                    self.zonk_stmt(s)?;
                }
                self.zonk_expr(v)?;
            }
            _ => {}
        }

        // ------------------------------------------------ lowering
        let kind = std::mem::replace(&mut e.kind, TK::Unit);
        match kind {
            TK::FuncValue(FnRef::Pending(d, targs)) => {
                let name = self.fns[d].item.name.clone();
                let targs = self.concrete_targs(&targs, line, &name)?;
                self.check_decl_bounds(d, &targs, line)?;
                let idx = self.instance(d, targs);
                let w = self.fn_wrapper(idx, &e.ty, line);
                e.kind = TK::MakeClosure { func: w, captures: vec![] };
            }
            TK::Intr(Intr::FnAddr(_), args) => {
                // a C callback: the function value became a forwarding closure; call the target
                let TK::MakeClosure { func: w, .. } = &args[0].kind else { unreachable!("callback is a named function") };
                let target = self.wrappers.iter().find(|(_, &v)| v == *w).map(|(&k, _)| k).expect("wrapped function");
                let fty = self.deep(&args[0].ty);
                let cb = self.c_callback(target, &fty, line);
                e.kind = TK::Intr(Intr::FnAddr(cb), vec![]);
            }
            TK::Intr(Intr::ToStr(q), mut args) => {
                let a = args.pop().unwrap();
                *e = self.lower_to_str(a, q, line)?;
                if let Some(Some(l)) = labels.first() {
                    let s = std::mem::replace(e, mk(TK::Unit, Ty::Void, line));
                    *e = super::expr::concat(s, mk(TK::Str(format!(" {l}")), Ty::Str, line), line);
                }
            }
            TK::Intr(Intr::EqOp(neg), mut args) => {
                let b = args.pop().unwrap();
                let a = args.pop().unwrap();
                *e = if nullable { self.null_eq(a, b, neg, line)? } else { self.lower_eq(a, b, neg, line)? };
            }
            TK::Intr(Intr::HashOp, mut args) => *e = self.lower_hash(args.pop().unwrap(), line)?,
            TK::Intr(Intr::MapNew, _) => {
                let Ty::Map(k, _) = &e.ty else { unreachable!("MapNew of {:?}", e.ty) };
                let k = (**k).clone();
                let args = if super::hash::plain_key(&k) || self.is_value_ty(&k) { vec![] } else { self.map_key_fns(&k, line)? };
                e.kind = TK::Intr(Intr::MapNew, args);
            }
            TK::Intr(Intr::Print { newline }, args) => {
                let mut out = Vec::new();
                for (i, a) in args.into_iter().enumerate() {
                    if let Some(Some(l)) = labels.get(i) {
                        let s = self.lower_to_str(a, false, line)?;
                        out.push(super::expr::concat(s, mk(TK::Str(format!(" {l}")), Ty::Str, line), line));
                    } else if matches!(a.ty, Ty::Int | Ty::Float | Ty::Bool | Ty::Str) {
                        out.push(a);
                    } else {
                        out.push(self.lower_to_str(a, false, line)?);
                    }
                }
                e.kind = TK::Intr(Intr::Print { newline }, out);
            }
            TK::Intr(Intr::Rt("firefly_arr_copy", q), mut args) if args.len() == 1 => {
                // the runtime needs the element size (compact arrays) and whether to scan
                let flags = match &args[0].ty {
                    Ty::Array(el) => match self.value_arr_flags(el)? {
                        Some(f) => f,
                        None => crate::hir::arr_flags(el),
                    },
                    _ => 8 << 8,
                };
                args.push(mk(TK::Int(flags), Ty::Int, line));
                e.kind = TK::Intr(Intr::Rt("firefly_arr_copy", q), args);
            }
            other => e.kind = other,
        }
        Ok(())
    }

    /// A closure object that forwards to a named function (for functions used as values).
    pub(super) fn fn_wrapper(&mut self, target: usize, fty: &Ty, line: u32) -> usize {
        if let Some(&w) = self.wrappers.get(&target) {
            return w;
        }
        let Ty::Fn(ps, r) = fty else { unreachable!("function value has a function type") };
        let mut var_tys = vec![Ty::Int];
        var_tys.extend(ps.iter().cloned());
        let params: Vec<usize> = (0..var_tys.len()).collect();
        let args: Vec<TExpr> = ps.iter().enumerate().map(|(i, t)| mk(TK::Var(i + 1), t.clone(), line)).collect();
        let call = mk(TK::Call(FnRef::Done(target), args), (**r).clone(), line);
        let body = if **r == Ty::Void { vec![TStmt::Expr(call)] } else { vec![TStmt::Return(Some(call))] };
        let tf = TFunc { name: "fn-value".into(), params, ret: (**r).clone(), body, var_tys };
        let idx = self.funcs.len();
        self.funcs.push(Some(tf));
        self.wrappers.insert(target, idx);
        idx
    }

    pub(super) fn method_with_self(&mut self, ty: &Ty, name: &str, ret: Ty) -> Option<usize> {
        let (decl, vars) = self.find_method(ty, name)?;
        if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") {
            return None;
        }
        let (targs, _, r) = self.decl_sig(decl, vars).ok()?;
        if self.deep(&r) != ret {
            return None;
        }
        let targs: Vec<Ty> = targs.iter().map(|t| self.deep(t)).collect();
        if targs.iter().any(has_var) {
            return None;
        }
        Some(self.instance(decl, targs))
    }

    /// `bool equals(T other)` (or `eq`) of a data class.
    pub(super) fn own_eq(&mut self, ty: &Ty) -> Option<usize> {
        self.method_with_self(ty, "equals", Ty::Bool).or_else(|| self.method_with_self(ty, "eq", Ty::Bool))
    }

    pub(super) fn prelude_call(&mut self, name: &str, targs: Vec<Ty>, args: Vec<TExpr>, ret: Ty, line: u32) -> TExpr {
        let decl = *self.free_fns.get(name).unwrap_or_else(|| panic!("prelude function {name} missing"));
        let idx = self.instance(decl, targs);
        mk(TK::Call(FnRef::Done(idx), args), ret, line)
    }

    pub fn lower_to_str(&mut self, x: TExpr, quote: bool, line: u32) -> Result<TExpr> {
        if self.ref_like(&x.ty) == Some(true) && !matches!(x.ty, Ty::Fn(..)) {
            // a reference may be null (see nulls.rs): printed as `null`
            return self.null_safe_str(x, quote, line);
        }
        self.lower_to_str_raw(x, quote, line)
    }

    pub fn lower_to_str_raw(&mut self, x: TExpr, quote: bool, line: u32) -> Result<TExpr> {
        let t = x.ty.clone();
        let rt = |n: &'static str, x: TExpr| mk(TK::Intr(Intr::Rt(n, false), vec![x]), Ty::Str, line);
        Ok(match &t {
            Ty::Int => rt("firefly_str_from_int", x),
            Ty::Float => rt("firefly_str_from_float", x),
            Ty::F32 => rt("firefly_str_from_f32", x),
            Ty::Char => rt("firefly_str_from_char", x),
            Ty::Sized(Sk::U64) => rt("firefly_str_from_uint", x),
            Ty::Sized(_) => rt("firefly_str_from_int", x),
            Ty::Bool => rt("firefly_str_from_bool", x),
            Ty::Str => {
                if quote {
                    rt("firefly_str_quote", x)
                } else {
                    x
                }
            }
            Ty::Void | Ty::Never => return err(line, 1, "cannot convert a void value to a string"),
            Ty::Fn(..) => mk(TK::Str("<function>".into()), Ty::Str, line),
            _ if is_cell(&t) => self.lower_to_str(cell_value(x, &t), quote, line)?,
            _ if self.is_class_ty(&t) => {
                match self.class_method_target(&t, "to_string", Ty::Str) {
                    Some(target) => self.build_class_call(target, vec![x], Ty::Str, line),
                    // no to_string(): show the dynamic class and its fields (see reflect.rs)
                    None => {
                        let f = self.class_debug_fn(&t, line)?;
                        mk(TK::Call(FnRef::Done(f), vec![x]), Ty::Str, line)
                    }
                }
            }
            _ => {
                if let Some(idx) = self.method_with_self(&t, "to_string", Ty::Str) {
                    return Ok(mk(TK::Call(FnRef::Done(idx), vec![x]), Ty::Str, line));
                }
                match &t {
                    Ty::List(el) => self.prelude_call("__repr_list", vec![(**el).clone()], vec![x], Ty::Str, line),
                    Ty::Array(el) => self.prelude_call("__repr_arr", vec![(**el).clone()], vec![x], Ty::Str, line),
                    Ty::Map(k, v) => self.prelude_call("__repr_map", vec![(**k).clone(), (**v).clone()], vec![x], Ty::Str, line),
                    _ => {
                        let idx = self.repr_fn(&t, line)?;
                        mk(TK::Call(FnRef::Done(idx), vec![x]), Ty::Str, line)
                    }
                }
            }
        })
    }

    pub fn lower_eq(&mut self, a: TExpr, b: TExpr, neg: bool, line: u32) -> Result<TExpr> {
        let t = a.ty.clone();
        let eq = match &t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::Char | Ty::Sized(_) | Ty::F32 => mk(TK::Bin(BinOp::Eq, bx(a), bx(b)), Ty::Bool, line),
            Ty::Str => mk(TK::Intr(Intr::Rt("firefly_str_eq", false), vec![a, b]), Ty::Bool, line),
            Ty::Fn(..) => return err(line, 1, "functions cannot be compared"),
            Ty::Map(..) => return err(line, 1, "maps cannot be compared with == (compare their keys and values instead)"),
            _ if is_cell(&t) => self.lower_eq(cell_value(a, &t), cell_value(b, &t), false, line)?,
            _ if self.is_class_ty(&t) => {
                // `equals(other)` if the class defines it, otherwise reference identity
                match self.class_method_target(&t, "equals", Ty::Bool) {
                    Some(target) => self.build_class_call(target, vec![a, b], Ty::Bool, line),
                    None => {
                        if let Some(f) = self.iface_eq_fn(&t, line)? {
                            return Ok({
                                let eq = mk(TK::Call(FnRef::Done(f), vec![a, b]), Ty::Bool, line);
                                if neg { mk(TK::Not(bx(eq)), Ty::Bool, line) } else { eq }
                            });
                        }
                        let (mut a, mut b) = (a, b);
                        a.ty = Ty::Int;
                        b.ty = Ty::Int;
                        mk(TK::Bin(BinOp::Eq, bx(a), bx(b)), Ty::Bool, line)
                    }
                }
            }
            _ => {
                if let Some(idx) = self.own_eq(&t) {
                    mk(TK::Call(FnRef::Done(idx), vec![a, b]), Ty::Bool, line)
                } else {
                    match &t {
                        Ty::List(el) => self.prelude_call("__eq_list", vec![(**el).clone()], vec![a, b], Ty::Bool, line),
                        Ty::Array(el) => self.prelude_call("__eq_arr", vec![(**el).clone()], vec![a, b], Ty::Bool, line),
                        _ => {
                            let idx = self.eq_fn(&t, line)?;
                            mk(TK::Call(FnRef::Done(idx), vec![a, b]), Ty::Bool, line)
                        }
                    }
                }
            }
        };
        Ok(if neg { mk(TK::Not(bx(eq)), Ty::Bool, line) } else { eq })
    }
}
