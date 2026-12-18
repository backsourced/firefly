//! Expression checking.

use super::*;

pub fn mk(kind: TK, ty: Ty, line: u32) -> TExpr {
    TExpr { kind, ty, line }
}

pub fn bx(e: TExpr) -> Box<TExpr> {
    Box::new(e)
}

pub fn concat(a: TExpr, b: TExpr, line: u32) -> TExpr {
    mk(TK::Intr(Intr::Rt("firefly_str_concat", false), vec![a, b]), Ty::Str, line)
}

pub fn never_return(val: Option<TExpr>, line: u32) -> TExpr {
    mk(TK::Block(vec![TStmt::Return(val)], bx(mk(TK::Unit, Ty::Never, line))), Ty::Never, line)
}

impl Checker {
    pub fn show(&self, t: &Ty) -> String {
        self.deep(t).display()
    }

    pub fn variant_index(&self, en: &str, v: &str) -> Option<usize> {
        match &self.adts.get(en)?.kind {
            AdtKind::Enum(vs) => vs.iter().position(|x| x.name == v),
            _ => None,
        }
    }

    // ------------------------------------------------------------ coercion

    pub fn coerce(&mut self, e: TExpr, to: &Ty, line: u32, col: u32) -> Result<TExpr> {
        let from = self.shallow(&e.ty);
        let t = self.shallow(to);
        if from == Ty::Int && t == Ty::Float {
            let l = e.line;
            return Ok(mk(TK::IntToFloat(bx(e)), Ty::Float, l));
        }
        if self.try_unify(&e.ty, to) {
            return Ok(e);
        }
        err(line, col, format!("expected {}, found {}", self.show(to), self.show(&e.ty)))
    }

    pub fn coerce_in_place(&mut self, e: &mut TExpr, to: &Ty, line: u32, col: u32) -> Result<()> {
        let taken = std::mem::replace(e, mk(TK::Unit, Ty::Void, 0));
        *e = self.coerce(taken, to, line, col)?;
        Ok(())
    }

    pub fn check_to(&mut self, e: &Expr, ty: &Ty) -> Result<TExpr> {
        let te = self.check_expr(e, Some(ty))?;
        self.coerce(te, ty, e.line, e.col)
    }

    // --------------------------------------------------------- dispatcher

    pub fn check_expr(&mut self, e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        self.check_expr_w(e, &Want::Value(hint.cloned()))
    }

    pub fn check_expr_w(&mut self, e: &Expr, want: &Want) -> Result<TExpr> {
        let hint: Option<Ty> = match want {
            Want::Value(h) => h.clone(),
            Want::Discard => None,
        };
        let hint = hint.as_ref();
        let line = e.line;
        match &e.kind {
            ExprKind::Int(v) => Ok(mk(TK::Int(*v), Ty::Int, line)),
            ExprKind::Float(v) => Ok(mk(TK::Float(*v), Ty::Float, line)),
            ExprKind::Bool(v) => Ok(mk(TK::Bool(*v), Ty::Bool, line)),
            ExprKind::Str(s) => Ok(mk(TK::Str(s.clone()), Ty::Str, line)),
            ExprKind::Interp(parts) => self.check_interp(parts, line),
            ExprKind::Ident(n) => self.check_ident(n, e, hint),
            ExprKind::Path(p) => self.check_path(p, e, hint),
            ExprKind::Unary(op, x) => self.check_unary(*op, x, e),
            ExprKind::Binary(op, a, b) => self.check_binary(*op, a, b, e),
            ExprKind::Call { callee, args } => self.check_call(callee, args, e, hint),
            ExprKind::MethodCall { recv, name, args } => self.check_method_call(recv, name, args, e),
            ExprKind::Field(o, n) => self.check_field(o, n, e),
            ExprKind::Index(a, i) => self.check_index(a, i, e),
            ExprKind::NewArray { elem, len } => {
                let el = self.resolve_ty(elem)?;
                if !matches!(el, Ty::Int | Ty::Float | Ty::Bool | Ty::Str) {
                    return err(
                        elem.line,
                        elem.col,
                        format!("`new {}[n]` is not supported: arrays can only be created for int, float, bool and string elements (use a List or an array literal)", self.show(&el)),
                    );
                }
                let n = self.check_to(len, &Ty::Int)?;
                Ok(mk(TK::Intr(Intr::ArrNew, vec![n]), Ty::Array(Box::new(el)), line))
            }
            ExprKind::NewObj { ty, args } => self.check_new_obj(ty, args, e, hint),
            ExprKind::ArrayLit(xs) => self.check_array_lit(xs, e, hint),
            ExprKind::TupleLit(xs) => {
                let hs: Option<Vec<Ty>> = match hint.map(|h| self.shallow(h)) {
                    Some(Ty::Tuple(ts)) if ts.len() == xs.len() => Some(ts),
                    _ => None,
                };
                let mut out = Vec::new();
                let mut tys = Vec::new();
                for (i, x) in xs.iter().enumerate() {
                    let h = hs.as_ref().map(|v| v[i].clone());
                    let mut t = self.check_expr(x, h.as_ref())?;
                    if let Some(h) = &h {
                        if self.shallow(h).is_num() {
                            self.coerce_in_place(&mut t, h, x.line, x.col)?;
                        }
                    }
                    tys.push(t.ty.clone());
                    out.push(t);
                }
                Ok(mk(TK::TupleNew(out), Ty::Tuple(tys), line))
            }
            ExprKind::Lambda { params, body } => self.check_lambda(params, body, hint, e.line, e.col),
            ExprKind::If { cond, then_b, else_b } => self.check_if(cond, then_b, else_b.as_deref(), want, e),
            ExprKind::Match { scrut, arms } => self.check_match(scrut, arms, want, e),
            ExprKind::Try(x) => self.check_try(x, e),
        }
    }

