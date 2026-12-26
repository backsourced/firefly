//! Derived JSON conversion: `to_json(x)` / `x.to_json()` and `T::from_json(j)` / `from_json(j)`.
//!
//! For every concrete type that is converted the checker synthesises one encoder
//! `(T) -> Json` and one decoder `(__JsonDec, Json, string path) -> T` (cached per type, so
//! recursive types work). Containers call the generic helpers in `std/serde.ffx` with a
//! closure over the element's encoder/decoder. Decoders never fail early: the first error is
//! recorded (with its JSON path) in the `__JsonDec` state and a zero value is produced;
//! `__jd_finish` returns the value or throws a ParseError.

use super::expr::{bx, concat, mk};
use super::*;

fn json_ty() -> Ty {
    Ty::Adt("Json".into(), vec![])
}
fn dec_ty() -> Ty {
    Ty::Adt("__JsonDec".into(), vec![])
}
fn s(x: &str, line: u32) -> TExpr {
    mk(TK::Str(x.to_string()), Ty::Str, line)
}

impl Checker {
    /// A call of a prelude function by name (generic arguments inferred from `args`).
    pub fn serde_call(&mut self, name: &str, args: Vec<TExpr>, line: u32) -> Result<TExpr> {
        let Some(&decl) = self.free_fns.get(name) else {
            return err(line, 1, format!("internal: prelude function {name} is missing"));
        };
        let (targs, ps, r) = self.decl_sig(decl, vec![])?;
        for (a, p) in args.iter().zip(&ps) {
            if !self.unify(&a.ty, p) {
                return err(line, 1, format!("internal: {name} called with {} for {}", self.show(&a.ty), self.show(p)));
            }
        }
        let r = self.deep(&r);
        Ok(mk(TK::Call(FnRef::Pending(decl, targs), args), r, line))
    }

    /// A closure value calling the synthesised function `f` of type `fty`.
    fn serde_closure(&mut self, f: usize, fty: Ty, line: u32) -> TExpr {
        let w = self.fn_wrapper(f, &fty, line);
        mk(TK::MakeClosure { func: w, captures: vec![] }, fty, line)
    }

    /// Run `build` in a fresh function context with parameters of the given types and store
    /// the result as function `idx`.
    fn serde_func(
        &mut self,
        idx: usize,
        name: String,
        params: Vec<Ty>,
        ret: Ty,
        _line: u32,
        build: &mut dyn FnMut(&mut Self, &[usize]) -> Result<TExpr>,
    ) -> Result<()> {
        let saved = std::mem::replace(&mut self.st.ctxs, vec![FnCtx::new(ret.clone(), false)]);
        let ps: Vec<usize> = params.into_iter().map(|t| self.new_var(t)).collect();
        let r = build(self, &ps);
        let ctx = std::mem::replace(&mut self.st.ctxs, saved).pop().unwrap();
        let body = r?;
        let mut f = TFunc { name, params: ps, ret, body: vec![TStmt::Return(Some(body))], var_tys: ctx.var_tys };
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        Ok(())
    }

    fn serde_unsupported(&self, t: &Ty, line: u32, what: &str) -> Result<TExpr> {
        err(line, 1, format!("cannot {what} JSON: values of type {} have no JSON form", t.display()))
    }

    // ------------------------------------------------------------------ encoding

    /// The encoder function `(T) -> Json` for a concrete type.
    pub fn to_json_fn(&mut self, ty: &Ty, line: u32) -> Result<usize> {
        if let Some(&i) = self.serde_cache.get(&(ty.clone(), true)) {
            return Ok(i);
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.serde_cache.insert((ty.clone(), true), idx);
        let t = ty.clone();
        self.serde_func(idx, format!("to_json<{}>", ty.display()), vec![t.clone()], json_ty(), line, &mut |c, ps| {
            let v = mk(TK::Var(ps[0]), t.clone(), line);
            c.encode_value(v, line)
        })?;
        Ok(idx)
    }

    /// Encode `v` inline when cheap, else through its encoder function.
    fn encode(&mut self, v: TExpr, line: u32) -> Result<TExpr> {
        let t = self.deep(&v.ty);
        match t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::Str => self.encode_value(v, line),
            Ty::Adt(ref n, _) if n == "Json" => Ok(v),
            _ => {
                let f = self.to_json_fn(&t, line)?;
                Ok(mk(TK::Call(FnRef::Done(f), vec![v]), json_ty(), line))
            }
        }
    }

