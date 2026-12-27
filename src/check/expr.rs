//! Expression checking.

use super::nulls::uncell;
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

    /// The enum value that `name` alone means in the file of `line`.
    pub fn bare_variant(&self, name: &str, line: u32) -> Option<(String, usize)> {
        self.global_variants.get(name).or_else(|| self.near_variants.get(&(crate::error::file_of(line), name.to_string()))).cloned()
    }

    /// Where a name alone could be a value of several enums: what to write instead.
    fn which_variant(&self, name: &str) -> Option<String> {
        let of: Vec<String> = self.unclear_variants.get(name)?.iter().map(|e| format!("'{}'", e.rsplit(crate::hir::MAIN_PREFIX).next().unwrap_or(e))).collect();
        let first = of[0].trim_matches('\'');
        Some(format!("'{name}' is a value of {} and {}; write the enum in front, like `{}.{name}`", of[..of.len() - 1].join(", "), of[of.len() - 1], first.rsplit('.').next().unwrap_or(first)))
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
        // literals adopt the expected numeric type
        if matches!(e.kind, TK::Int(_) | TK::Neg(_)) || matches!(e.kind, TK::Float(_)) {
            if matches!(t, Ty::Sized(_) | Ty::F32) && matches!(from, Ty::Int | Ty::Float) && Self::is_literal(&e) {
                return self.lit_retype(e, &t, line, col);
            }
        }
        // the literal 0 is a zero of any quantity (`T acc = 0` in generic maths over units)
        if matches!(t, Ty::Unit(_)) && matches!(e.kind, TK::Int(0)) || matches!(t, Ty::Unit(_)) && matches!(e.kind, TK::Float(z) if z == 0.0) {
            return Ok(mk(TK::Float(0.0), t.clone(), e.line));
        }
        // numbers convert to "number-like" types that define `__lift_<Type>(float)` (Dual, Var, ...)
        let lift = match &t {
            Ty::Adt(n, a) if a.is_empty() && matches!(from, Ty::Int | Ty::Float) => self.free_fns.get(&format!("__lift_{n}")).copied(),
            _ => None,
        };
        {
            if let Some(decl) = lift {
                let arg = if from == Ty::Int { let l = e.line; mk(TK::IntToFloat(bx(e)), Ty::Float, l) } else { e };
                let (targs, _, r) = self.decl_sig(decl, vec![])?;
                return Ok(mk(TK::Call(FnRef::Pending(decl, targs), vec![arg]), r, line));
            }
        }
        // plain values (and lists of them) convert to `Json` (std/json.ffx)
        if matches!(&t, Ty::Adt(n, a) if n == "Json" && a.is_empty()) {
            let conv = match &from {
                Ty::Int => Some("__json_from_int"),
                Ty::Float => Some("__json_from_float"),
                Ty::Str => Some("__json_from_str"),
                Ty::Bool => Some("__json_from_bool"),
                Ty::List(el) => match self.shallow(el) {
                    Ty::Int => Some("__json_from_ints"),
                    Ty::Float => Some("__json_from_floats"),
                    Ty::Str => Some("__json_from_strs"),
                    Ty::Adt(n, _) if n == "Json" => Some("__json_from_list"),
                    _ => None,
                },
                Ty::Array(el) => match self.shallow(el) {
                    Ty::Int => Some("__json_from_int_arr"),
                    Ty::Float => Some("__json_from_float_arr"),
                    Ty::Str => Some("__json_from_str_arr"),
                    Ty::Bool => Some("__json_from_bool_arr"),
                    Ty::Adt(n, _) if n == "Json" => Some("__json_from_arr"),
                    _ => None,
                },
                Ty::Map(k, v) if self.shallow(k) == Ty::Str && matches!(self.shallow(v), Ty::Adt(n, _) if n == "Json") => {
                    Some("__json_from_map")
                }
                _ => None,
            };
            if let Some(&decl) = conv.and_then(|c| self.free_fns.get(c)) {
                let (targs, _, r) = self.decl_sig(decl, vec![])?;
                return Ok(mk(TK::Call(FnRef::Pending(decl, targs), vec![e]), r, line));
            }
            // a class that says itself what it is in JSON (Decimal, DateTime, Set...)
            if matches!(&from, Ty::Adt(..)) && !super::zonk::has_var(&self.deep(&from)) && self.own_to_json(&from).is_some() {
                return self.serde_to_json(e, line, col);
            }
            // null, or a value that converts
            if let Some(inner) = self.nullable_inner(&from) {
                let own = matches!(&inner, Ty::Adt(..)) && !super::zonk::has_var(&self.deep(&inner)) && self.own_to_json(&inner).is_some();
                if own || matches!(inner, Ty::Int | Ty::Float | Ty::Str | Ty::Bool) {
                    return self.serde_to_json(e, line, col);
                }
            }
        }
        // lossless widening
        let widen = match (&from, &t) {
            (Ty::Sized(k), Ty::Int) => *k != Sk::U64,
            (Ty::F32, Ty::Float) => true,
            _ => false,
        };
        if widen {
            let l = e.line;
            return Ok(mk(TK::Conv(bx(e)), t, l));
        }
        if self.try_unify(&e.ty, to) {
            return Ok(e);
        }
        // a data class value as one of its interfaces (see boxes.rs)
        if self.boxes_to(&from, &t) {
            let mut e = self.box_value(e, line)?;
            e.ty = t;
            return Ok(e);
        }
        // `Option<T>` -> `T?`
        if let (Ty::Adt(o, a), Some(ti)) = (&from, self.nullable_inner(&t)) {
            if o == "Option" && !matches!(self.shallow(&ti), Ty::Adt(n, _) if n == "Option") && self.try_unify(&a[0], &ti) {
                return self.option_to_null(e, line);
            }
        }
        // `T` -> `T?`, `Sub?` -> `Base?`, `int?` -> `float?`
        if let Some(ti) = self.nullable_inner(&t) {
            let Some(fi) = self.nullable_inner(&from) else {
                return match self.coerce(e.clone(), &ti, line, col) {
                    Ok(c) => Ok(self.wrap(c, &t)),
                    Err(_) => err(line, col, format!("expected {}, found {}", self.show(to), self.show(&e.ty))),
                };
            };
            if self.is_scalar(&fi) || self.boxes_to(&fi, &ti) {
                let l = e.line;
                let tmp = self.new_var(from.clone());
                let v = self.unwrap(mk(TK::Var(tmp), from.clone(), l));
                if let Ok(c) = self.coerce(v, &ti, line, col) {
                    let c = self.wrap(c, &t);
                    let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), from.clone(), l)]), Ty::Bool, l);
                    let null = mk(TK::Int(0), t.clone(), l);
                    let r = mk(TK::If(bx(isnull), bx(null), bx(c)), t.clone(), l);
                    return Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(e))], bx(r)), t, l));
                }
            } else {
                let mut probe = e.clone();
                probe.ty = fi;
                if let Ok(mut c) = self.coerce(probe, &ti, line, col) {
                    c.ty = t.clone();
                    return Ok(c);
                }
            }
        }
        if matches!(from, Ty::Nullable(_)) && matches!(e.kind, TK::Int(0)) && !matches!(t, Ty::Nullable(_) | Ty::Var(_)) {
            let ts = self.show(&t);
            return err(
                line,
                col,
                match &t {
                    Ty::Adt(n, _) if n == "Option" => format!("type {ts} cannot be null: an empty Option is written `None`"),
                    _ => format!("type {ts} cannot be null: write the type as `{ts}?` if there may be no value"),
                },
            );
        }
        if let Some(inner) = self.nullable_inner(&from) {
            if self.try_unify(&inner, &t) || matches!(inner, Ty::Adt(..)) && matches!(t, Ty::Adt(..)) && self.is_subtype(&inner, &t) || inner.is_num() && t.is_num() {
                return self.null_use_err(&from, &format!("expected {}", self.show(&t)), line, col);
            }
        }
        if matches!(from, Ty::Adt(..)) && matches!(t, Ty::Adt(..)) && self.is_subtype(&e.ty, to) {
            let mut e = e;
            e.ty = t;
            return Ok(e);
        }
        // the two sequence types: name the conversion
        let hint = match (&t, &from) {
            (Ty::List(a), Ty::Array(b)) if self.try_unify(a, b) => " (an array has a fixed size; `.to_list()` makes a List from it)",
            (Ty::Array(a), Ty::List(b)) if self.try_unify(a, b) => " (`.to_array()` makes an array from a List)",
            _ => "",
        };
        err(line, col, format!("expected {}, found {}{hint}", self.show(to), self.show(&e.ty)))
    }

    fn is_literal(e: &TExpr) -> bool {
        match &e.kind {
            TK::Int(_) | TK::Float(_) => true,
            TK::Neg(a) => Self::is_literal(a),
            _ => false,
        }
    }

    /// Retype an int/float literal (possibly negated) to a sized integer or f32 type.
    pub fn lit_retype(&mut self, e: TExpr, to: &Ty, line: u32, col: u32) -> Result<TExpr> {
        let (neg, inner) = match &e.kind {
            TK::Neg(a) => (true, &**a),
            _ => (false, &e),
        };
        match (&inner.kind, to) {
            (TK::Int(v), Ty::Sized(k)) if inner.ty == Ty::Int => {
                let v = if neg { v.wrapping_neg() } else { *v };
                let ok = if k.bits() == 64 { !neg || k.signed() || v == 0 } else { v >= k.min() && v <= k.max() };
                if !ok {
                    return err(line, col, format!("the literal {v} does not fit in {}", k.name()));
                }
                Ok(mk(TK::Int(v), to.clone(), e.line))
            }
            (TK::Int(v), Ty::F32) if inner.ty == Ty::Int => {
                let v = if neg { -(*v as f64) } else { *v as f64 };
                Ok(mk(TK::Float(v as f32 as f64), Ty::F32, e.line))
            }
            (TK::Float(v), Ty::F32) if inner.ty == Ty::Float => {
                let v = if neg { -*v } else { *v };
                Ok(mk(TK::Float(v as f32 as f64), Ty::F32, e.line))
            }
            _ => Ok(e),
        }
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
        // an expected `T?` guides the expression like `T` (the value converts afterwards)
        let hint = match hint.as_ref().map(|h| self.shallow(h)) {
            Some(Ty::Nullable(x)) if !matches!(&e.kind, ExprKind::Ident(n) if n == "null") => Some(uncell(*x)),
            _ => hint,
        };
        let hint = hint.as_ref();
        let line = e.line;
        match &e.kind {
            ExprKind::Int(v) => {
                let lit = mk(TK::Int(*v), Ty::Int, line);
                match hint.map(|h| self.shallow(h)) {
                    Some(t @ (Ty::Sized(_) | Ty::F32)) => self.lit_retype(lit, &t, e.line, e.col),
                    _ => Ok(lit),
                }
            }
            ExprKind::Char(v) => Ok(mk(TK::Int(*v), Ty::Char, line)),
            ExprKind::UnitLit { value, unit } => self.check_unit_lit(value, unit),
            ExprKind::TypeName(_) => err(e.line, e.col, "a type is not a value here; use it as `Type<...>.field` or `Type<...>.method()`"),
            ExprKind::UnitRef(n) => match self.unit_const(n, line) {
                Some(c) => Ok(c),
                None => err(e.line, e.col, format!("unknown unit '{n}'")),
            },
            ExprKind::Float(v) => {
                let lit = mk(TK::Float(*v), Ty::Float, line);
                match hint.map(|h| self.shallow(h)) {
                    Some(Ty::F32) => self.lit_retype(lit, &Ty::F32, e.line, e.col),
                    _ => Ok(lit),
                }
            }
            ExprKind::Bool(v) => Ok(mk(TK::Bool(*v), Ty::Bool, line)),
            ExprKind::Str(s) => Ok(mk(TK::Str(s.clone()), Ty::Str, line)),
            ExprKind::Interp(parts) => self.check_interp(parts, line),
            ExprKind::Ident(n) => self.check_ident(n, e, hint),
            ExprKind::Path(p) => self.check_path(p, e, hint),
            ExprKind::Unary(op, x) => self.check_unary(*op, x, e, hint),
            ExprKind::Binary(op, a, b) => self.check_binary(*op, a, b, e),
            ExprKind::Call { callee, args } => {
                self.call_hint = hint.map(|h| (e as *const Expr as usize, h.clone()));
                self.check_call(callee, args, e, hint)
            }
            ExprKind::MethodCall { recv, name, args } => {
                self.null_discard = matches!(want, Want::Discard) && matches!(recv.kind, ExprKind::Try(_));
                self.call_hint = hint.map(|h| (e as *const Expr as usize, h.clone()));
                self.check_method_call(recv, name, args, e)
            }
            ExprKind::Field(o, n) => self.check_field(o, n, e),
            ExprKind::Index(a, i) => self.check_index(a, i, e),
            ExprKind::NewArray { elem, len } => {
                let el = self.resolve_ty(elem)?;
                if !matches!(el, Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Char | Ty::Sized(_) | Ty::F32) && !self.is_value_ty(&el) {
                    return err(
                        elem.line,
                        elem.col,
                        format!("`new {}[n]` is not supported: arrays can only be created for number, char, bool, string and value-struct elements (use a List or an array literal)", self.show(&el)),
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
                        if self.shallow(h).is_num() || self.nullable_inner(h).is_some() || matches!(self.shallow(h), Ty::Adt(ref n, _) if self.is_iface(n)) {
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
            ExprKind::Slice { base, lo, hi, inclusive } => self.check_slice(base, lo.as_deref(), hi.as_deref(), *inclusive, e),
            ExprKind::Is(x, te) => self.check_is(x, te, e),
            ExprKind::As(x, te) => self.check_as(x, te, e),
            ExprKind::Super => err(e.line, e.col, "`super` can only be used as `super(...)` or `super.method(...)`"),
        }
    }

    /// Read of a local variable; variables kept in a shared cell are read through it.
    pub fn var_expr(&mut self, id: usize, ty: Ty, line: u32) -> TExpr {
        if self.ctx().boxed.contains(&id) {
            let el = match self.shallow(&ty) {
                Ty::List(e) => *e,
                t => t,
            };
            let v = mk(TK::Var(id), ty, line);
            return mk(TK::Intr(Intr::ListGet, vec![v, mk(TK::Int(0), Ty::Int, line)]), el, line);
        }
        mk(TK::Var(id), ty, line)
    }

    fn class_id_of(&mut self, t: &Ty) -> Option<i64> {
        match self.class_id(t) {
            Some(id) => Some(id),
            None => self.box_ty(t).and_then(|b| self.class_id_of(&b)),
        }
    }

    fn check_slice(&mut self, base: &Expr, lo: Option<&Expr>, hi: Option<&Expr>, inclusive: bool, e: &Expr) -> Result<TExpr> {
        let (line, col) = (e.line, e.col);
        let arg = |x: Expr| Arg { name: None, value: x };
        let hi = hi.map(|h| {
            if inclusive {
                let one = Expr { kind: ExprKind::Int(1), line, col };
                Expr { kind: ExprKind::Binary(BinOp::Add, Box::new(h.clone()), Box::new(one)), line, col }
            } else {
                h.clone()
            }
        });
        let (name, args) = match (lo, hi) {
            (Some(l), Some(h)) => ("slice", vec![arg(l.clone()), arg(h)]),
            (Some(l), None) => ("slice_from", vec![arg(l.clone())]),
            (None, Some(h)) => ("slice_to", vec![arg(h)]),
            (None, None) => ("copy", vec![]),
        };
        self.check_method_call(base, name, &args, e)
    }

    fn check_is(&mut self, x: &Expr, te: &TypeExpr, e: &Expr) -> Result<TExpr> {
        let v = self.check_expr(x, None)?;
        let vt = self.shallow(&v.ty);
        // `shape is Shape.Circle`
        if let TyKind::Named(n, _) = &te.kind {
            let en = n.rsplit_once('.').filter(|(p, _)| matches!(self.adts.get(*p).map(|d| &d.kind), Some(AdtKind::Enum(_))));
            if let Some((en, name)) = en {
                let Some(idx) = self.variant_index(en, name) else {
                    return err(te.line, te.col, format!("enum '{en}' has no value '{name}'"));
                };
                crate::index::member_after((te.line, te.col), en, name);
                if !matches!(&vt, Ty::Adt(a, _) if a == en) {
                    return err(x.line, x.col, format!("`is {en}.{name}` needs a value of type {en}, found {}", self.show(&vt)));
                }
                let AdtInfo::Enum { variants, .. } = self.adt_info(&vt)? else { unreachable!() };
                let fields = variants[idx].1.iter().map(|t| TPatN { pat: TPat::Wild, ty: t.clone() }).collect();
                let arm = |pat, yes| TArm { pat: TPatN { pat, ty: vt.clone() }, guard: None, body: mk(TK::Bool(yes), Ty::Bool, e.line) };
                let arms = vec![arm(TPat::Variant { idx, fields }, true), arm(TPat::Wild, false)];
                return Ok(mk(TK::Match { scrut: bx(v), arms }, Ty::Bool, e.line));
            }
        }
        let target = self.resolve_ty(te)?;
        if !self.is_class_ty(&vt) {
            return err(x.line, x.col, format!("`is` needs a class or interface value, found {}", self.show(&vt)));
        }
        let Some(id) = self.class_id_of(&target) else {
            return err(te.line, te.col, format!("`is` needs a class or interface type, found {}", self.show(&target)));
        };
        let mut v = v;
        v.ty = Ty::Int;
        Ok(mk(TK::Intr(Intr::Rt("firefly_is_instance", false), vec![v, mk(TK::Int(id), Ty::Int, e.line)]), Ty::Bool, e.line))
    }

    fn check_as(&mut self, x: &Expr, te: &TypeExpr, e: &Expr) -> Result<TExpr> {
        let target = self.resolve_ty(te)?;
        let v = self.check_expr(x, None)?;
        let vt = self.shallow(&v.ty);
        match (&vt, &target) {
            (Ty::Int, Ty::Float) => return Ok(mk(TK::IntToFloat(bx(v)), Ty::Float, e.line)),
            (Ty::Float, Ty::Int) => return Ok(mk(TK::FloatToInt(bx(v)), Ty::Int, e.line)),
            (Ty::Float | Ty::Unit(_), Ty::Float | Ty::Unit(_)) => {
                let mut v = v;
                v.ty = target.clone();
                return Ok(v);
            }
            (Ty::Int, Ty::Unit(_)) => return Ok(mk(TK::IntToFloat(bx(v)), target.clone(), e.line)),
            (a, b) if a == b && a.is_numeric() => return Ok(v),
            (a, b) if a.is_numeric() && b.is_numeric() => return Ok(mk(TK::Conv(bx(v)), b.clone(), e.line)),
            (Ty::Bool, b) if b.is_intlike() => return Ok(mk(TK::Conv(bx(v)), b.clone(), e.line)),
            _ => {}
        }
        if self.is_class_ty(&vt) {
            let Some(id) = self.class_id_of(&target) else {
                return err(te.line, te.col, format!("cannot cast a class value to {}", self.show(&target)));
            };
            let mut v = v;
            v.ty = Ty::Int;
            let cast = |v, t| mk(TK::Intr(Intr::Rt("firefly_class_cast", true), vec![v, mk(TK::Int(id), Ty::Int, e.line)]), t, e.line);
            return Ok(match self.box_ty(&target) {
                Some(b) => {
                    let c = cast(v, b.clone());
                    self.unbox_value(c, &b, e.line)
                }
                None => cast(v, target),
            });
        }
        err(e.line, e.col, format!("cannot convert {} to {} with `as`", self.show(&vt), self.show(&target)))
    }

    // ------------------------------------------------------ interpolation

    fn check_interp(&mut self, parts: &[InterpPart], line: u32) -> Result<TExpr> {
        let mut acc: Option<TExpr> = None;
        for p in parts {
            let piece = match p {
                InterpPart::Lit(s) => mk(TK::Str(s.clone()), Ty::Str, line),
                InterpPart::Expr(x, Some(f)) => self.check_format(x, f, line)?,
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

    /// `{x:format}` in a text.
    fn check_format(&mut self, x: &Expr, f: &Format, line: u32) -> Result<TExpr> {
        let probe = self.check_expr(x, None)?;
        let int = |v: i64| mk(TK::Int(v), Ty::Int, line);
        let rt = |name: &'static str, args: Vec<TExpr>| mk(TK::Intr(Intr::Rt(name, false), args), Ty::Str, line);
        let mut label = None;
        let mut number = true;
        let t = self.shallow(&probe.ty);
        let bad = |what: &str, on: &str| err(x.line, x.col, format!("the format `{what}` is for {on}"));
        let text = match t {
            Ty::Int | Ty::Sized(_) if matches!(f.kind, Some('x' | 'X' | 'b' | 'o')) => {
                if f.digits.is_some() || f.comma {
                    return bad(".", "numbers in the usual form");
                }
                let v = self.coerce(probe, &Ty::Int, x.line, x.col)?;
                let base = match f.kind {
                    Some('b') => 2,
                    Some('o') => 8,
                    Some('X') => -16,
                    _ => 16,
                };
                rt("firefly_str_radix", vec![v, int(base)])
            }
            Ty::Int | Ty::Sized(_) if f.digits.is_none() && f.kind.is_none() => mk(TK::Intr(Intr::ToStr(false), vec![probe]), Ty::Str, line),
            Ty::Int | Ty::Sized(_) | Ty::Float | Ty::F32 | Ty::Unit(_) => {
                let v = match &t {
                    Ty::Unit(dims) => {
                        label = Some(unit_label(dims));
                        TExpr { ty: Ty::Float, ..probe }
                    }
                    _ => self.coerce(probe, &Ty::Float, x.line, x.col)?,
                };
                match f.kind {
                    Some('%') => {
                        let v = mk(TK::Bin(BinOp::Mul, bx(v), bx(mk(TK::Float(100.0), Ty::Float, line))), Ty::Float, line);
                        concat(rt("firefly_str_fmt_float", vec![v, int(f.digits.unwrap_or(0))]), mk(TK::Str("%".into()), Ty::Str, line), line)
                    }
                    Some('e') => rt("firefly_str_fmt_exp", vec![v, int(f.digits.unwrap_or(6))]),
                    Some(k) => return bad(&k.to_string(), "int"),
                    None => match f.digits {
                        Some(d) => rt("firefly_str_fmt_float", vec![v, int(d)]),
                        None => mk(TK::Intr(Intr::ToStr(false), vec![v]), Ty::Str, line),
                    },
                }
            }
            Ty::Var(_) => return err(x.line, x.col, "the type of this value is not known yet; add a type annotation"),
            Ty::Adt(n, _) if n == "Decimal" && f.kind.is_none() => {
                let v = match f.digits {
                    Some(d) => self.serde_call("__decimal_round", vec![probe, int(d)], line)?,
                    None => probe,
                };
                mk(TK::Intr(Intr::ToStr(false), vec![v]), Ty::Str, line)
            }
            t => {
                number = matches!(&t, Ty::Adt(n, _) if n == "BigInt");
                if f.digits.is_some() || f.kind.is_some() || (!number && (f.zero || f.comma || f.plus)) {
                    return err(x.line, x.col, format!("this format is for numbers, not for {}", self.show(&t)));
                }
                mk(TK::Intr(Intr::ToStr(false), vec![probe]), Ty::Str, line)
            }
        };
        let text = if f.width == 0 && !f.plus && !f.comma {
            text
        } else {
            let mut flags = f.flags();
            if flags & 3 == 0 {
                flags |= if number { 2 } else { 1 };
            }
            rt("firefly_str_format", vec![text, int(f.width), int(flags)])
        };
        Ok(match label {
            Some(l) => concat(text, mk(TK::Str(format!(" {l}")), Ty::Str, line), line),
            None => text,
        })
    }

    // -------------------------------------------------------- identifiers

    fn check_ident(&mut self, name: &str, e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let line = e.line;
        if name == "null" && self.lookup_var("null").is_none() {
            return Ok(self.null_lit(hint, line));
        }
        if let Some((id, ty)) = self.lookup_var(name) {
            let v = self.var_expr(id, ty, line);
            // a narrowed `int?`: read its cell
            return Ok(if self.ctx().narrowed.contains(&id) { self.unwrap(v) } else { v });
        }
        if let Some(fe) = self.implicit_field(name, e) {
            return self.check_expr(&fe, hint);
        }
        if let Some(m) = self.static_in_scope(name) {
            if let Some(c) = self.current_class() {
                crate::index::member((e.line, e.col), &c, name);
            }
            return self.check_ident(&m, e, hint);
        }
        if self.gstatics.contains_key(name) {
            let (g, t) = self.gstatic_in_scope(name, line, e.col)?;
            return Ok(mk(TK::Global(g), t, line));
        }
        if let Some(&g) = self.globals.get(name) {
            return Ok(mk(TK::Global(g), self.global_tys[g].clone(), line));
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
        if let Some((en, vi)) = self.bare_variant(name, e.line) {
            crate::index::member((e.line, e.col), &en, name);
            return self.make_variant(&en, vi, None, hint, e.line, e.col);
        }
        if let Some(ds) = self.fn_overloads.get(name).cloned() {
            let cands = ds.into_iter().map(|d| (d, vec![])).collect();
            let (decl, vars) = self.pick_fn_value(cands, hint, name, e.line, e.col)?;
            let (targs, ps, r) = self.decl_sig(decl, vars)?;
            return Ok(mk(TK::FuncValue(FnRef::Pending(decl, targs)), Ty::Fn(ps, Box::new(r)), line));
        }
        if let Some(&decl) = self.free_fns.get(name) {
            let (targs, ps, r) = self.decl_sig(decl, vec![])?;
            return Ok(mk(TK::FuncValue(FnRef::Pending(decl, targs)), Ty::Fn(ps, Box::new(r)), line));
        }
        if let Some(c) = self.unit_const(name, line) {
            return Ok(c);
        }
        if let Some(m) = self.which_variant(name) {
            return err(e.line, e.col, m);
        }
        err(e.line, e.col, format!("undefined variable '{name}'{}", self.hint_name(name)))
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
            "char" => return Ok(Ty::Char),
            "f32" => return Ok(Ty::F32),
            "f64" => return Ok(Ty::Float),
            "i64" => return Ok(Ty::Int),
            _ => {}
        }
        if let Some(k) = Sk::from_name(name) {
            return Ok(Ty::Sized(k));
        }
        if self.adts.contains_key(name) {
            return Ok(self.fresh_adt(name));
        }
        err(line, col, format!("unknown type '{name}'{}", self.hint_type(name)))
    }

    fn check_path(&mut self, p: &[String], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        if p.len() != 2 {
            return err(e.line, e.col, "a type is followed by one name: `Color.Red`");
        }
        let ty = self.resolve_head(&p[0], e.line, e.col)?;
        let konst = match (&ty, p[1].as_str()) {
            (Ty::Int, "MAX") => Some((i64::MAX, Ty::Int)),
            (Ty::Int, "MIN") => Some((i64::MIN, Ty::Int)),
            (Ty::Int, "BITS") => Some((64, Ty::Int)),
            (Ty::Sized(k), "MAX") => Some((k.max(), ty.clone())),
            (Ty::Sized(k), "MIN") => Some((k.min(), ty.clone())),
            (Ty::Sized(k), "BITS") => Some((k.bits() as i64, Ty::Int)),
            (Ty::Char, "MAX") => Some((0x10FFFF, Ty::Char)),
            (Ty::Char, "MIN") => Some((0, Ty::Char)),
            _ => None,
        };
        if let Some((v, t)) = konst {
            return Ok(mk(TK::Int(v), t, e.line));
        }
        let fk = match (&ty, p[1].as_str()) {
            (Ty::F32, "MAX") => Some(f32::MAX as f64),
            (Ty::F32, "MIN") => Some(f32::MIN as f64),
            (Ty::F32, "EPSILON") => Some(f32::EPSILON as f64),
            (Ty::Float, "MAX") => Some(f64::MAX),
            (Ty::Float, "MIN") => Some(f64::MIN),
            (Ty::Float, "EPSILON") => Some(f64::EPSILON),
            _ => None,
        };
        if let Some(v) = fk {
            return Ok(mk(TK::Float(v), ty.clone(), e.line));
        }
        if let Ty::Adt(n, _) = &ty {
            if let Some(vi) = self.variant_index(n, &p[1]) {
                crate::index::member_after((e.line, e.col), n, &p[1]);
                return self.make_variant(&n.clone(), vi, None, hint, e.line, e.col);
            }
        }
        if self.method_variants.contains_key(&p[1]) {
            let cands = self.method_cands(&ty, &p[1]);
            if cands.len() > 1 {
                let (decl, vars) = self.pick_fn_value(cands, hint, &p[1], e.line, e.col)?;
                crate::index::call(e, &p[1], self.decl_at(decl));
                let (targs, ps, r) = self.decl_sig(decl, vars)?;
                return Ok(mk(TK::FuncValue(FnRef::Pending(decl, targs)), Ty::Fn(ps, Box::new(r)), e.line));
            }
        }
        if let Some((decl, vars)) = self.find_method(&ty, &p[1]) {
            crate::index::call(e, &p[1], self.decl_at(decl));
            let (targs, ps, r) = self.decl_sig(decl, vars)?;
            return Ok(mk(TK::FuncValue(FnRef::Pending(decl, targs)), Ty::Fn(ps, Box::new(r)), e.line));
        }
        if let Some(AdtKind::Enum(vs)) = self.adts.get(&p[0]).map(|d| &d.kind) {
            let known = vs.iter().map(|v| v.name.clone()).collect::<Vec<_>>().join(", ");
            return err(e.line, e.col, format!("enum '{}' has no value '{}'; it has {known}", p[0], p[1]));
        }
        err(e.line, e.col, format!("type '{}' has no static field or method '{}'", self.show(&ty), p[1]))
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
            let names = self.field_names(en, vi);
            if let Some(a) = args.iter().find(|a| a.name.is_some()) {
                if names.is_empty() {
                    return err(a.value.line, a.value.col, format!("the values of '{vname}' have no names; write them in order, or name them in the enum: `{vname}(int first, ...)`"));
                }
            }
            for a in args {
                if let Some(n) = &a.name {
                    crate::index::named_field(&a.value, &format!("{en}.{vname}"), n);
                }
            }
            let names = if names.is_empty() { vec![String::new(); ftys.len()] } else { names };
            for (x, t) in self.order_args(&names, args, line, col, &format!("'{vname}'"))?.into_iter().zip(&ftys) {
                fields.push(self.check_to(x, t)?);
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
        // fields that are left out get their default value
        let defaults: Vec<(String, Expr)> =
            names.iter().filter_map(|n| self.notes.get(&(name.to_string(), n.clone())).and_then(|x| x.default.clone()).map(|e| (n.clone(), e))).collect();
        let mut full;
        let mut given = args;
        if !defaults.is_empty() && args.len() < names.len() {
            let positional = args.iter().take_while(|a| a.name.is_none()).count();
            full = args.to_vec();
            for (i, n) in names.iter().enumerate().skip(positional) {
                if args.iter().any(|a| a.name.as_ref() == Some(n)) {
                    continue;
                }
                let Some((_, e)) = defaults.iter().find(|d| d.0 == *n) else {
                    return err(line, col, format!("'{name}' needs a value for '{n}' (value {} of {})", i + 1, names.len()));
                };
                full.push(Arg { name: Some(n.clone()), value: e.clone() });
            }
            given = &full[..];
        }
        for a in args {
            if let Some(n) = &a.name {
                crate::index::named_field(&a.value, name, n);
            }
        }
        let ordered = self.order_args(&names, given, line, col, &format!("'{name}'"))?;
        let mut vals = Vec::new();
        for (x, (_, t)) in ordered.iter().zip(&fields) {
            vals.push(self.check_to(x, t)?);
        }
        Ok(mk(TK::StructNew(vals), ty, line))
    }

    /// `point.with(x: 3)`: a copy of a data class value with some fields changed.
    fn struct_with(&mut self, r: TExpr, args: &[Arg], line: u32, col: u32) -> Result<TExpr> {
        let ty = r.ty.clone();
        let AdtInfo::Struct { fields, .. } = self.adt_info(&ty)? else { unreachable!() };
        let old = self.new_var(ty.clone());
        let mut stmts = vec![TStmt::Let(old, Some(r))];
        let mut vals: Vec<Option<TExpr>> = fields.iter().map(|_| None).collect();
        for a in args {
            let i = a.name.as_ref().and_then(|n| fields.iter().position(|f| f.0 == *n));
            let Some(i) = i else {
                let names = fields.iter().map(|f| f.0.as_str()).collect::<Vec<_>>().join(", ");
                return err(a.value.line, a.value.col, match &a.name {
                    Some(n) => format!("{} has no field '{n}'; its fields are {names}", self.show(&ty)),
                    None => format!("name the fields to change, for example `with({}: ...)`", fields.first().map_or("name", |f| f.0.as_str())),
                });
            };
            if vals[i].is_some() {
                return err(a.value.line, a.value.col, format!("'{}' is given twice", fields[i].0));
            }
            if let (Some(n), Ty::Adt(owner, _)) = (&a.name, self.shallow(&ty)) {
                crate::index::named_field(&a.value, &owner, n);
            }
            let t = fields[i].1.clone();
            let v = self.check_to(&a.value, &t)?;
            let tmp = self.new_var(t.clone());
            stmts.push(TStmt::Let(tmp, Some(v)));
            vals[i] = Some(mk(TK::Var(tmp), t, line));
        }
        if args.is_empty() {
            return err(line, col, "say what to change, for example `with(name: \"x\")`");
        }
        let vals = vals.into_iter().enumerate().map(|(i, v)| v.unwrap_or_else(|| mk(TK::Field(bx(mk(TK::Var(old), ty.clone(), line)), i), fields[i].1.clone(), line))).collect();
        let new = mk(TK::StructNew(vals), ty.clone(), line);
        Ok(mk(TK::Block(stmts, bx(new)), ty, line))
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
            ExprKind::Ident(n) if n == "self" && self.lookup_var("self").is_some() && self.current_class().is_some() => {
                // `this(...)`: delegate to another constructor of the same class
                let cur = self.st.env.get("Self").cloned().unwrap();
                let Some((decl, vars)) = self.pick_ctor_args(&cur, args, "this", e.line, e.col)? else {
                    return err(e.line, e.col, format!("no constructor takes {} argument(s)", args.len()));
                };
                let (id, ty) = self.lookup_var("self").unwrap();
                let this = mk(TK::Var(id), ty, e.line);
                let c = self.call_decl(decl, vars, Some(this), args, e, "this")?;
                self.after_call(c)
            }
            ExprKind::Ident(n) if n == "__throws_lambda" && args.len() == 1 => match &args[0].value.kind {
                ExprKind::Lambda { params, body } => self.check_throwing_lambda(params, body, hint, e.line, e.col),
                _ => err(e.line, e.col, "`throws` marks a lambda"),
            },
            ExprKind::Ident(n) if n == "__to_exception" && self.lookup_var(n).is_none() => self.check_to_exception(args, e.line, e.col),
            // the expected `Result<T, ...>` says what the lambda is to return
            ExprKind::Ident(n) if n == "attempt" && args.len() == 1 && matches!(hint.map(|h| self.shallow(h)), Some(Ty::Adt(r, _)) if r == "Result") && self.lookup_var(n).is_none() => {
                let Some(Ty::Adt(_, a)) = hint.map(|h| self.shallow(h)) else { unreachable!() };
                let want = Ty::Fn(vec![], Box::new(Ty::Adt("__Throws".into(), vec![a[0].clone()])));
                let f = self.check_expr(&args[0].value, Some(&want))?;
                self.serde_call("attempt", vec![f], e.line)
            }
            ExprKind::Ident(n) if n == "__try" => self.check_try_expr(&args[0].value, e, hint),
            ExprKind::Ident(n) if n == "__yield" => self.check_yield(&args[0].value, e),
            ExprKind::Ident(n) if n == "__map_lit" => self.check_map_lit(args, e, hint),
            ExprKind::Ident(n) if n == "__not_null" && args.len() == 1 => self.check_not_null(args, e),
            ExprKind::Ident(n) if n == "assert" && args.len() == 1 && args[0].name.is_none() && self.lookup_var(n).is_none() && !self.globals.contains_key(n) => {
                let block = assert_block(&args[0].value, e.line, e.col);
                self.check_expr(&block, Some(&Ty::Void))
            }
            ExprKind::Ident(n) if n == "__coalesce" && args.len() == 2 => self.check_coalesce(args, e, hint),
            ExprKind::Ident(name) => {
                if let Some((id, ty)) = self.lookup_var(name) {
                    let f = self.var_expr(id, ty, callee.line);
                    return self.call_value(f, args, e);
                }
                // inside a class, its own methods come before globals (a user global named `ws`
                // must not hide `ws(...)` called from a method of the std `Server`)
                if let Some(me) = self.implicit_method(name, callee, args, e) {
                    return me;
                }
                // a bare `name(...)` naming a field of the class that holds a function value
                if let Some(fe) = self.implicit_field(name, callee) {
                    let f = self.check_expr(&fe, None)?;
                    return self.call_value(f, args, e);
                }
                if let Some(&g) = self.globals.get(name) {
                    let f = mk(TK::Global(g), self.global_tys[g].clone(), callee.line);
                    return self.call_value(f, args, e);
                }
                if let Some(&xi) = self.externs.get(name) {
                    return self.call_extern(xi, args, e);
                }
                if let Some(ds) = self.fn_overloads.get(name).cloned() {
                    let cands = ds.into_iter().map(|d| (d, vec![])).collect();
                    let (decl, vars) = self.resolve_overload(cands, 0, args, name, e.line, e.col)?;
                    let c = self.call_decl(decl, vars, None, args, e, name)?;
                    return self.after_decl(decl, c, e);
                }
                if let Some(&decl) = self.free_fns.get(name) {
                    let c = self.call_decl(decl, vec![], None, args, e, name)?;
                    return self.after_decl(decl, c, e);
                }
                if let Some(d) = self.adts.get(name).cloned() {
                    return match d.kind {
                        AdtKind::Struct(_) => {
                            // `Mutex()` with no `new`: a struct with a constructor (`static new`)
                            // is built through it, except inside the struct's own impl, where
                            // `Name(fields...)` is the raw field literal the constructor uses
                            let own = matches!(self.st.env.get("Self"), Some(Ty::Adt(sn, _)) if sn == name);
                            if !own {
                                let te = TypeExpr { kind: TyKind::Named(name.clone(), vec![]), line: callee.line, col: callee.col };
                                if let Ok(t) = self.resolve_ty(&te) {
                                    if let Some((decl, _)) = self.find_method(&t, "new") {
                                        if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") {
                                            return self.check_new_obj(&te, args, e, hint);
                                        }
                                    }
                                }
                            }
                            self.make_struct(name, args, hint, e.line, e.col)
                        }
                        AdtKind::Class(_) => self.make_class(name, args, hint, e.line, e.col),
                        AdtKind::Interface(_) => err(callee.line, callee.col, format!("'{name}' is an interface and cannot be instantiated")),
                        AdtKind::Enum(_) => err(callee.line, callee.col, format!("'{name}' is an enum; write one of its values, `{name}.Value(...)`")),
                    };
                }
                if let Some((en, vi)) = self.bare_variant(name, e.line) {
                    crate::index::member((callee.line, callee.col), &en, name);
                    return self.make_variant(&en, vi, Some(args), hint, e.line, e.col);
                }
                if let Some(r) = self.check_asm_call(name, args, e.line, e.col)? {
                    return Ok(r);
                }
                if let Some(r) = self.check_reflect_call(name, args, e.line, e.col, hint)? {
                    return Ok(r);
                }
                if let Some(r) = self.check_serde_call(name, args, e.line, e.col, hint)? {
                    return Ok(r);
                }
                if let Some(r) = self.check_builtin_call(name, args, e.line, e.col, hint)? {
                    return Ok(r);
                }
                if let Some(new) = crate::explain::renamed(name) {
                    if diag::note_old_call(diag::OldCall { line: callee.line, col: callee.col, how: diag::Old::Renamed(new) }) {
                        let callee = Expr { kind: ExprKind::Ident(new.into()), line: callee.line, col: callee.col };
                        return self.check_call(&callee, args, e, hint);
                    }
                    return err(callee.line, callee.col, format!("undefined function '{name}'; since 1.0 it is called '{new}' (`firefly upgrade` converts old code)"));
                }
                if let Some(m) = self.which_variant(name) {
                    return err(callee.line, callee.col, m);
                }
                err(callee.line, callee.col, format!("undefined function '{name}'{}", self.hint_called(name)))
            }
            ExprKind::Super => self.call_super(None, args, e),
            ExprKind::Path(p) if p.len() == 2 => {
                let ty = self.resolve_head(&p[0], callee.line, callee.col)?;
                if let Ty::Adt(n, _) = &ty {
                    if let Some(vi) = self.variant_index(n, &p[1]) {
                        crate::index::member_after((callee.line, callee.col), n, &p[1]);
                        return self.make_variant(&n.clone(), vi, Some(args), hint, e.line, e.col);
                    }
                }
                if p[1] == "from_json" && args.len() == 1 && self.own_from_json(&ty).is_some() {
                    // the class reads a Json; text is parsed first
                    let v = self.check_expr(&args[0].value, None)?;
                    return self.serde_from_json(&ty, v, e.line, e.col);
                }
                let found = match self.pick_static(&ty, &p[1], args, e.line, e.col)? {
                    Some(x) => Some(x),
                    None => self.find_method(&ty, &p[1]),
                };
                if let Some((decl, vars)) = found {
                    self.check_decl_access(decl, &p[1], e.line, e.col)?;
                    let c = self.call_decl(decl, vars, None, args, e, &p[1])?;
                    return self.after_decl(decl, c, e);
                }
                if p[1] == "from_json" && args.len() == 1 {
                    // derived: `T::from_json(json_or_text) -> Result<T, string>`
                    let v = self.check_expr(&args[0].value, None)?;
                    return self.serde_from_json(&ty, v, e.line, e.col);
                }
                if let Some(new) = crate::explain::renamed_method(&self.show(&ty), &p[1]) {
                    if diag::note_old_call(diag::OldCall { line: e.line, col: e.col, how: diag::Old::Renamed(new) }) {
                        let callee = Expr { kind: ExprKind::Path(vec![p[0].clone(), new.into()]), line: callee.line, col: callee.col };
                        return self.check_call(&callee, args, e, hint);
                    }
                }
                err(callee.line, callee.col, format!("type '{}' has no function or variant '{}'", self.show(&ty), p[1]))
            }
            _ => {
                let f = self.check_expr(callee, None)?;
                self.call_value(f, args, e)
            }
        }
    }

    /// A call of a function value; a throwing one propagates its exception where it can.
    pub fn call_value(&mut self, f: TExpr, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let c = self.call_value_raw(f, args, e)?;
        self.after_call_mode(c, true)
    }

    fn call_value_raw(&mut self, f: TExpr, args: &[Arg], e: &Expr) -> Result<TExpr> {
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

    /// Apply default values and collect variadic arguments, so the call has one argument per parameter.
    fn fill_defaults(&mut self, params: &[ParamItem], args: &[Arg], e: &Expr) -> Result<Vec<Arg>> {
        let mut out: Vec<Arg> = args.to_vec();
        if let Some(last) = params.last() {
            if last.variadic {
                let fixed = params.len() - 1;
                let positional = out.iter().take_while(|a| a.name.is_none()).count();
                if positional > fixed {
                    let rest: Vec<Expr> = out.drain(fixed..positional).map(|a| a.value).collect();
                    let lit = Expr { kind: ExprKind::ArrayLit(rest), line: e.line, col: e.col };
                    out.insert(fixed, Arg { name: None, value: lit });
                } else if positional == fixed && !out.iter().any(|a| a.name.as_deref() == Some(last.name.as_str())) {
                    let lit = Expr { kind: ExprKind::ArrayLit(vec![]), line: e.line, col: e.col };
                    out.push(Arg { name: if out.iter().any(|a| a.name.is_some()) { Some(last.name.clone()) } else { None }, value: lit });
                }
            }
        }
        if out.len() < params.len() {
            let positional = out.iter().take_while(|a| a.name.is_none()).count();
            for (i, p) in params.iter().enumerate() {
                let given = i < positional || out.iter().any(|a| a.name.as_deref() == Some(p.name.as_str()));
                if !given {
                    if let Some(d) = &p.default {
                        out.push(Arg { name: Some(p.name.clone()), value: d.clone() });
                    }
                }
            }
            // a positional run followed by named defaults is fine; order_args puts them in place
        }
        Ok(out)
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
        crate::index::call(e, name, self.decl_at(decl));
        for a in args {
            if let Some(n) = &a.name {
                if let Some(p) = self.fns[decl].item.params.iter().find(|p| p.name == *n) {
                    crate::index::named_arg(&a.value, n, (p.line, p.col));
                }
            }
        }
        // the expected type can say what the arguments (lambdas, above all) are about:
        // `Queue<Job> q = Queue.ordered((a, b) -> a.urgent)`
        if let Some((_, want)) = self.call_hint.take().filter(|(at, _)| *at == e as *const Expr as usize) {
            let got = self.is_throws_ty(&ret).unwrap_or_else(|| ret.clone());
            if let (Ty::Adt(a, _), Ty::Adt(b, _)) = (self.shallow(&got), self.shallow(&want)) {
                if a == b && super::zonk::has_var(&got) {
                    self.try_unify(&got, &want);
                }
            }
        }
        let pnames: Vec<String> = self.fns[decl].item.params.iter().map(|p| p.name.clone()).collect();
        let skip = recv.is_some() as usize;
        let mut xs = Vec::new();
        if let Some(r) = recv {
            xs.push(self.coerce(r, &ptys[0], e.line, e.col)?);
        }
        let params = self.fns[decl].item.params.clone();
        let adjusted = self.fill_defaults(&params[skip..], args, e)?;
        let args: &[Arg] = &adjusted;
        let ordered = self.order_args(&pnames[skip..], args, e.line, e.col, &format!("'{name}'"))?;
        for (x, p) in ordered.iter().zip(&ptys[skip..]) {
            xs.push(self.check_to(x, p)?);
        }
        Ok(mk(TK::Call(FnRef::Pending(decl, targs), xs), ret, e.line))
    }

    /// Where a function or method is declared.
    pub fn decl_at(&self, decl: usize) -> crate::index::Pos {
        (self.fns[decl].item.line, self.fns[decl].item.col)
    }

    /// Inside a class method, a bare field name means `self.name`.
    pub fn implicit_field(&mut self, name: &str, at: &Expr) -> Option<Expr> {
        match self.current_class() {
            Some(cls) => {
                self.field_owner(&cls, name)?;
            }
            // methods of a struct / data class / value class: bare field names too
            None => {
                let sn = self.struct_self()?;
                let d = self.adts.get(&sn)?.clone();
                let AdtKind::Struct(fields) = &d.kind else { return None };
                if !fields.iter().any(|(f, _)| f == name) {
                    return None;
                }
            }
        }
        self.lookup_var("self")?;
        let selfe = Expr { kind: ExprKind::Ident("self".into()), line: at.line, col: at.col };
        Some(Expr { kind: ExprKind::Field(Box::new(selfe), name.to_string()), line: at.line, col: at.col })
    }

    /// Inside a class method, a bare `name(...)` may be a call of one of the class's own methods.
    /// The struct (data class / value class) whose impl is being checked, if any.
    fn struct_self(&self) -> Option<String> {
        match self.st.env.get("Self").map(|t| self.shallow(t)) {
            Some(Ty::Adt(n, _)) if self.is_struct_like(&n) => Some(n),
            _ => None,
        }
    }

    fn implicit_method(&mut self, name: &str, callee: &Expr, args: &[Arg], e: &Expr) -> Option<Result<TExpr>> {
        let cur = self.st.env.get("Self").cloned()?;
        let Ty::Adt(own, _) = self.shallow(&cur) else { return None };
        let (decl, _) = self.find_method(&cur, name)?;
        let is_static = self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self");
        if !is_static && self.current_class().is_none() && self.struct_self().is_none() {
            return None;
        }
        // a method that cannot take these arguments does not hide a free function of the
        // same name (`wrap(v)` inside a class that inherits a `wrap()` method)
        let free = self.fn_overloads.contains_key(name) || self.free_fns.contains_key(name) || self.is_builtin_name(name);
        if is_static && (free || matches!(name, "from_json" | "to_json")) {
            return None;
        }
        if free {
            let n = args.len() + 1;
            let mut decls: Vec<usize> = if self.method_variants.contains_key(name) {
                self.method_cands(&cur, name).into_iter().map(|c| c.0).collect()
            } else {
                vec![]
            };
            decls.push(decl);
            let fits = decls.iter().any(|&d| {
                let ps = &self.fns[d].item.params;
                let required = ps.iter().filter(|p| p.default.is_none()).count();
                n >= required && (n <= ps.len() || ps.iter().any(|p| p.variadic))
            });
            if !fits {
                return None;
            }
        }
        if !is_static {
            self.lookup_var("self")?;
        }
        let of = if is_static { own } else { "self".into() };
        let selfe = Expr { kind: ExprKind::Ident(of), line: callee.line, col: callee.col };
        Some(self.check_method_call(&selfe, name, args, e))
    }

    pub fn check_decl_access(&mut self, decl: usize, name: &str, line: u32, col: u32) -> Result<()> {
        let vis = self.fns[decl].item.mods.vis;
        if vis == Vis::Public {
            return Ok(());
        }
        let owner = self.decl_owner(decl).unwrap_or_default();
        self.check_access(vis, &owner, &format!("method '{name}'"), line, col)
    }

    /// `super(...)` (constructor, `method == None`) or `super.method(...)`: a non-virtual call to the parent.
    fn call_super(&mut self, method: Option<&str>, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let Some(cur) = self.st.env.get("Self").cloned() else {
            return err(e.line, e.col, "`super` can only be used inside a class");
        };
        let Some(parent) = self.parent_ty(&cur) else {
            return err(e.line, e.col, "this class has no parent class, so `super` cannot be used");
        };
        let name = method.unwrap_or("__init");
        let found = match method {
            Some(m) => match self.pick_method(&parent, m, args, e.line, e.col)? {
                Some(x) => Some(x),
                None => self.find_method(&parent, name),
            },
            None => self.pick_ctor_args(&parent, args, "super", e.line, e.col)?,
        };
        let Some((decl, vars)) = found else {
            return err(e.line, e.col, format!("the parent class has no method '{}'", name));
        };
        if self.fns[decl].item.body.is_none() {
            return err(e.line, e.col, format!("'{name}' is abstract and cannot be called with `super`"));
        }
        self.check_decl_access(decl, name, e.line, e.col)?;
        let Some((id, ty)) = self.lookup_var("self") else {
            return err(e.line, e.col, "`super` can only be used in an instance method");
        };
        let this = mk(TK::Var(id), ty, e.line);
        let c = self.call_decl(decl, vars, Some(this), args, e, method.unwrap_or("super"))?;
        self.after_call(c)
    }

    fn check_method_call(&mut self, recv: &Expr, name: &str, args: &[Arg], e: &Expr) -> Result<TExpr> {
        if matches!(recv.kind, ExprKind::Super) {
            return self.call_super(Some(name), args, e);
        }
        // `q.to(km)` / `q.show(km/hour)` on quantities with units
        if (name == "to" || name == "show") && args.len() == 1 && args[0].name.is_none() {
            if let Some(r) = self.check_unit_to(recv, &args[0].value, name == "show", e.line, e.col)? {
                return Ok(r);
            }
        }
        // `Box<int>.method(args)`: a static method of that instantiation
        if let ExprKind::TypeName(te) = &recv.kind {
            let t = self.resolve_ty(te)?;
            let found = self.find_method(&t, name);
            return match found {
                Some((decl, vars)) if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") => {
                    let c = self.call_decl(decl, vars, None, args, e, name)?;
                    self.after_call(c)
                }
                _ => err(e.line, e.col, format!("type '{}' has no static method '{name}'", self.show(&t))),
            };
        }
        // `ClassName.method(args)` calls a static method
        if let ExprKind::Ident(c) = &recv.kind {
            if self.names_type(c, recv) {
                let callee = Expr { kind: ExprKind::Path(vec![c.clone(), name.to_string()]), line: recv.line, col: recv.col };
                return self.check_call(&callee, args, e, None);
            }
        }
        // `x?.m()`: safe call when `x` is nullable, else `?` on an Option / Result
        if let ExprKind::Try(inner) = &recv.kind {
            let scalar_ok = std::mem::take(&mut self.null_scalar_ok);
            let discard = std::mem::take(&mut self.null_discard);
            let x = self.check_maybe_null(inner)?;
            if self.nullable_inner(&x.ty).is_some() {
                self.null_scalar_ok = scalar_ok;
                if discard {
                    // a statement: run the call when non-null, nothing otherwise
                    let line = e.line;
                    let inner_t = x.ty.clone();
                    let tmp = self.new_var(inner_t.clone());
                    let nn = self.unwrap(mk(TK::Var(tmp), inner_t.clone(), line));
                    let call = self.method_on(nn, recv, name, args, e)?;
                    let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), inner_t, line)]), Ty::Bool, line);
                    let run = mk(TK::Block(vec![TStmt::Expr(call)], bx(mk(TK::Unit, Ty::Void, line))), Ty::Void, line);
                    let body = mk(TK::If(bx(isnull), bx(mk(TK::Unit, Ty::Void, line)), bx(run)), Ty::Void, line);
                    return Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(x))], bx(body)), Ty::Void, line));
                }
                return self.safe_nav(x, e, |s, nn| s.method_on(nn, recv, name, args, e));
            }
            let r = self.try_on(x, recv)?;
            return self.method_on(r, recv, name, args, e);
        }
        let r = self.check_expr(recv, None)?;
        self.method_on(r, recv, name, args, e)
    }

    /// `r.name(args)` on an already-checked receiver.
    fn method_on(&mut self, r: TExpr, recv: &Expr, name: &str, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let rt = self.shallow(&r.ty);
        if matches!(rt, Ty::Nullable(_)) {
            return self.null_use_err(&rt, &format!("cannot call '.{name}()'"), recv.line, recv.col);
        }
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
        let found = match self.pick_method(&rt, name, args, e.line, e.col)? {
            Some(x) => Some(x),
            None => self.find_method(&rt, name),
        };
        if let Some((decl, vars)) = found {
            if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") {
                return err(
                    e.line,
                    e.col,
                    format!("'{name}' is static; call it as `{}.{name}(...)`", self.show(&rt)),
                );
            }
            self.check_decl_access(decl, name, e.line, e.col)?;
            let call = self.call_decl(decl, vars, Some(r), args, e, name)?;
            let call = self.maybe_virtual(decl, call);
            return self.after_decl(decl, call, e);
        }
        // a default method of an interface the data class implements
        if let Some(b) = self.box_ty(&rt) {
            if self.find_method(&b, name).is_some() {
                let o = self.box_value(r, e.line)?;
                return self.method_on(o, recv, name, args, e);
            }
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
            if self.is_struct_like(n) {
                if let AdtInfo::Struct { fields, .. } = self.adt_info(&rt)? {
                    if let Some(i) = fields.iter().position(|f| f.0 == name) {
                        let fty = fields[i].1.clone();
                        let f = mk(TK::Field(bx(r), i), fty, e.line);
                        return self.call_value(f, args, e);
                    }
                }
            }
        }
        if name == "to_map" && args.is_empty() {
            return self.reflect_to_map(r, e.line, e.col);
        }
        if name == "with" && matches!(&rt, Ty::Adt(n, _) if self.is_struct_like(n) && !self.is_class(n)) {
            return self.struct_with(r, args, e.line, e.col);
        }
        if name == "to_json" && args.is_empty() {
            return self.serde_to_json(r, e.line, e.col);
        }
        {
            let h = self.hint_method(&rt, name);
            // before 1.0: `xs.at(i)` and `map.get_or_throw(k)`
            if diag::converting() && args.len() == 1 && ["at", "get_or_throw"].contains(&name) && matches!(rt, Ty::List(_) | Ty::Array(_) | Ty::Map(..)) {
                diag::note_old_call(diag::OldCall { line: e.line, col: e.col, how: diag::Old::Index });
                let index = Expr { kind: ExprKind::Index(Box::new(recv.clone()), Box::new(args[0].value.clone())), line: e.line, col: e.col };
                return self.check_expr(&index, None);
            }
            if let Some(new) = crate::explain::renamed_method(&self.show(&rt), name) {
                if diag::note_old_call(diag::OldCall { line: e.line, col: e.col, how: diag::Old::Renamed(new) }) {
                    return self.method_on(r, recv, new, args, e);
                }
                return err(e.line, e.col, format!("type '{}' has no method '{name}'; since 1.0 it is called '{new}' (`firefly upgrade` converts old code)", self.show(&rt)));
            }
            err(e.line, e.col, format!("type '{}' has no method '{name}'{h}", self.show(&rt)))
        }
    }

    // ------------------------------------------------------ fields, index

    fn check_field(&mut self, obj: &Expr, name: &str, e: &Expr) -> Result<TExpr> {
        self.note_static(obj, name, e);
        if let ExprKind::TypeName(te) = &obj.kind {
            return match self.static_via_type(te, name, e.line, e.col)? {
                Some((g, t)) => Ok(mk(TK::Global(g), t, e.line)),
                None => err(e.line, e.col, format!("no static field '{name}' here")),
            };
        }
        if let Some(m) = self.static_via_class(obj, name) {
            let id = Expr { kind: ExprKind::Ident(m), line: e.line, col: e.col };
            return self.check_expr(&id, None);
        }
        // `Color.Red`, `int.MAX`, `Shape.area` (a method as a value)
        if let ExprKind::Ident(c) = &obj.kind {
            if self.names_type(c, obj) {
                return self.check_path(&[c.clone(), name.to_string()], e, None);
            }
        }
        if let ExprKind::Try(inner) = &obj.kind {
            let scalar_ok = std::mem::take(&mut self.null_scalar_ok);
            let x = self.check_maybe_null(inner)?;
            if self.nullable_inner(&x.ty).is_some() {
                self.null_scalar_ok = scalar_ok;
                return self.safe_nav(x, e, |s, nn| s.field_on(nn, obj, name, e));
            }
            let o = self.try_on(x, obj)?;
            return self.field_on(o, obj, name, e);
        }
        let o = self.check_expr(obj, None)?;
        self.field_on(o, obj, name, e)
    }

    /// Is this name, in front of a dot, a type (and not a variable or field)?
    fn names_type(&mut self, c: &str, at: &Expr) -> bool {
        let known = self.adts.contains_key(c) || self.is_class(c) || self.st.env.contains_key(c) && c != "self" || Sk::from_name(c).is_some() || matches!(c, "int" | "float" | "string" | "bool" | "char" | "f32" | "f64" | "i64");
        known && self.lookup_var(c).is_none() && self.implicit_field(c, at).is_none()
    }

    /// For the editor: `Class.name` is a static field.
    pub fn note_static(&mut self, obj: &Expr, name: &str, e: &Expr) {
        let c = match &obj.kind {
            ExprKind::Ident(c) if self.is_class(c) && self.lookup_var(c).is_none() => c.clone(),
            ExprKind::TypeName(crate::ast::TypeExpr { kind: TyKind::Named(c, _), .. }) => c.clone(),
            _ => return,
        };
        if self.static_mangled(&c, name).is_some() {
            crate::index::member((e.line, e.col), &c, name);
        }
    }

    /// `o.name` on an already-checked object.
    fn field_on(&mut self, o: TExpr, obj: &Expr, name: &str, e: &Expr) -> Result<TExpr> {
        let t = self.shallow(&o.ty);
        match &t {
            Ty::Nullable(_) => self.null_use_err(&t, &format!("cannot read field '{name}'"), obj.line, obj.col),
            Ty::Adt(n, _) if self.is_struct_like(n) => {
                crate::index::member((e.line, e.col), n, name);
                let AdtInfo::Struct { fields, .. } = self.adt_info(&t)? else { unreachable!() };
                if name == "__vt" {
                    return err(e.line, e.col, format!("type '{n}' has no field '{name}'{}", self.hint_field(&t, name)));
                }
                if let Some((vis, owner)) = self.field_owner(n, name) {
                    self.check_access(vis, &owner, &format!("field '{name}'"), e.line, e.col)?;
                }
                match fields.iter().position(|f| f.0 == name) {
                    Some(i) => Ok(mk(TK::Field(bx(o), i), fields[i].1.clone(), e.line)),
                    None => err(e.line, e.col, format!("type '{n}' has no field '{name}'{}", self.hint_field(&t, name))),
                }
            }
            Ty::Adt(n, _) if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Enum(_))) => self.common_field(o, n, name, e),
            Ty::Tuple(ts) => match name.parse::<usize>() {
                Ok(i) if i < ts.len() => Ok(mk(TK::Field(bx(o), i), ts[i].clone(), e.line)),
                _ => err(e.line, e.col, format!("tuple {} has no element '{name}'", self.show(&t))),
            },
            Ty::Var(_) => err(obj.line, obj.col, format!("the type of this value is not known yet, so '.{name}' cannot be resolved")),
            _ => err(e.line, e.col, format!("type '{}' has no field '{name}'", self.show(&t))),
        }
    }

    /// `node.line` on an enum: a field that all its values have, under one name and with one type.
    fn common_field(&mut self, o: TExpr, en: &str, name: &str, e: &Expr) -> Result<TExpr> {
        let shown = self.show(&o.ty);
        let AdtInfo::Enum { variants, .. } = self.adt_info(&o.ty)? else { unreachable!() };
        let at: Vec<Option<usize>> = (0..variants.len()).map(|vi| self.field_names(en, vi).iter().position(|n| n == name)).collect();
        let Some(first) = at.iter().position(|x| x.is_some()) else {
            return err(e.line, e.col, format!("type '{shown}' has no field '{name}'"));
        };
        if let Some(without) = at.iter().position(|x| x.is_none()) {
            return err(e.line, e.col, format!("not every '{shown}' has a '{name}': '{}' has none; use `match`", variants[without].0));
        }
        crate::index::member((e.line, e.col), &format!("{en}.{}", variants[first].0), name);
        let ty = variants[first].1[at[first].unwrap()].clone();
        let mut arms = Vec::new();
        for ((vname, tys), k) in variants.iter().zip(at) {
            let k = k.unwrap();
            if self.deep(&tys[k]) != self.deep(&ty) {
                let (a, b) = (self.show(&ty), self.show(&tys[k]));
                return err(e.line, e.col, format!("'{name}' is {a} in '{}' and {b} in '{vname}'; use `match`", variants[first].0));
            }
            let v = self.new_var(ty.clone());
            let fields = tys.iter().enumerate().map(|(i, t)| TPatN { pat: if i == k { TPat::Bind(v) } else { TPat::Wild }, ty: t.clone() }).collect();
            arms.push(TArm { pat: TPatN { pat: TPat::Variant { idx: arms.len(), fields }, ty: o.ty.clone() }, guard: None, body: mk(TK::Var(v), ty.clone(), e.line) });
        }
        Ok(mk(TK::Match { scrut: bx(o), arms }, ty, e.line))
    }

    fn check_index(&mut self, a: &Expr, i: &Expr, e: &Expr) -> Result<TExpr> {
        let base = self.check_expr(a, None)?;
        let t = self.shallow(&base.ty);
        if matches!(t, Ty::Nullable(_)) {
            return self.null_use_err(&t, "cannot index", a.line, a.col);
        }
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
            Ty::Adt(..) => {
                // `x[i]` calls the type's `index(self, K)` method (`index_int` for int keys, if defined)
                let idx = self.check_expr(i, None)?;
                let bt = self.shallow(&base.ty);
                let int_key = self.shallow(&idx.ty) == Ty::Int && self.find_method(&bt, "index_int").is_some();
                self.operator_method(if int_key { "index_int" } else { "index" }, base, Some(idx), e.line, e.col)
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
            Ty::Adt(n, _) if self.is_class(n) => {
                let n = n.clone();
                self.make_class(&n, args, hint.or(Some(&t)), e.line, e.col)
            }
            Ty::Adt(n, _) if self.is_struct_like(n) => {
                let n = n.clone();
                // a static `new` function acts as the constructor of a struct
                if let Some((decl, vars)) = self.find_method(&t, "new") {
                    if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") {
                        let c = self.call_decl(decl, vars, None, args, e, "new")?;
                        return self.after_call(c);
                    }
                }
                self.make_struct(&n, args, hint.or(Some(&t)), e.line, e.col)
            }
            _ => err(ty.line, ty.col, format!("cannot create a value of type {} with `new`", self.show(&t))),
        }
    }

    fn check_yield(&mut self, x: &Expr, e: &Expr) -> Result<TExpr> {
        if !self.ctx().is_generator {
            return err(e.line, e.col, "`yield` can only be used in a function that returns an `Iterator<T>`");
        }
        if !self.ctx().tries.is_empty() {
            return err(e.line, e.col, "`yield` can't be used inside `try`, or after `using` or `defer`: get the value there, and yield it outside");
        }
        let (g, gt) = self.lookup_var("__g").expect("a generator's own variable");
        let Ty::Adt(_, targs) = self.shallow(&gt) else { unreachable!() };
        let v = self.check_to(x, &targs[0])?;
        Ok(mk(TK::Intr(Intr::Yield, vec![mk(TK::Var(g), gt, e.line), v]), Ty::Void, e.line))
    }

    /// `{"a": 1, "b": 2}`: a Map, or a Json object where Json is expected.
    fn check_map_lit(&mut self, args: &[Arg], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let line = e.line;
        let hs = hint.map(|h| self.shallow(h));
        if matches!(&hs, Some(Ty::Adt(n, _)) if n == "Json") {
            let pairs: Vec<Vec<Arg>> = args.chunks(2).map(|c| c.to_vec()).collect();
            return self.json_lit("object", "set", pairs, e);
        }
        let (kh, vh) = match hs {
            Some(Ty::Map(k, v)) => (Some(*k), Some(*v)),
            _ => (None, None),
        };
        if args.is_empty() && kh.is_none() {
            return err(e.line, e.col, "the type of an empty map is not known here: write it, for example `Map<string, int> m = {}`");
        }
        let side = |cx: &mut Self, first: usize, h: Option<Ty>| -> Result<(Ty, Vec<TExpr>)> {
            let xs: Vec<&Expr> = args.iter().skip(first).step_by(2).map(|a| &a.value).collect();
            let mut items = Vec::new();
            // values without an expected type take after the first one (`{"a": [], "b": [1]}`)
            let mut h = h.filter(|h| !matches!(cx.shallow(h), Ty::Var(_)));
            let given = h.is_some();
            for x in &xs {
                let it = cx.check_expr(x, h.as_ref())?;
                if !given && h.is_none() && !matches!(cx.shallow(&it.ty), Ty::Int | Ty::Never) {
                    h = Some(it.ty.clone());
                }
                items.push(it);
            }
            let t = match h {
                Some(h) => h,
                None => items.first().map(|i| i.ty.clone()).unwrap_or_else(|| cx.fresh()),
            };
            for (it, x) in items.iter_mut().zip(xs) {
                let found = cx.shallow(&it.ty);
                if cx.coerce_in_place(it, &t, x.line, x.col).is_err() {
                    let what = if first == 0 { "keys" } else { "values" };
                    return err(x.line, x.col, format!("the {what} of this map have different types ({} and {}); for mixed values use `Json j = {{...}}`", cx.show(&t), cx.show(&found)));
                }
            }
            Ok((t, items))
        };
        let (kt, keys) = side(self, 0, kh)?;
        let (vt, vals) = side(self, 1, vh)?;
        let mt = Ty::Map(Box::new(kt), Box::new(vt));
        let tmp = self.new_var(mt.clone());
        let mut stmts = vec![TStmt::Let(tmp, Some(mk(TK::Intr(Intr::MapNew, vec![]), mt.clone(), line)))];
        for (k, v) in keys.into_iter().zip(vals) {
            let l = k.line;
            stmts.push(TStmt::Expr(mk(TK::Intr(Intr::Rt("firefly_map_set", false), vec![mk(TK::Var(tmp), mt.clone(), l), k, v]), Ty::Void, l)));
        }
        Ok(mk(TK::Block(stmts, bx(mk(TK::Var(tmp), mt.clone(), line))), mt, line))
    }

    /// `Json.object()` / `Json.array()` with `set(k, v)` / `push(v)` called for every part.
    fn json_lit(&mut self, new: &str, add: &str, parts: Vec<Vec<Arg>>, e: &Expr) -> Result<TExpr> {
        let mke = |kind| Expr { kind, line: e.line, col: e.col };
        let class = mke(ExprKind::Ident("Json".into()));
        let made = self.check_expr(&mke(ExprKind::MethodCall { recv: Box::new(class), name: new.into(), args: vec![] }), None)?;
        let ty = made.ty.clone();
        self.push_scope();
        let r = (|| -> Result<TExpr> {
            let id = self.declare("__json", ty.clone(), e.line, e.col)?;
            let mut stmts = vec![TStmt::Let(id, Some(made))];
            for mut args in parts {
                if let Some(a) = args.last_mut().filter(|a| matches!(&a.value.kind, ExprKind::Ident(n) if n == "null")) {
                    a.value.kind = ExprKind::Path(vec!["Json".into(), "JNull".into()]);
                }
                let at = args[0].value.clone();
                let recv = Expr { kind: ExprKind::Ident("__json".into()), line: at.line, col: at.col };
                let call = Expr { kind: ExprKind::MethodCall { recv: Box::new(recv), name: add.into(), args }, line: at.line, col: at.col };
                stmts.push(TStmt::Expr(self.check_expr_w(&call, &Want::Discard)?));
            }
            Ok(mk(TK::Block(stmts, bx(mk(TK::Var(id), ty.clone(), e.line))), ty.clone(), e.line))
        })();
        self.pop_scope();
        r
    }

    fn check_array_lit(&mut self, xs: &[Expr], e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        let line = e.line;
        let hs = hint.map(|h| self.shallow(h));
        if matches!(&hs, Some(Ty::Adt(n, _)) if n == "Json") {
            return self.json_lit("array", "push", xs.iter().map(|x| vec![Arg { name: None, value: x.clone() }]).collect(), e);
        }
        // `[1, 2, 3]` with no expected type is a List (the one everyday sequence type); an
        // array (`int[]`, fixed size, compact) is made when the context asks for one
        let (is_list, elem_hint) = match hs {
            Some(Ty::List(t)) => (true, Some(*t)),
            Some(Ty::Array(t)) => (false, Some(*t)),
            None | Some(Ty::Var(_)) => (true, None),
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

    fn check_unary(&mut self, op: UnOp, x: &Expr, e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        match op {
            UnOp::Not => {
                let v = self.check_to(x, &Ty::Bool)?;
                Ok(mk(TK::Not(bx(v)), Ty::Bool, e.line))
            }
            UnOp::BitNot => {
                let v = self.check_expr(x, hint.filter(|h| matches!(self.shallow(h), Ty::Sized(_))))?;
                let t = self.shallow(&v.ty);
                if !(t == Ty::Int || matches!(t, Ty::Sized(_))) {
                    return err(e.line, e.col, format!("`~` needs an integer, found {}", self.show(&t)));
                }
                Ok(mk(TK::Bin(BinOp::BitXor, bx(v), bx(mk(TK::Int(-1), t.clone(), e.line))), t, e.line))
            }
            UnOp::Neg => {
                // a literal takes its type with its sign: `i8 least = -128`
                if let ExprKind::Int(v) = x.kind {
                    let n = mk(TK::Int(v), Ty::Int, e.line);
                    return Ok(if v == i64::MIN { n } else { mk(TK::Neg(bx(n)), Ty::Int, e.line) });
                }
                let nh = hint.filter(|h| self.shallow(h).is_numeric());
                let v = self.check_expr(x, nh)?;
                let t = self.shallow(&v.ty);
                match &t {
                    Ty::Int | Ty::Float | Ty::F32 | Ty::Unit(_) => Ok(mk(TK::Neg(bx(v)), t, e.line)),
                    Ty::Sized(k) if k.signed() => Ok(mk(TK::Neg(bx(v)), t, e.line)),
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
        if let Some(t) = self.check_null_compare(op, a, b, e)? {
            return Ok(t);
        }
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.check_to(a, &Ty::Bool)?;
                // `p != null && p.alive`, `p == null || p.dead`: narrowed on the right
                let (yes, no) = self.null_facts(a);
                let facts = if op == BinOp::And { yes } else { no };
                let r = self.with_narrowed(&facts, |s| s.check_to(b, &Ty::Bool))?;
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

    pub fn operator_method(&mut self, name: &str, l: TExpr, r: Option<TExpr>, line: u32, col: u32) -> Result<TExpr> {
        let lt = self.shallow(&l.ty);
        let found = match &r {
            Some(r) => self.pick_operator(&lt, name, &r.ty)?,
            None => self.find_method(&lt, name),
        };
        let Some((decl, vars)) = found else {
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
                return err(line, col, "the types of this operator's operands are not known: write them, for example `(int a, int b) -> a + b`")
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
        let (blt, brt) = (lt.clone(), rt.clone());
        let bad = move |s: &Self| -> Result<TExpr> {
            for t in [&blt, &brt] {
                if matches!(s.shallow(t), Ty::Nullable(_)) {
                    return s.null_use_err(t, "this operator needs a value", line, col);
                }
            }
            err(line, col, format!("`{}` does not work on {} and {}", symbol(op), s.show(&blt), s.show(&brt)))
        };

        if matches!(op, AddW | SubW | MulW) {
            let whole = |t: &Ty| matches!(t, Ty::Int | Ty::Sized(_));
            if !whole(&lt) || !whole(&rt) {
                let sign = ["+", "-", "*"][op as usize - AddW as usize];
                return err(line, col, format!("`{sign}%` wraps whole numbers around; for {} and {} write `{sign}`", self.show(&lt), self.show(&rt)));
            }
        }

        // `[1, 2] + more`: a new list
        if let (Add, Ty::List(a), Ty::List(b)) = (op, &lt, &rt) {
            if self.try_unify(a, b) {
                return self.operator_method("concat", l, Some(r), line, col);
            }
        }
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

        // `2.0 * x` where x is number-like (Dual, Var, ...): lift the number
        if matches!(&rt, Ty::Adt(n, a) if a.is_empty() && self.free_fns.contains_key(&format!("__lift_{n}"))) && matches!(lt, Ty::Int | Ty::Float) {
            let dt = rt.clone();
            let l = self.coerce(l, &dt, line, col)?;
            return self.bin_typed(op, l, r, line, col);
        }
        // quantities with units: check dimensions
        if let Some(t) = self.unit_bin(op, &l, &r, line, col)? {
            let pow_n = match r.kind {
                TK::Int(n) => n,
                _ => 0,
            };
            let fix = |s: &mut Self, x: TExpr| -> TExpr {
                if s.shallow(&x.ty) == Ty::Int {
                    let ln = x.line;
                    mk(TK::IntToFloat(bx(x)), Ty::Float, ln)
                } else {
                    x
                }
            };
            let (l2, r2) = (fix(self, l), fix(self, r));
            return Ok(match op {
                Pow => mk(TK::Intr(Intr::Rt("firefly_pow", false), vec![l2, mk(TK::Float(pow_n as f64), Ty::Float, line)]), t, line),
                Rem => mk(TK::Intr(Intr::Rt("firefly_fmod", false), vec![l2, r2]), t, line),
                _ => mk(TK::Bin(op, bx(l2), bx(r2)), t, line),
            });
        }
        // literals adopt the other operand's sized/f32 type
        let (mut l, mut r) = (l, r);
        if matches!(lt, Ty::Sized(_) | Ty::F32) && matches!(rt, Ty::Int | Ty::Float) && Self::is_literal(&r) && !matches!(op, Shl | Shr) {
            r = self.lit_retype(r, &lt, line, col)?;
            rt = self.shallow(&r.ty);
        } else if matches!(rt, Ty::Sized(_) | Ty::F32) && matches!(lt, Ty::Int | Ty::Float) && Self::is_literal(&l) {
            l = self.lit_retype(l, &rt, line, col)?;
            lt = self.shallow(&l.ty);
        } else if matches!(lt, Ty::Sized(_)) && rt == Ty::Int && matches!(op, Shl | Shr) {
            // shift amounts may be plain ints; the shifted value keeps its type
            return Ok(mk(TK::Bin(op, bx(l), bx(r)), lt, line));
        }
        if lt == rt && matches!(lt, Ty::Char | Ty::Sized(_) | Ty::F32) {
            let ok = match &lt {
                Ty::Char => is_cmp,
                Ty::F32 => !matches!(op, BitAnd | BitOr | BitXor | Shl | Shr),
                _ => true,
            };
            if !ok {
                return bad(self);
            }
            if matches!(lt, Ty::Sized(_)) && op == Pow {
                return err(line, col, format!("`**` is not available for {}; convert to int first with `as`", self.show(&lt)));
            }
            let t = if is_cmp { Ty::Bool } else { lt.clone() };
            return Ok(mk(TK::Bin(op, bx(l), bx(r)), t, line));
        }
        if lt.is_numeric() && rt.is_numeric() && lt != rt && (!lt.is_num() || !rt.is_num()) {
            return err(
                line,
                col,
                format!("cannot mix {} and {} in one expression; convert one side with `as`", self.show(&lt), self.show(&rt)),
            );
        }
        match (&lt, &rt) {
            (a, b) if a.is_num() && b.is_num() && matches!(op, BitAnd | BitOr | BitXor | Shl | Shr) => {
                if *a != Ty::Int || *b != Ty::Int {
                    return err(line, col, "bitwise operators need int operands");
                }
                Ok(mk(TK::Bin(op, bx(l), bx(r)), Ty::Int, line))
            }
            (Ty::Bool, Ty::Bool) if matches!(op, BitAnd | BitOr | BitXor) => Ok(mk(TK::Bin(op, bx(l), bx(r)), Ty::Bool, line)),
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
            // `big == 5` with a `cmp(int)` method
            (Ty::Adt(..), Ty::Int | Ty::Float) if matches!(op, Eq | Ne) && self.operator_takes(&lt, "cmp", &rt)? => {
                let c = self.operator_method("cmp", l, Some(r), line, col)?;
                Ok(mk(TK::Bin(op, bx(c), bx(mk(TK::Int(0), Ty::Int, line))), Ty::Bool, line))
            }
            _ if matches!(op, Eq | Ne) => {
                // `maybe == 3`; a class value and a value of its base class or interface
                let (mut l, mut r) = (l, r);
                let (ln, rn) = (self.nullable_inner(&lt).is_some(), self.nullable_inner(&rt).is_some());
                if ln && !rn {
                    r = self.coerce(r, &lt, line, col)?;
                } else if rn && !ln {
                    l = self.coerce(l, &rt, line, col)?;
                } else if self.is_subtype(&lt, &rt) || self.boxes_to(&lt, &rt) {
                    l = self.coerce(l, &rt, line, col)?;
                } else if self.is_subtype(&rt, &lt) || self.boxes_to(&rt, &lt) {
                    r = self.coerce(r, &lt, line, col)?;
                }
                if !self.try_unify(&l.ty, &r.ty) {
                    return err(line, col, format!("cannot compare {} with {}", self.show(&lt), self.show(&rt)));
                }
                Ok(mk(TK::Intr(Intr::EqOp(op == Ne), vec![l, r]), Ty::Bool, line))
            }
            // by the first elements; where these are the same, by the next ones
            (Ty::Tuple(a), Ty::Tuple(b)) if is_cmp && a.len() == b.len() && !a.is_empty() => {
                let (x, y) = (self.new_var(lt.clone()), self.new_var(rt.clone()));
                let part = |v: usize, t: &Ty, ts: &[Ty], i: usize| mk(TK::Field(bx(mk(TK::Var(v), t.clone(), line)), i), ts[i].clone(), line);
                let last = a.len() - 1;
                let mut all = self.bin_typed(op, part(x, &lt, a, last), part(y, &rt, b, last), line, col)?;
                let strict = if matches!(op, Lt | Le) { Lt } else { Gt };
                for i in (0..last).rev() {
                    let same = self.bin_typed(Eq, part(x, &lt, a, i), part(y, &rt, b, i), line, col)?;
                    let before = self.bin_typed(strict, part(x, &lt, a, i), part(y, &rt, b, i), line, col)?;
                    all = mk(TK::Or(bx(before), bx(mk(TK::And(bx(same), bx(all)), Ty::Bool, line))), Ty::Bool, line);
                }
                Ok(mk(TK::Block(vec![TStmt::Let(x, Some(l)), TStmt::Let(y, Some(r))], bx(all)), Ty::Bool, line))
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
        if let Some(Ty::Fn(ps, r)) = hint.map(|h| self.shallow(h)) {
            if ps.len() == params.len() && self.is_throws_ty(&r).is_some() {
                return self.check_throwing_lambda(params, body, hint, line, col);
            }
        }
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
            self.ctx().is_generator = params.first().is_some_and(|p| p.name == "__g");
            for (p, t) in params.iter().zip(&ptys) {
                pids.push(self.declare(&p.name, t.clone(), line, col)?);
            }
            match body {
                // `go_light(() -> hits.add(1))`: nobody wants the value, as in a statement
                LambdaBody::Expr(b)
                    if self.shallow(&ret) == Ty::Void
                        && !matches!(b.kind, ExprKind::Ident(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Char(_) | ExprKind::Interp(_) | ExprKind::Binary(..) | ExprKind::Field(..)) =>
                {
                    self.check_stmts(&[Stmt { kind: StmtKind::Expr((**b).clone()), line: b.line, col: b.col }])
                }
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
                    let n_errors = super::diag::count();
                    let ss = self.check_stmts(stmts)?;
                    if !returns_stmts(&ss) && super::diag::count() == n_errors && !self.try_unify(&ret, &Ty::Void) {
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
        super::diag::note_fn(self.funcs.len(), None, line, &ctx);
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
        let v = self.check_expr(x, None)?;
        self.try_on(v, e)
    }

    /// `v?` on an already-checked Option / Result.
    fn try_on(&mut self, v: TExpr, e: &Expr) -> Result<TExpr> {
        let line = e.line;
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

/// `assert(a == b)`: a block that works out both sides once and shows them when it fails.
fn assert_block(cond: &Expr, line: u32, col: u32) -> Expr {
    let ex = |kind| Expr { kind, line, col };
    let st = |kind| Stmt { kind, line, col };
    let id = |n: &str| ex(ExprKind::Ident(n.into()));
    let call = |f: &str, args: Vec<Expr>| ex(ExprKind::Call { callee: Box::new(id(f)), args: args.into_iter().map(|value| Arg { name: None, value }).collect() });
    let mut stmts = Vec::new();
    let mut parts = vec![InterpPart::Lit("assertion failed".into())];
    let mut test = cond.clone();
    // a literal has no type of its own yet (the 3 of `byte == 3`), and says what it is anyway
    fn literal(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Char(_) => true,
            ExprKind::ArrayLit(v) | ExprKind::TupleLit(v) => v.iter().all(literal),
            ExprKind::Ident(n) => n == "null" || n == "None",
            ExprKind::Unary(_, x) => literal(x),
            _ => false,
        }
    }
    let compares = matches!(&cond.kind, ExprKind::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ..));
    if let (true, ExprKind::Binary(op, a, b)) = (compares, &cond.kind) {
        let mut side = |e: &Expr, name: &str, label: &str| -> Expr {
            let shown = if literal(e) {
                e.clone()
            } else {
                let ty = TypeExpr { kind: TyKind::Infer, line, col };
                stmts.push(st(StmtKind::Decl { ty, name: name.into(), init: Some(e.clone()) }));
                id(name)
            };
            // these take their type from the other side, so there is nothing to print them by
            let text = match &e.kind {
                ExprKind::Ident(n) if literal(e) => Some(n.as_str()),
                ExprKind::ArrayLit(v) if v.is_empty() => Some("[]"),
                _ => None,
            };
            parts.push(InterpPart::Lit(format!("{label} = {}", text.unwrap_or_default())));
            if text.is_none() {
                parts.push(InterpPart::Expr(call("repr", vec![shown.clone()]), None));
            }
            shown
        };
        let l = side(a, "__left", ": left");
        let r = side(b, "__right", ", right");
        test = ex(ExprKind::Binary(*op, Box::new(l), Box::new(r)));
    }
    let fail = st(StmtKind::Expr(call("panic", vec![ex(ExprKind::Interp(parts))])));
    let not = ex(ExprKind::Unary(UnOp::Not, Box::new(test)));
    stmts.push(st(StmtKind::Expr(ex(ExprKind::If { cond: Box::new(not), then_b: vec![fail], else_b: None }))));
    let yes = ex(ExprKind::Bool(true));
    ex(ExprKind::If { cond: Box::new(yes), then_b: stmts, else_b: None })
}

/// How an operator is written.
pub fn symbol(op: BinOp) -> &'static str {
    use BinOp::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Div => "/",
        Rem => "%",
        Pow => "**",
        AddW => "+%",
        SubW => "-%",
        MulW => "*%",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
        Eq => "==",
        Ne => "!=",
        And => "&&",
        Or => "||",
        BitAnd => "&",
        BitOr => "|",
        BitXor => "^",
        Shl => "<<",
        Shr => ">>",
    }
}