    // ------------------------------------------------------ interpolation

    fn check_interp(&mut self, parts: &[InterpPart], line: u32) -> Result<TExpr> {
        let mut acc: Option<TExpr> = None;
        for p in parts {
            let piece = match p {
                InterpPart::Lit(s) => mk(TK::Str(s.clone()), Ty::Str, line),
                InterpPart::Expr(x, Some(d)) => {
                    let v = self.check_to(x, &Ty::Float)?;
                    mk(
                        TK::Intr(Intr::Rt("firefly_str_fmt_float", false), vec![v, mk(TK::Int(*d), Ty::Int, line)]),
                        Ty::Str,
                        line,
                    )
                }
                InterpPart::Expr(x, None) => {
                    let v = self.check_expr(x, None)?;
                    if matches!(self.shallow(&v.ty), Ty::Void) {
                        return err(x.line, x.col, "cannot convert a void value to a string");
                    }
                    mk(TK::Intr(Intr::ToStr(false), vec![v]), Ty::Str, line)
                }
            };
            acc = Some(match acc {
                None => piece,
                Some(a) => concat(a, piece, line),
            });
        }
        Ok(acc.unwrap_or_else(|| mk(TK::Str(String::new()), Ty::Str, line)))
    }

    // -------------------------------------------------------- identifiers

    fn check_ident(&mut self, name: &str, e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let line = e.line;
        if let Some((id, ty)) = self.lookup_var(name) {
            return Ok(mk(TK::Var(id), ty, line));
        }
        if let Some(c) = self.consts.get(name).cloned() {
            if self.st.const_depth > 8 {
                return err(e.line, e.col, format!("constant '{name}' refers to itself"));
            }
            let hty = match &c.ty {
                Some(te) => Some(self.resolve_ty(te)?),
                None => None,
            };
            self.st.const_depth += 1;
            let v = self.check_expr(&c.init, hty.as_ref().or(hint));
            self.st.const_depth -= 1;
            let mut v = v?;
            if let Some(t) = hty {
                v = self.coerce(v, &t, c.line, c.col)?;
            }
            return Ok(v);
        }
        let f = match name {
            "PI" => Some(std::f64::consts::PI),
            "E" => Some(std::f64::consts::E),
            "TAU" => Some(std::f64::consts::TAU),
            "INF" => Some(f64::INFINITY),
            "NAN" => Some(f64::NAN),
            _ => None,
        };
        if let Some(v) = f {
            return Ok(mk(TK::Float(v), Ty::Float, line));
        }
        match name {
            "INT_MAX" => return Ok(mk(TK::Int(i64::MAX), Ty::Int, line)),
            "INT_MIN" => return Ok(mk(TK::Int(i64::MIN), Ty::Int, line)),
            _ => {}
        }
        if let Some((en, vi)) = self.global_variants.get(name).cloned() {
            return self.make_variant(&en, vi, None, hint, e.line, e.col);
        }
        if let Some(&decl) = self.free_fns.get(name) {
            let (targs, ps, r) = self.decl_sig(decl, vec![])?;
            return Ok(mk(TK::FuncValue(FnRef::Pending(decl, targs)), Ty::Fn(ps, Box::new(r)), line));
        }
        err(e.line, e.col, format!("undefined variable '{name}'"))
    }

    fn resolve_head(&mut self, name: &str, line: u32, col: u32) -> Result<Ty> {
        if let Some(t) = self.st.env.get(name) {
            return Ok(t.clone());
        }
        match name {
            "int" => return Ok(Ty::Int),
            "float" => return Ok(Ty::Float),
            "string" => return Ok(Ty::Str),
            "bool" => return Ok(Ty::Bool),
            _ => {}
        }
        if self.adts.contains_key(name) {
            return Ok(self.fresh_adt(name));
        }
        err(line, col, format!("unknown type '{name}'"))
    }

    fn check_path(&mut self, p: &[String], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        if p.len() != 2 {
            return err(e.line, e.col, "paths have the form Type::name");
        }
        let ty = self.resolve_head(&p[0], e.line, e.col)?;
        if let Ty::Adt(n, _) = &ty {
            if let Some(vi) = self.variant_index(n, &p[1]) {
                return self.make_variant(&n.clone(), vi, None, hint, e.line, e.col);
            }
        }
        if let Some((decl, vars)) = self.find_method(&ty, &p[1]) {
            let (targs, ps, r) = self.decl_sig(decl, vars)?;
            return Ok(mk(TK::FuncValue(FnRef::Pending(decl, targs)), Ty::Fn(ps, Box::new(r)), e.line));
        }
        err(e.line, e.col, format!("type '{}' has no function or variant '{}'", self.show(&ty), p[1]))
    }