    fn encode_value(&mut self, v: TExpr, line: u32) -> Result<TExpr> {
        let t = self.deep(&v.ty);
        let elem_fn = |c: &mut Self, el: &Ty| -> Result<TExpr> {
            let f = c.to_json_fn(el, line)?;
            Ok(c.serde_closure(f, Ty::Fn(vec![el.clone()], Box::new(json_ty())), line))
        };
        match &t {
            Ty::Nullable(_) => {
                let tmp = self.new_var(t.clone());
                let var = || mk(TK::Var(tmp), t.clone(), line);
                let isnull = mk(TK::Intr(Intr::IsNull, vec![var()]), Ty::Bool, line);
                let null = self.serde_null(line)?;
                let x = self.unwrap(var());
                let j = self.encode(x, line)?;
                let body = mk(TK::If(bx(isnull), bx(null), bx(j)), json_ty(), line);
                Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(v))], bx(body)), json_ty(), line))
            }
            Ty::Int => self.serde_call("__json_from_int", vec![v], line),
            Ty::Float => self.serde_call("__json_from_float", vec![v], line),
            Ty::Bool => self.serde_call("__json_from_bool", vec![v], line),
            Ty::Str => self.serde_call("__json_from_str", vec![v], line),
            Ty::Char => self.serde_call("__tj_char", vec![v], line),
            Ty::Sized(_) => {
                let x = mk(TK::Conv(bx(v)), Ty::Int, line);
                self.serde_call("__json_from_int", vec![x], line)
            }
            Ty::F32 | Ty::Unit(_) => {
                let x = if matches!(t, Ty::F32) { mk(TK::Conv(bx(v)), Ty::Float, line) } else { TExpr { ty: Ty::Float, ..v } };
                self.serde_call("__json_from_float", vec![x], line)
            }
            Ty::List(el) => {
                let f = elem_fn(self, el)?;
                self.serde_call("__tj_list", vec![v, f], line)
            }
            Ty::Array(el) => {
                let f = elem_fn(self, el)?;
                self.serde_call("__tj_arr", vec![v, f], line)
            }
            Ty::Map(_, vt) => {
                let f = elem_fn(self, vt)?;
                self.serde_call("__tj_map", vec![v, f], line)
            }
            Ty::Tuple(ts) => {
                let tmp = self.new_var(t.clone());
                let lt = Ty::List(Box::new(json_ty()));
                let l = self.new_var(lt.clone());
                let mut stmts = vec![TStmt::Let(tmp, Some(v)), TStmt::Let(l, Some(mk(TK::Intr(Intr::ListNew, vec![]), lt.clone(), line)))];
                for (i, et) in ts.iter().enumerate() {
                    let fv = mk(TK::Field(bx(mk(TK::Var(tmp), t.clone(), line)), i), et.clone(), line);
                    let j = self.encode(fv, line)?;
                    let push = mk(TK::Intr(Intr::Rt("firefly_list_push", false), vec![mk(TK::Var(l), lt.clone(), line), j]), Ty::Void, line);
                    stmts.push(TStmt::Expr(push));
                }
                let arr = self.serde_call("__json_from_list", vec![mk(TK::Var(l), lt.clone(), line)], line)?;
                Ok(mk(TK::Block(stmts, bx(arr)), json_ty(), line))
            }
            Ty::Adt(n, args) if n == "Json" && args.is_empty() => Ok(v),
            Ty::Adt(n, args) if n == "Option" && args.len() == 1 => {
                let f = elem_fn(self, &args[0])?;
                self.serde_call("__tj_opt", vec![v, f], line)
            }
            Ty::Adt(..) if self.own_to_json(&t).is_some() => {
                let target = self.own_to_json(&t).unwrap();
                Ok(self.build_class_call(target, vec![v], json_ty(), line))
            }
            Ty::Adt(n, _) if self.is_iface(n) => self.serde_unsupported(&t, line, "convert to"),
            Ty::Adt(n, _) if self.is_struct_like(n) => {
                let AdtInfo::Struct { fields, .. } = self.adt_info(&t)? else { unreachable!() };
                let is_class = self.is_class(n);
                let tmp = self.new_var(t.clone());
                let o = self.new_var(json_ty());
                let obj = self.serde_call("__tj_obj", vec![], line)?;
                let mut stmts = vec![TStmt::Let(o, Some(obj))];
                for (i, (fname, fty)) in fields.iter().enumerate() {
                    if fname == "__vt" {
                        continue;
                    }
                    let fty = self.deep(fty);
                    if matches!(self.nullable_inner(&fty).unwrap_or(fty.clone()), Ty::Fn(..)) {
                        continue; // function-valued fields are not data
                    }
                    let Some(key) = self.json_name(n, fname) else { continue };
                    let fv = mk(TK::Field(bx(mk(TK::Var(tmp), t.clone(), line)), i), fty, line);
                    let j = self.encode(fv, line)?;
                    let put = self.serde_call("__tj_put", vec![mk(TK::Var(o), json_ty(), line), s(&key, line), j], line)?;
                    stmts.push(TStmt::Expr(put));
                }
                let body = mk(TK::Block(stmts, bx(mk(TK::Var(o), json_ty(), line))), json_ty(), line);
                let body = if is_class {
                    // a null reference is `null`
                    let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), t.clone(), line)]), Ty::Bool, line);
                    let null = self.serde_null(line)?;
                    mk(TK::If(bx(isnull), bx(null), bx(body)), json_ty(), line)
                } else {
                    body
                };
                Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(v))], bx(body)), json_ty(), line))
            }
            Ty::Adt(en, _) => {
                let AdtInfo::Enum { variants, .. } = self.adt_info(&t)? else { unreachable!() };
                let mut arms = Vec::new();
                for (vi, (vname, ftys)) in variants.iter().enumerate() {
                    let vname = &self.json_name(en, vname).unwrap_or(vname.clone());
                    let mut pats = Vec::new();
                    let mut vals = Vec::new();
                    for ft in ftys {
                        let ft = self.deep(ft);
                        let b = self.new_var(ft.clone());
                        pats.push(TPatN { pat: TPat::Bind(b), ty: ft.clone() });
                        vals.push(mk(TK::Var(b), ft, line));
                    }
                    let body = if vals.is_empty() {
                        self.serde_call("__json_from_str", vec![s(vname, line)], line)?
                    } else {
                        let lt = Ty::List(Box::new(json_ty()));
                        let l = self.new_var(lt.clone());
                        let mut stmts = vec![TStmt::Let(l, Some(mk(TK::Intr(Intr::ListNew, vec![]), lt.clone(), line)))];
                        for x in vals {
                            let j = self.encode(x, line)?;
                            stmts.push(TStmt::Expr(mk(TK::Intr(Intr::Rt("firefly_list_push", false), vec![mk(TK::Var(l), lt.clone(), line), j]), Ty::Void, line)));
                        }
                        let r = self.serde_call("__tj_variant", vec![s(vname, line), mk(TK::Var(l), lt.clone(), line)], line)?;
                        mk(TK::Block(stmts, bx(r)), json_ty(), line)
                    };
                    arms.push(TArm { pat: TPatN { pat: TPat::Variant { idx: vi, fields: pats }, ty: t.clone() }, guard: None, body });
                }
                Ok(mk(TK::Match { scrut: bx(v), arms }, json_ty(), line))
            }
            _ => self.serde_unsupported(&t, line, "convert to"),
        }
    }

    /// `Json to_json()` written in the class itself.
    pub fn own_to_json(&mut self, t: &Ty) -> Option<(usize, Vec<Ty>)> {
        self.class_method_target(t, "to_json", json_ty())
    }

    /// `static T from_json(Json j) throws` written in the class itself.
    pub fn own_from_json(&mut self, t: &Ty) -> Option<(usize, Vec<Ty>)> {
        let (decl, vars) = self.find_method(t, "from_json")?;
        let ps = &self.fns[decl].item.params;
        if ps.len() != 1 || ps[0].name == "self" {
            return None;
        }
        let (targs, ptys, ret) = self.decl_sig(decl, vars).ok()?;
        let made = self.is_throws_ty(&ret)?;
        if self.deep(&ptys[0]) != json_ty() || !self.try_unify(&made, t) {
            return None;
        }
        Some((decl, targs))
    }

    /// How the field or variant `name` of `ty` is called in JSON; None: it is left out.
    fn json_name(&self, ty: &str, name: &str) -> Option<String> {
        match self.field_note(ty, name).and_then(|n| n.json.clone()) {
            Some(n) if n.is_empty() => None,
            Some(n) => Some(n),
            None => Some(name.to_string()),
        }
    }

    fn field_note(&self, ty: &str, name: &str) -> Option<&FieldNote> {
        let mut ty = ty.to_string();
        loop {
            if let Some(n) = self.notes.get(&(ty.clone(), name.to_string())) {
                return Some(n);
            }
            match self.adts.get(&ty).map(|d| &d.kind) {
                Some(AdtKind::Class(ClassDecl { parent: Some(TypeExpr { kind: TyKind::Named(p, _), .. }), .. })) => ty = p.clone(),
                _ => return None,
            }
        }
    }

    fn serde_null(&mut self, line: u32) -> Result<TExpr> {
        let jt = json_ty();
        let AdtInfo::Enum { variants, .. } = self.adt_info(&jt)? else { unreachable!() };
        let vi = variants.iter().position(|v| v.0 == "JNull").unwrap();
        Ok(mk(TK::EnumNew { variant: vi, fields: vec![] }, jt, line))
    }

    // ------------------------------------------------------------------ decoding

    /// The decoder function `(__JsonDec, Json, string) -> T` for a concrete type.
    pub fn from_json_fn(&mut self, ty: &Ty, line: u32) -> Result<usize> {
        if let Some(&i) = self.serde_cache.get(&(ty.clone(), false)) {
            return Ok(i);
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.serde_cache.insert((ty.clone(), false), idx);
        let t = ty.clone();
        self.serde_func(idx, format!("from_json<{}>", ty.display()), vec![dec_ty(), json_ty(), Ty::Str], t.clone(), line, &mut |c, ps| {
            let d = mk(TK::Var(ps[0]), dec_ty(), line);
            let j = mk(TK::Var(ps[1]), json_ty(), line);
            let p = mk(TK::Var(ps[2]), Ty::Str, line);
            c.decode_value(&t, d, j, p, ps, line)
        })?;
        Ok(idx)
    }

    fn decode(&mut self, ty: &Ty, d: TExpr, j: TExpr, path: TExpr, line: u32) -> Result<TExpr> {
        let f = self.from_json_fn(ty, line)?;
        Ok(mk(TK::Call(FnRef::Done(f), vec![d, j, path]), ty.clone(), line))
    }

    fn zero(&mut self, t: &Ty, line: u32) -> TExpr {
        let z = self.new_var(t.clone());
        mk(TK::Block(vec![TStmt::Let(z, None)], bx(mk(TK::Var(z), t.clone(), line))), t.clone(), line)
    }

    fn decode_value(&mut self, t: &Ty, d: TExpr, j: TExpr, p: TExpr, ps: &[usize], line: u32) -> Result<TExpr> {
        let var = |i: usize, ty: Ty| mk(TK::Var(ps[i]), ty, line);
        let dfn_ty = |el: &Ty| Ty::Fn(vec![dec_ty(), json_ty(), Ty::Str], Box::new(el.clone()));
        let elem_fn = |c: &mut Self, el: &Ty| -> Result<TExpr> {
            let f = c.from_json_fn(el, line)?;
            Ok(c.serde_closure(f, dfn_ty(el), line))
        };
        match t {
            // `null` is null; anything else is the value
            Ty::Nullable(_) => {
                let inner = self.nullable_inner(t).unwrap();
                let v = self.decode(&inner, d, j, p, line)?;
                let v = self.wrap(v, t);
                let isnull = self.serde_call("__jd_is_null", vec![var(1, json_ty())], line)?;
                Ok(mk(TK::If(bx(isnull), bx(mk(TK::Int(0), t.clone(), line)), bx(v)), t.clone(), line))
            }
            Ty::Int => self.serde_call("__jd_int", vec![d, j, p], line),
            Ty::Float => self.serde_call("__jd_float", vec![d, j, p], line),
            Ty::Bool => self.serde_call("__jd_bool", vec![d, j, p], line),
            Ty::Str => self.serde_call("__jd_str", vec![d, j, p], line),
            Ty::Char => self.serde_call("__jd_char", vec![d, j, p], line),
            Ty::Sized(_) => {
                let x = self.serde_call("__jd_int", vec![d, j, p], line)?;
                Ok(mk(TK::Conv(bx(x)), t.clone(), line))
            }
            Ty::F32 => {
                let x = self.serde_call("__jd_float", vec![d, j, p], line)?;
                Ok(mk(TK::Conv(bx(x)), t.clone(), line))
            }
            Ty::Unit(_) => {
                let x = self.serde_call("__jd_float", vec![d, j, p], line)?;
                Ok(TExpr { ty: t.clone(), ..x })
            }
            Ty::List(el) => {
                let f = elem_fn(self, el)?;
                self.serde_call("__jd_list", vec![d, j, p, f], line)
            }
            Ty::Array(el) => {
                let f = elem_fn(self, el)?;
                self.serde_call("__jd_arr", vec![d, j, p, f], line)
            }
            Ty::Map(k, vt) => {
                let f = elem_fn(self, vt)?;
                match self.deep(k) {
                    Ty::Str => self.serde_call("__jd_map", vec![d, j, p, f], line),
                    Ty::Int => self.serde_call("__jd_map_int", vec![d, j, p, f], line),
                    _ => self.serde_unsupported(t, line, "read from"),
                }
            }
            Ty::Adt(n, args) if n == "Json" && args.is_empty() => Ok(j),
            Ty::Adt(n, args) if n == "Option" && args.len() == 1 => {
                let f = elem_fn(self, &args[0])?;
                self.serde_call("__jd_opt", vec![d, j, p, f], line)
            }
            Ty::Tuple(ts) => {
                let mut vals = Vec::new();
                for (i, et) in ts.iter().enumerate() {
                    let path = concat(var(2, Ty::Str), s(&format!("[{i}]"), line), line);
                    let elem = self.serde_call("__jd_elem", vec![var(0, dec_ty()), var(1, json_ty()), mk(TK::Int(i as i64), Ty::Int, line), var(2, Ty::Str)], line)?;
                    let et = self.deep(et);
                    vals.push(self.decode(&et, var(0, dec_ty()), elem, path, line)?);
                }
                Ok(mk(TK::TupleNew(vals), t.clone(), line))
            }
            Ty::Adt(..) if self.own_from_json(t).is_some() => {
                let (decl, targs) = self.own_from_json(t).unwrap();
                let (_, _, ret) = self.decl_sig(decl, targs.clone())?;
                let r = mk(TK::Call(FnRef::Pending(decl, targs), vec![j]), ret, line);
                self.serde_call("__jd_own", vec![d, p, r], line)
            }
            Ty::Adt(n, _) if self.is_iface(n) => self.serde_unsupported(t, line, "read from"),
            Ty::Adt(n, _) if self.is_struct_like(n) => {
                let is_class = self.is_class(n);
                if is_class {
                    if let Some(d) = self.adts.get(n) {
                        if matches!(&d.kind, AdtKind::Class(cd) if cd.is_abstract) {
                            return err(line, 1, format!("cannot read JSON into the abstract class {n}"));
                        }
                    }
                }
                let AdtInfo::Struct { fields, .. } = self.adt_info(t)? else { unreachable!() };
                let mut vals = Vec::new();
                for (fname, fty) in fields.iter() {
                    if fname == "__vt" {
                        vals.push(None);
                        continue;
                    }
                    let fty = self.deep(fty);
                    if matches!(self.nullable_inner(&fty).unwrap_or(fty.clone()), Ty::Fn(..)) {
                        vals.push(None);
                        continue;
                    }
                    let default = self.field_note(n, fname).and_then(|x| x.default.clone());
                    let default = match default {
                        Some(e) => Some(self.check_to(&e, &fty)?),
                        None => None,
                    };
                    let Some(key) = self.json_name(n, fname) else {
                        let z = self.zero(&fty, line);
                        vals.push(Some(default.unwrap_or(z)));
                        continue;
                    };
                    let fname = &key;
                    let path = concat(var(2, Ty::Str), s(&format!(".{fname}"), line), line);
                    let fj = self.serde_call("__jd_field", vec![var(0, dec_ty()), var(1, json_ty()), s(fname, line), var(2, Ty::Str)], line)?;
                    let read = self.decode(&fty, var(0, dec_ty()), fj, path, line)?;
                    vals.push(Some(match default {
                        Some(z) => {
                            let has = self.serde_call("__jd_has", vec![var(1, json_ty()), s(fname, line)], line)?;
                            mk(TK::If(bx(has), bx(read), bx(z)), fty.clone(), line)
                        }
                        None => read,
                    }));
                }
                if is_class {
                    let o = self.new_var(t.clone());
                    let mut stmts = vec![TStmt::Let(o, Some(mk(TK::ClassAlloc, t.clone(), line)))];
                    for (i, v) in vals.into_iter().enumerate() {
                        if let Some(v) = v {
                            stmts.push(TStmt::SetField { obj: mk(TK::Var(o), t.clone(), line), idx: i, val: v });
                        }
                    }
                    let obj = mk(TK::Block(stmts, bx(mk(TK::Var(o), t.clone(), line))), t.clone(), line);
                    // `null` is a null reference (so self-referential classes terminate)
                    let isnull = self.serde_call("__jd_is_null", vec![var(1, json_ty())], line)?;
                    let zero = self.zero(t, line);
                    Ok(mk(TK::If(bx(isnull), bx(zero), bx(obj)), t.clone(), line))
                } else {
                    let mut xs = Vec::new();
                    for (v, (_, fty)) in vals.into_iter().zip(fields.iter()) {
                        match v {
                            Some(v) => xs.push(v),
                            None => {
                                let ft = self.deep(fty);
                                xs.push(self.zero(&ft, line));
                            }
                        }
                    }
                    Ok(mk(TK::StructNew(xs), t.clone(), line))
                }
            }
            Ty::Adt(n, _) => {
                let n = n.clone();
                let AdtInfo::Enum { variants, .. } = self.adt_info(t)? else { unreachable!() };
                let tag = self.new_var(Ty::Str);
                let tag_e = self.serde_call("__jd_tag", vec![d, j, p], line)?;
                let bad = self.serde_call("__jd_bad_tag", vec![var(0, dec_ty()), var(2, Ty::Str), mk(TK::Var(tag), Ty::Str, line), s(&t.display(), line)], line)?;
                let zero = self.zero(t, line);
                let mut acc = mk(TK::Block(vec![TStmt::Expr(bad)], bx(zero)), t.clone(), line);
                for (vi, (vname, ftys)) in variants.iter().enumerate().rev() {
                    let vname = &self.json_name(&n, vname).unwrap_or(vname.clone());
                    let mut fields = Vec::new();
                    for (k, ft) in ftys.iter().enumerate() {
                        let ft = self.deep(ft);
                        let path = concat(var(2, Ty::Str), s(&format!(".values[{k}]"), line), line);
                        let pj = self.serde_call("__jd_payload", vec![var(0, dec_ty()), var(1, json_ty()), mk(TK::Int(k as i64), Ty::Int, line), var(2, Ty::Str)], line)?;
                        fields.push(self.decode(&ft, var(0, dec_ty()), pj, path, line)?);
                    }
                    let val = mk(TK::EnumNew { variant: vi, fields }, t.clone(), line);
                    let test = mk(TK::Intr(Intr::Rt("firefly_str_eq", false), vec![mk(TK::Var(tag), Ty::Str, line), s(vname, line)]), Ty::Bool, line);
                    acc = mk(TK::If(bx(test), bx(val), bx(acc)), t.clone(), line);
                }
                let _ = n;
                Ok(mk(TK::Block(vec![TStmt::Let(tag, Some(tag_e))], bx(acc)), t.clone(), line))
            }
            _ => self.serde_unsupported(t, line, "read from"),
        }
    }

    // ------------------------------------------------------------------ entry points

    /// `to_json(x)` / `x.to_json()`.
    pub fn serde_to_json(&mut self, v: TExpr, line: u32, col: u32) -> Result<TExpr> {
        let t = self.deep(&v.ty);
        if super::zonk::has_var(&t) {
            return err(line, col, "the type of this value is not known yet; add a type annotation before to_json()");
        }
        self.encode(v, line).map_err(|e| if e.line == line { FireflyError::new(line, col, e.msg.clone()) } else { e })
    }

    /// `T::from_json(x)` / `from_json(x)` with a known `T`: `x` is a `Json` or a
    /// JSON text (`string`).
    pub fn serde_from_json(&mut self, target: &Ty, arg: TExpr, line: u32, col: u32) -> Result<TExpr> {
        self.serde_from(target, arg, "__jd_new", line, col)
    }

    /// `new_dec` makes the decoder: `__jd_new`, or `__jd_new_row` for a row of a database.
    fn serde_from(&mut self, target: &Ty, arg: TExpr, new_dec: &str, line: u32, col: u32) -> Result<TExpr> {
        let t = self.deep(target);
        if super::zonk::has_var(&t) {
            return err(line, col, "from_json needs a known result type: write `T.from_json(j)` or `T x = from_json(j)`");
        }
        let dv = self.new_var(dec_ty());
        let jv = self.new_var(json_ty());
        let at = self.deep(&arg.ty);
        let new_d = self.serde_call(new_dec, vec![], line)?;
        let mut stmts = vec![TStmt::Let(dv, Some(new_d))];
        let j = match at {
            Ty::Str => self.serde_call("__jd_parse", vec![mk(TK::Var(dv), dec_ty(), line), arg], line)?,
            Ty::Adt(ref n, _) if n == "Json" => arg,
            _ => return err(line, col, format!("from_json takes a Json value or a JSON string, not {}", self.show(&at))),
        };
        stmts.push(TStmt::Let(jv, Some(j)));
        let val = self
            .decode(&t, mk(TK::Var(dv), dec_ty(), line), mk(TK::Var(jv), json_ty(), line), s("$", line), line)
            .map_err(|e| if e.line == line { FireflyError::new(line, col, e.msg.clone()) } else { e })?;
        let fin = self.serde_call("__jd_finish", vec![mk(TK::Var(dv), dec_ty(), line), val], line)?;
        let fin = self.after_std_call(fin, line, col)?;
        let ty = fin.ty.clone();
        Ok(mk(TK::Block(stmts, bx(fin)), ty, line))
    }

    /// Free-function forms `to_json(x)` and `from_json(x)`; `Ok(None)` for other names. The library's
    /// own `__from_row(x)` is `from_json` for a row of a database.
    pub fn check_serde_call(&mut self, name: &str, args: &[Arg], line: u32, col: u32, hint: Option<&Ty>) -> Result<Option<TExpr>> {
        if !matches!(name, "to_json" | "from_json" | "__from_row") {
            return Ok(None);
        }
        if args.len() != 1 {
            return err(line, col, format!("'{name}' expects 1 argument, but {} were given", args.len()));
        }
        let outer = self.json_hint.take();
        let v = self.check_expr(&args[0].value, None)?;
        if name == "to_json" {
            return self.serde_to_json(v, line, col).map(Some);
        }
        let target = match hint.filter(|h| !matches!(self.shallow(h), Ty::Var(_))).or(outer.as_ref()).map(|h| self.deep(h)) {
            // (before 1.0 it returned a Result)
            Some(Ty::Adt(n, a)) if n == "Result" && diag::converting() => a[0].clone(),
            Some(Ty::Adt(n, _)) if n == "Result" => return err(line, col, "from_json returns the value itself and throws when the text does not fit: write `T x = from_json(j)`, or `attempt(() -> from_json(j))` for a Result"),
            Some(t) if !super::zonk::has_var(&t) => t,
            _ => return err(line, col, "from_json needs a known result type: write `T.from_json(j)` or `T x = from_json(j)`"),
        };
        self.serde_from(&target, v, if name == "__from_row" { "__jd_new_row" } else { "__jd_new" }, line, col).map(Some)
    }
}