    pub fn make_variant(
        &mut self,
        en: &str,
        vi: usize,
        args: Option<&[Arg]>,
        hint: Option<&Ty>,
        line: u32,
        col: u32,
    ) -> Result<TExpr> {
        let ty = self.fresh_adt(en);
        if let Some(h) = hint {
            self.try_unify(&ty, h);
        }
        let AdtInfo::Enum { variants, .. } = self.adt_info(&ty)? else { unreachable!() };
        let (vname, ftys) = variants[vi].clone();
        let given = args.map(|a| a.len()).unwrap_or(0);
        if given != ftys.len() {
            return match args {
                None => err(line, col, format!("variant '{vname}' carries {} value(s); write {vname}(...)", ftys.len())),
                Some(_) => err(line, col, format!("variant '{vname}' expects {} value(s), but {given} were given", ftys.len())),
            };
        }
        let mut fields = Vec::new();
        if let Some(args) = args {
            for (a, t) in args.iter().zip(&ftys) {
                fields.push(self.check_to(&a.value, t)?);
            }
        }
        Ok(mk(TK::EnumNew { variant: vi, fields }, ty, line))
    }

    fn make_struct(&mut self, name: &str, args: &[Arg], hint: Option<&Ty>, line: u32, col: u32) -> Result<TExpr> {
        let ty = self.fresh_adt(name);
        if let Some(h) = hint {
            self.try_unify(&ty, h);
        }
        let AdtInfo::Struct { fields, .. } = self.adt_info(&ty)? else { unreachable!() };
        let names: Vec<String> = fields.iter().map(|f| f.0.clone()).collect();
        let ordered = self.order_args(&names, args, line, col, &format!("'{name}'"))?;
        let mut vals = Vec::new();
        for (x, (_, t)) in ordered.iter().zip(&fields) {
            vals.push(self.check_to(x, t)?);
        }
        Ok(mk(TK::StructNew(vals), ty, line))
    }

    pub fn order_args<'a>(
        &self,
        pnames: &[String],
        args: &'a [Arg],
        line: u32,
        col: u32,
        what: &str,
    ) -> Result<Vec<&'a Expr>> {
        if args.len() != pnames.len() {
            return err(line, col, format!("{what} expects {} argument(s), but {} were given", pnames.len(), args.len()));
        }
        if args.iter().all(|a| a.name.is_none()) {
            return Ok(args.iter().map(|a| &a.value).collect());
        }
        let mut slots: Vec<Option<&Expr>> = vec![None; pnames.len()];
        let mut next = 0;
        let mut seen_named = false;
        for a in args {
            match &a.name {
                None => {
                    if seen_named {
                        return err(a.value.line, a.value.col, "positional arguments must come before named arguments");
                    }
                    slots[next] = Some(&a.value);
                    next += 1;
                }
                Some(nm) => {
                    seen_named = true;
                    let Some(i) = pnames.iter().position(|p| p == nm) else {
                        return err(a.value.line, a.value.col, format!("{what} has no parameter named '{nm}'"));
                    };
                    if slots[i].is_some() {
                        return err(a.value.line, a.value.col, format!("argument '{nm}' is given twice"));
                    }
                    slots[i] = Some(&a.value);
                }
            }
        }
        Ok(slots.into_iter().map(|s| s.expect("all slots filled")).collect())
    }

    // -------------------------------------------------------------- calls

    fn check_call(&mut self, callee: &Expr, args: &[Arg], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        match &callee.kind {
            ExprKind::Ident(name) => {
                if let Some((id, ty)) = self.lookup_var(name) {
                    return self.call_value(mk(TK::Var(id), ty, callee.line), args, e);
                }
                if let Some(&decl) = self.free_fns.get(name) {
                    return self.call_decl(decl, vec![], None, args, e, name);
                }
                if let Some(d) = self.adts.get(name).cloned() {
                    return match d.kind {
                        AdtKind::Struct(_) => self.make_struct(name, args, hint, e.line, e.col),
                        AdtKind::Enum(_) => err(callee.line, callee.col, format!("'{name}' is an enum; construct it with {name}::Variant(...)")),
                    };
                }
                if let Some((en, vi)) = self.global_variants.get(name).cloned() {
                    return self.make_variant(&en, vi, Some(args), hint, e.line, e.col);
                }
                if let Some(r) = self.check_builtin_call(name, args, e.line, e.col, hint)? {
                    return Ok(r);
                }
                err(callee.line, callee.col, format!("undefined function '{name}'"))
            }
            ExprKind::Path(p) if p.len() == 2 => {
                let ty = self.resolve_head(&p[0], callee.line, callee.col)?;
                if let Ty::Adt(n, _) = &ty {
                    if let Some(vi) = self.variant_index(n, &p[1]) {
                        return self.make_variant(&n.clone(), vi, Some(args), hint, e.line, e.col);
                    }
                }
                if let Some((decl, vars)) = self.find_method(&ty, &p[1]) {
                    return self.call_decl(decl, vars, None, args, e, &p[1]);
                }
                err(callee.line, callee.col, format!("type '{}' has no function or variant '{}'", self.show(&ty), p[1]))
            }
            _ => {
                let f = self.check_expr(callee, None)?;
                self.call_value(f, args, e)
            }
        }
    }

    pub fn call_value(&mut self, f: TExpr, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let ft = self.shallow(&f.ty);
        let (ps, r) = match ft {
            Ty::Fn(ps, r) => (ps, *r),
            Ty::Var(_) => {
                let ps: Vec<Ty> = args.iter().map(|_| self.fresh()).collect();
                let r = self.fresh();
                self.unify(&f.ty, &Ty::Fn(ps.clone(), Box::new(r.clone())));
                (ps, r)
            }
            t => return err(e.line, e.col, format!("this value is not a function (it has type {})", self.show(&t))),
        };
        if args.len() != ps.len() {
            return err(e.line, e.col, format!("function value expects {} argument(s), but {} were given", ps.len(), args.len()));
        }
        let mut xs = Vec::new();
        for (a, p) in args.iter().zip(&ps) {
            if a.name.is_some() {
                return err(a.value.line, a.value.col, "named arguments are not supported when calling a function value");
            }
            xs.push(self.check_to(&a.value, p)?);
        }
        Ok(mk(TK::CallClosure(bx(f), xs), r, e.line))
    }

    pub fn call_decl(
        &mut self,
        decl: usize,
        impl_vars: Vec<Ty>,
        recv: Option<TExpr>,
        args: &[Arg],
        e: &Expr,
        name: &str,
    ) -> Result<TExpr> {
        let (targs, ptys, ret) = self.decl_sig(decl, impl_vars)?;
        let pnames: Vec<String> = self.fns[decl].item.params.iter().map(|p| p.name.clone()).collect();
        let skip = recv.is_some() as usize;
        let mut xs = Vec::new();
        if let Some(r) = recv {
            xs.push(self.coerce(r, &ptys[0], e.line, e.col)?);
        }
        let ordered = self.order_args(&pnames[skip..], args, e.line, e.col, &format!("'{name}'"))?;
        for (x, p) in ordered.iter().zip(&ptys[skip..]) {
            xs.push(self.check_to(x, p)?);
        }
        Ok(mk(TK::Call(FnRef::Pending(decl, targs), xs), ret, e.line))
    }

    fn check_method_call(&mut self, recv: &Expr, name: &str, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let r = self.check_expr(recv, None)?;
        let rt = self.shallow(&r.ty);
        if matches!(rt, Ty::Var(_)) {
            return err(
                recv.line,
                recv.col,
                format!("the type of this value is not known yet, so '.{name}()' cannot be resolved; add a type annotation"),
            );
        }
        if name == "len" && args.is_empty() {
            let k = match rt {
                Ty::Array(_) => Some(Intr::ArrLen),
                Ty::List(_) => Some(Intr::ListLen),
                Ty::Str => Some(Intr::StrLen),
                Ty::Map(..) => Some(Intr::Rt("firefly_map_len", false)),
                _ => None,
            };
            if let Some(k) = k {
                return Ok(mk(TK::Intr(k, vec![r]), Ty::Int, e.line));
            }
        }
        if let Some((decl, vars)) = self.find_method(&rt, name) {
            if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") {
                return err(
                    e.line,
                    e.col,
                    format!("'{name}' has no `self` parameter; call it as {}::{name}(...)", self.show(&rt)),
                );
            }
            return self.call_decl(decl, vars, Some(r), args, e, name);
        }
        if let Some((i, ps, ret)) = self.builtin_method(&rt, name) {
            if args.len() + 1 != ps.len() {
                return err(e.line, e.col, format!("'.{name}()' expects {} argument(s), but {} were given", ps.len() - 1, args.len()));
            }
            let mut xs = vec![r];
            for (a, p) in args.iter().zip(&ps[1..]) {
                xs.push(self.check_to(&a.value, p)?);
            }
            return Ok(self.table_call(i, ret, xs, e.line));
        }
        // a field holding a function: obj.callback(x)
        if let Ty::Adt(n, _) = &rt {
            if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Struct(_))) {
                if let AdtInfo::Struct { fields, .. } = self.adt_info(&rt)? {
                    if let Some(i) = fields.iter().position(|f| f.0 == name) {
                        let fty = fields[i].1.clone();
                        let f = mk(TK::Field(bx(r), i), fty, e.line);
                        return self.call_value(f, args, e);
                    }
                }
            }
        }
        err(e.line, e.col, format!("type '{}' has no method '{name}'", self.show(&rt)))
    }

    // ------------------------------------------------------ fields, index

    fn check_field(&mut self, obj: &Expr, name: &str, e: &Expr) -> Result<TExpr> {
        let o = self.check_expr(obj, None)?;
        let t = self.shallow(&o.ty);
        match &t {
            Ty::Adt(n, _) if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Struct(_))) => {
                let AdtInfo::Struct { fields, .. } = self.adt_info(&t)? else { unreachable!() };
                match fields.iter().position(|f| f.0 == name) {
                    Some(i) => Ok(mk(TK::Field(bx(o), i), fields[i].1.clone(), e.line)),
                    None => err(e.line, e.col, format!("type '{n}' has no field '{name}'")),
                }
            }
            Ty::Tuple(ts) => match name.parse::<usize>() {
                Ok(i) if i < ts.len() => Ok(mk(TK::Field(bx(o), i), ts[i].clone(), e.line)),
                _ => err(e.line, e.col, format!("tuple {} has no element '{name}'", self.show(&t))),
            },
            Ty::Var(_) => err(obj.line, obj.col, format!("the type of this value is not known yet, so '.{name}' cannot be resolved")),
            _ => err(e.line, e.col, format!("type '{}' has no field '{name}'", self.show(&t))),
        }
    }

    fn check_index(&mut self, a: &Expr, i: &Expr, e: &Expr) -> Result<TExpr> {
        let base = self.check_expr(a, None)?;
        let t = self.shallow(&base.ty);
        match t {
            Ty::Array(el) => {
                let idx = self.check_to(i, &Ty::Int)?;
                Ok(mk(TK::Index(bx(base), bx(idx)), *el, e.line))
            }
            Ty::List(el) => {
                let idx = self.check_to(i, &Ty::Int)?;
                Ok(mk(TK::Intr(Intr::ListGet, vec![base, idx]), *el, e.line))
            }
            Ty::Map(k, v) => {
                let key = self.check_to(i, &k)?;
                Ok(mk(TK::Intr(Intr::Rt("firefly_map_get", true), vec![base, key]), *v, e.line))
            }
            Ty::Str => {
                let idx = self.check_to(i, &Ty::Int)?;
                Ok(mk(TK::Intr(Intr::Rt("firefly_str_char_at", true), vec![base, idx]), Ty::Str, e.line))
            }
            Ty::Var(_) => err(a.line, a.col, "the type of this value is not known yet, so it cannot be indexed"),
            t => err(e.line, e.col, format!("cannot index a value of type {}", self.show(&t))),
        }
    }

    // ------------------------------------------------------ new / literals

    fn check_new_obj(&mut self, ty: &TypeExpr, args: &[Arg], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let t = self.resolve_ty(ty)?;
        match &t {
            Ty::List(_) | Ty::Map(..) => {
                if !args.is_empty() {
                    return err(e.line, e.col, format!("`new {}()` takes no arguments", self.show(&t)));
                }
                let k = if matches!(t, Ty::List(_)) { Intr::ListNew } else { Intr::MapNew };
                Ok(mk(TK::Intr(k, vec![]), t, e.line))
            }
            Ty::Adt(n, _) if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Struct(_))) => {
                let n = n.clone();
                self.make_struct(&n, args, hint.or(Some(&t)), e.line, e.col)
            }
            _ => err(ty.line, ty.col, format!("cannot create a value of type {} with `new`", self.show(&t))),
        }
    }

    fn check_array_lit(&mut self, xs: &[Expr], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let line = e.line;
        let hs = hint.map(|h| self.shallow(h));
        let (is_list, elem_hint) = match hs {
            Some(Ty::List(t)) => (true, Some(*t)),
            Some(Ty::Array(t)) => (false, Some(*t)),
            _ => (false, None),
        };
        let mut items = Vec::new();
        for x in xs {
            items.push(self.check_expr(x, elem_hint.as_ref())?);
        }
        let el = match elem_hint {
            Some(t) if !matches!(self.shallow(&t), Ty::Var(_)) => t,
            _ => {
                let any_float = items.iter().any(|i| self.shallow(&i.ty) == Ty::Float);
                if any_float {
                    Ty::Float
                } else if let Some(f) = items.first() {
                    f.ty.clone()
                } else {
                    elem_hint.unwrap_or_else(|| self.fresh())
                }
            }
        };
        for (it, x) in items.iter_mut().zip(xs) {
            self.coerce_in_place(it, &el, x.line, x.col)?;
        }
        if !is_list {
            return Ok(mk(TK::ArrLit(items), Ty::Array(Box::new(el)), line));
        }
        let lt = Ty::List(Box::new(el));
        let tmp = self.new_var(lt.clone());
        let mut stmts = vec![TStmt::Let(tmp, Some(mk(TK::Intr(Intr::ListNew, vec![]), lt.clone(), line)))];
        for it in items {
            let push = mk(
                TK::Intr(Intr::Rt("firefly_list_push", false), vec![mk(TK::Var(tmp), lt.clone(), line), it]),
                Ty::Void,
                line,
            );
            stmts.push(TStmt::Expr(push));
        }
        Ok(mk(TK::Block(stmts, bx(mk(TK::Var(tmp), lt.clone(), line))), lt, line))
    }

    // ---------------------------------------------------------- operators

    fn check_unary(&mut self, op: UnOp, x: &Expr, e: &Expr) -> Result<TExpr> {
        match op {
            UnOp::Not => {
                let v = self.check_to(x, &Ty::Bool)?;
                Ok(mk(TK::Not(bx(v)), Ty::Bool, e.line))
            }
            UnOp::Neg => {
                let v = self.check_expr(x, None)?;
                let t = self.shallow(&v.ty);
                match &t {
                    Ty::Int | Ty::Float => Ok(mk(TK::Neg(bx(v)), t, e.line)),
                    Ty::Array(el) if self.shallow(el).is_num() => {
                        let one = if self.shallow(el) == Ty::Int { mk(TK::Int(-1), Ty::Int, e.line) } else { mk(TK::Float(-1.0), Ty::Float, e.line) };
                        Ok(mk(TK::ArrBin(BinOp::Mul, Shape::AS, bx(v), bx(one)), t, e.line))
                    }
                    Ty::Adt(..) => self.operator_method("neg", v, None, e.line, e.col),
                    _ => err(e.line, e.col, format!("cannot negate a value of type {}", self.show(&t))),
                }
            }
        }
    }

    fn check_binary(&mut self, op: BinOp, a: &Expr, b: &Expr, e: &Expr) -> Result<TExpr> {
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.check_to(a, &Ty::Bool)?;
                let r = self.check_to(b, &Ty::Bool)?;
                let k = if op == BinOp::And { TK::And(bx(l), bx(r)) } else { TK::Or(bx(l), bx(r)) };
                Ok(mk(k, Ty::Bool, e.line))
            }
            _ => {
                let l = self.check_expr(a, None)?;
                let r = self.check_expr(b, Some(&l.ty.clone()))?;
                self.bin_typed(op, l, r, e.line, e.col)
            }
        }
    }

    fn operator_method(&mut self, name: &str, l: TExpr, r: Option<TExpr>, line: u32, col: u32) -> Result<TExpr> {
        let lt = self.shallow(&l.ty);
        let Some((decl, vars)) = self.find_method(&lt, name) else {
            return err(line, col, format!("type '{}' does not support this operator (it has no '{name}' method)", self.show(&lt)));
        };
        let (targs, ptys, ret) = self.decl_sig(decl, vars)?;
        let mut xs = vec![self.coerce(l, &ptys[0], line, col)?];
        if let Some(r) = r {
            if ptys.len() != 2 {
                return err(line, col, format!("method '{name}' must take exactly one argument besides self"));
            }
            xs.push(self.coerce(r, &ptys[1], line, col)?);
        }
        Ok(mk(TK::Call(FnRef::Pending(decl, targs), xs), ret, line))
    }

    /// Binary operator on already-checked operands.
    pub fn bin_typed(&mut self, op: BinOp, l: TExpr, r: TExpr, line: u32, col: u32) -> Result<TExpr> {
        use BinOp::*;
        let mut lt = self.shallow(&l.ty);
        let mut rt = self.shallow(&r.ty);
        // an unknown operand takes the type of the known one
        match (&lt, &rt) {
            (Ty::Var(_), Ty::Var(_)) => {
                return err(line, col, "cannot infer the types of this operator's operands; add a type annotation")
            }
            (Ty::Var(_), t) | (t, Ty::Var(_)) => {
                let t = t.clone();
                self.unify(&l.ty, &t);
                self.unify(&r.ty, &t);
                lt = self.shallow(&l.ty);
                rt = self.shallow(&r.ty);
            }
            _ => {}
        }
        let is_cmp = matches!(op, Lt | Le | Gt | Ge | Eq | Ne);
        let bad = |s: &Self| -> Result<TExpr> {
            err(line, col, format!("operator cannot be applied to {} and {}", s.show(&lt), s.show(&rt)))
        };

        // arrays: element-wise arithmetic
        if !is_cmp && (matches!(lt, Ty::Array(_)) || matches!(rt, Ty::Array(_))) {
            if !matches!(op, Add | Sub | Mul | Div) {
                return bad(self);
            }
            let (el, shape, arr_ty) = match (&lt, &rt) {
                (Ty::Array(a), Ty::Array(b)) => {
                    if !self.try_unify(a, b) {
                        return bad(self);
                    }
                    ((**a).clone(), Shape::AA, lt.clone())
                }
                (Ty::Array(a), _) => ((**a).clone(), Shape::AS, lt.clone()),
                (_, Ty::Array(b)) => ((**b).clone(), Shape::SA, rt.clone()),
                _ => unreachable!(),
            };
            let el = self.shallow(&el);
            if !el.is_num() {
                return err(line, col, format!("element-wise arithmetic needs int[] or float[], found {}", self.show(&arr_ty)));
            }
            let (mut l, mut r) = (l, r);
            match shape {
                Shape::AS => self.coerce_in_place(&mut r, &el, line, col)?,
                Shape::SA => self.coerce_in_place(&mut l, &el, line, col)?,
                Shape::AA => {}
            }
            return Ok(mk(TK::ArrBin(op, shape, bx(l), bx(r)), arr_ty, line));
        }

        match (&lt, &rt) {
            (a, b) if a.is_num() && b.is_num() => {
                let (l, r, t) = self.promote(l, r);
                if is_cmp {
                    return Ok(mk(TK::Bin(op, bx(l), bx(r)), Ty::Bool, line));
                }
                Ok(match (op, &t) {
                    (Pow, Ty::Int) => mk(TK::Intr(Intr::Rt("firefly_ipow", true), vec![l, r]), Ty::Int, line),
                    (Pow, _) => mk(TK::Intr(Intr::Rt("firefly_pow", false), vec![l, r]), Ty::Float, line),
                    (Rem, Ty::Float) => mk(TK::Intr(Intr::Rt("firefly_fmod", false), vec![l, r]), Ty::Float, line),
                    _ => mk(TK::Bin(op, bx(l), bx(r)), t, line),
                })
            }
            (Ty::Str, _) | (_, Ty::Str) if op == Add => {
                let wrap = |x: TExpr| {
                    if x.ty == Ty::Str {
                        x
                    } else {
                        let l = x.line;
                        mk(TK::Intr(Intr::ToStr(false), vec![x]), Ty::Str, l)
                    }
                };
                if matches!(lt, Ty::Void) || matches!(rt, Ty::Void) {
                    return bad(self);
                }
                Ok(concat(wrap(l), wrap(r), line))
            }
            (Ty::Str, Ty::Str) if is_cmp => {
                if matches!(op, Eq | Ne) {
                    let eq = mk(TK::Intr(Intr::Rt("firefly_str_eq", false), vec![l, r]), Ty::Bool, line);
                    return Ok(if op == Eq { eq } else { mk(TK::Not(bx(eq)), Ty::Bool, line) });
                }
                let c = mk(TK::Intr(Intr::Rt("firefly_str_cmp", false), vec![l, r]), Ty::Int, line);
                Ok(mk(TK::Bin(op, bx(c), bx(mk(TK::Int(0), Ty::Int, line))), Ty::Bool, line))
            }
            (Ty::Bool, Ty::Bool) if matches!(op, Eq | Ne) => Ok(mk(TK::Bin(op, bx(l), bx(r)), Ty::Bool, line)),
            _ if matches!(op, Eq | Ne) => {
                if !self.try_unify(&l.ty, &r.ty) {
                    return err(line, col, format!("cannot compare {} with {}", self.show(&lt), self.show(&rt)));
                }
                Ok(mk(TK::Intr(Intr::EqOp(op == Ne), vec![l, r]), Ty::Bool, line))
            }
            (Ty::Adt(..), _) if is_cmp => {
                let c = self.operator_method("cmp", l, Some(r), line, col)?;
                Ok(mk(TK::Bin(op, bx(c), bx(mk(TK::Int(0), Ty::Int, line))), Ty::Bool, line))
            }
            (Ty::Adt(..), _) => {
                let name = match op {
                    Add => "add",
                    Sub => "sub",
                    Mul => "mul",
                    Div => "div",
                    Rem => "rem",
                    Pow => "pow",
                    _ => unreachable!(),
                };
                self.operator_method(name, l, Some(r), line, col)
            }
            _ => bad(self),
        }
    }

    // ------------------------------------------------------------- lambdas

    fn check_lambda(&mut self, params: &[LParam], body: &LambdaBody, hint: Option<&Ty>, line: u32, col: u32) -> Result<TExpr> {
        let h = hint.map(|h| self.shallow(h));
        let (hps, hret) = match h {
            Some(Ty::Fn(ps, r)) if ps.len() == params.len() => (Some(ps), Some(*r)),
            _ => (None, None),
        };
        let mut ptys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = match (&p.ty, &hps) {
                (Some(te), Some(ps)) => {
                    let t = self.resolve_ty(te)?;
                    if !self.try_unify(&t, &ps[i]) {
                        return err(te.line, te.col, format!("parameter type {} does not match the expected {}", self.show(&t), self.show(&ps[i])));
                    }
                    t
                }
                (Some(te), None) => self.resolve_ty(te)?,
                (None, Some(ps)) => ps[i].clone(),
                (None, None) => self.fresh(),
            };
            ptys.push(t);
        }
        let ret = hret.unwrap_or_else(|| self.fresh());
        self.st.ctxs.push(FnCtx::new(ret.clone(), true));
        let env = self.new_var(Ty::Int);
        let mut pids = vec![env];
        let mut result = (|| -> Result<Vec<TStmt>> {
            for (p, t) in params.iter().zip(&ptys) {
                pids.push(self.declare(&p.name, t.clone(), line, col)?);
            }
            match body {
                LambdaBody::Expr(b) => {
                    let te = self.check_expr(b, Some(&ret))?;
                    if self.shallow(&te.ty) == Ty::Void {
                        if !self.try_unify(&ret, &Ty::Void) {
                            return err(b.line, b.col, format!("this lambda must return {}, but its body has no value", self.show(&ret)));
                        }
                        Ok(vec![TStmt::Expr(te)])
                    } else {
                        let te = self.coerce(te, &ret, b.line, b.col)?;
                        Ok(vec![TStmt::Return(Some(te))])
                    }
                }
                LambdaBody::Block(stmts) => {
                    let ss = self.check_stmts(stmts)?;
                    if !returns_stmts(&ss) && !self.try_unify(&ret, &Ty::Void) {
                        return err(line, col, format!("this lambda must return {}", self.show(&ret)));
                    }
                    Ok(ss)
                }
            }
        })();
        let ctx = self.st.ctxs.pop().unwrap();
        let body_stmts = result.take_ok()?;
        let mut stmts = Vec::new();
        for (k, c) in ctx.captures.iter().enumerate() {
            let load = mk(
                TK::Intr(Intr::EnvLoad(k), vec![mk(TK::Var(env), Ty::Int, line)]),
                c.ty.clone(),
                line,
            );
            stmts.push(TStmt::Let(c.local_id, Some(load)));
        }
        stmts.extend(body_stmts);
        let tf = TFunc { name: "lambda".into(), params: pids, ret: ret.clone(), body: stmts, var_tys: ctx.var_tys };
        let fidx = self.funcs.len();
        self.funcs.push(Some(tf));
        self.st.lambdas.push(fidx);
        let captures: Vec<TExpr> =
            ctx.captures.iter().map(|c| mk(TK::Var(c.outer_id), c.ty.clone(), line)).collect();
        Ok(mk(TK::MakeClosure { func: fidx, captures }, Ty::Fn(ptys, Box::new(ret)), line))
    }

    // ------------------------------------------------------------------ ?

    fn check_try(&mut self, x: &Expr, e: &Expr) -> Result<TExpr> {
        let line = e.line;
        let v = self.check_expr(x, None)?;
        let t = self.shallow(&v.ty);
        let Ty::Adt(n, targs) = &t else {
            return err(e.line, e.col, format!("`?` needs an Option or Result, found {}", self.show(&t)));
        };
        let ret = self.ctx().ret.clone();
        let bad_fn = |what: &str| -> Result<TExpr> {
            err(e.line, e.col, format!("`?` on {what} can only be used in a function that returns {what}"))
        };
        match n.as_str() {
            "Option" => {
                let rt = self.shallow(&ret);
                let rty = match rt {
                    Ty::Var(_) => {
                        let o = self.fresh_adt("Option");
                        self.unify(&ret, &o);
                        o
                    }
                    Ty::Adt(ref rn, _) if rn == "Option" => rt.clone(),
                    _ => return bad_fn("Option"),
                };
                let (none_i, some_i) = (self.variant_index("Option", "None").unwrap(), self.variant_index("Option", "Some").unwrap());
                let pty = targs[0].clone();
                let bind = self.new_var(pty.clone());
                let a1 = TArm {
                    pat: TPatN {
                        pat: TPat::Variant { idx: some_i, fields: vec![TPatN { pat: TPat::Bind(bind), ty: pty.clone() }] },
                        ty: t.clone(),
                    },
                    guard: None,
                    body: mk(TK::Var(bind), pty.clone(), line),
                };
                let none_v = mk(TK::EnumNew { variant: none_i, fields: vec![] }, rty, line);
                let a2 = TArm {
                    pat: TPatN { pat: TPat::Variant { idx: none_i, fields: vec![] }, ty: t.clone() },
                    guard: None,
                    body: never_return(Some(none_v), line),
                };
                Ok(mk(TK::Match { scrut: bx(v), arms: vec![a1, a2] }, pty, line))
            }
            "Result" => {
                let rt = self.shallow(&ret);
                let rty = match rt {
                    Ty::Var(_) => {
                        let o = self.fresh_adt("Result");
                        self.unify(&ret, &o);
                        o
                    }
                    Ty::Adt(ref rn, _) if rn == "Result" => rt.clone(),
                    _ => return bad_fn("Result"),
                };
                let Ty::Adt(_, rargs) = &rty else { unreachable!() };
                if !self.try_unify(&rargs[1], &targs[1]) {
                    return err(
                        e.line,
                        e.col,
                        format!("the error type {} does not match the function's error type {}", self.show(&targs[1]), self.show(&rargs[1])),
                    );
                }
                let (ok_i, err_i) = (self.variant_index("Result", "Ok").unwrap(), self.variant_index("Result", "Err").unwrap());
                let (pty, ety) = (targs[0].clone(), targs[1].clone());
                let b_ok = self.new_var(pty.clone());
                let b_err = self.new_var(ety.clone());
                let a1 = TArm {
                    pat: TPatN {
                        pat: TPat::Variant { idx: ok_i, fields: vec![TPatN { pat: TPat::Bind(b_ok), ty: pty.clone() }] },
                        ty: t.clone(),
                    },
                    guard: None,
                    body: mk(TK::Var(b_ok), pty.clone(), line),
                };
                let ev = mk(TK::EnumNew { variant: err_i, fields: vec![mk(TK::Var(b_err), ety.clone(), line)] }, rty, line);
                let a2 = TArm {
                    pat: TPatN {
                        pat: TPat::Variant { idx: err_i, fields: vec![TPatN { pat: TPat::Bind(b_err), ty: ety }] },
                        ty: t.clone(),
                    },
                    guard: None,
                    body: never_return(Some(ev), line),
                };
                Ok(mk(TK::Match { scrut: bx(v), arms: vec![a1, a2] }, pty, line))
            }
            _ => err(e.line, e.col, format!("`?` needs an Option or Result, found {}", self.show(&t))),
        }
    }
}

trait TakeOk<T> {
    fn take_ok(&mut self) -> Result<T>;
}

impl<T: Default> TakeOk<T> for Result<T> {
    fn take_ok(&mut self) -> Result<T> {
        std::mem::replace(self, Ok(T::default()))
    }
}
