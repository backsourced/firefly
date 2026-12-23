//! Compile-time reflection: `type_name`, `fields`, `field_value`, `get_field`, `set_field`,
//! `methods`, `is_instance`, `debug` and `x.to_map()`.
//!
//! Everything is resolved from the static type during checking (monomorphization makes it
//! concrete), so unused reflection costs nothing. For class and interface values the *dynamic*
//! class is found with an `is` chain over every class that can be stored in the value (most
//! derived first), the same machinery as `x is Circle`.

use super::expr::{bx, concat, mk};
use super::*;

const NAMES: &[&str] = &["type_name", "fields", "field_value", "get_field", "set_field", "methods", "is_instance", "debug"];

fn s(x: &str, line: u32) -> TExpr {
    mk(TK::Str(x.to_string()), Ty::Str, line)
}

impl Checker {
    /// Classes a value of static class/interface type `n` can be at run time (excluding `n`
    /// itself), least derived first.
    fn dynamic_classes(&self, n: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .adts
            .iter()
            .filter(|(c, d)| {
                c.as_str() != n
                    && d.generics.is_empty()
                    && matches!(&d.kind, AdtKind::Class(cd) if !cd.is_abstract)
                    && self.name_conforms(c, n)
            })
            .map(|(c, _)| c.clone())
            .collect();
        out.sort_by_key(|c| (self.class_chain(c).len(), c.clone()));
        out
    }

    /// Evaluate `f(value as C)` for the dynamic class C of a class/interface value; other values
    /// get `f(value)` with their static type.
    fn by_class(&mut self, v: TExpr, rty: Ty, line: u32, f: &mut dyn FnMut(&mut Self, TExpr) -> Result<TExpr>) -> Result<TExpr> {
        let st = self.deep_nn(&v.ty);
        let Ty::Adt(n, _) = &st else { return f(self, v) };
        if !self.is_class_ty(&st) {
            return f(self, v);
        }
        let n = n.clone();
        let tmp = self.new_var(st.clone());
        let var = |t: Ty| mk(TK::Var(tmp), t, line);
        let mut acc = f(self, var(st.clone()))?;
        for c in self.dynamic_classes(&n) {
            let id = self.class_ids[&c];
            let ct = Ty::Adt(c.clone(), vec![]);
            let test = mk(TK::Intr(Intr::Rt("firefly_is_instance", false), vec![var(Ty::Int), mk(TK::Int(id), Ty::Int, line)]), Ty::Bool, line);
            let val = match self.unbox_ty(&ct) {
                Some(_) => self.unbox_value(var(ct.clone()), &ct, line),
                None => var(ct),
            };
            let then = f(self, val)?;
            acc = mk(TK::If(bx(test), bx(then), bx(acc)), rty.clone(), line);
        }
        Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(v))], bx(acc)), rty, line))
    }

    /// Named fields of a struct or class type (the vtable word excluded).
    fn reflect_fields(&mut self, t: &Ty) -> Result<Vec<(usize, String, Ty)>> {
        match t {
            Ty::Adt(n, _) if self.is_struct_like(n) => {
                let AdtInfo::Struct { fields, .. } = self.adt_info(t)? else { return Ok(vec![]) };
                Ok(fields.into_iter().enumerate().filter(|(_, f)| f.0 != "__vt").map(|(i, f)| (i, f.0, f.1)).collect())
            }
            _ => Ok(vec![]),
        }
    }

    fn str_list(&mut self, items: Vec<TExpr>, line: u32) -> TExpr {
        let lt = Ty::List(Box::new(Ty::Str));
        let tmp = self.new_var(lt.clone());
        let mut stmts = vec![TStmt::Let(tmp, Some(mk(TK::Intr(Intr::ListNew, vec![]), lt.clone(), line)))];
        for it in items {
            let push = mk(TK::Intr(Intr::Rt("firefly_list_push", false), vec![mk(TK::Var(tmp), lt.clone(), line), it]), Ty::Void, line);
            stmts.push(TStmt::Expr(push));
        }
        mk(TK::Block(stmts, bx(mk(TK::Var(tmp), lt.clone(), line))), lt, line)
    }

    fn panic_expr(&self, msg: TExpr, ty: Ty, line: u32) -> TExpr {
        let p = mk(TK::Intr(Intr::Panic, vec![msg]), Ty::Never, line);
        mk(TK::Block(vec![TStmt::Expr(p)], bx(mk(TK::Unit, Ty::Never, line))), ty, line)
    }

    fn static_type_name(&self, t: &Ty) -> String {
        self.deep_nn(t).shown()
    }

    /// Names of the methods (with `self`) a type has, sorted.
    pub(super) fn method_names(&mut self, t: &Ty) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let heads: Vec<String> = match t {
            Ty::Adt(n, _) if self.is_class(n) => {
                let mut v = self.class_chain(n);
                v.extend(self.all_ifaces_of_class(n));
                v
            }
            Ty::Adt(n, _) if self.is_iface(n) => self.iface_closure(n),
            Ty::Adt(n, _) => vec![n.clone()],
            Ty::Str => vec!["string".into()],
            Ty::List(_) => vec!["List".into()],
            Ty::Map(..) => vec!["Map".into()],
            _ => vec![],
        };
        for im in &self.impls {
            let TyKind::Named(h, _) = &im.self_ty.kind else { continue };
            if !heads.contains(h) {
                continue;
            }
            for (m, d) in &im.methods {
                let it = &self.fns[*d].item;
                let b = super::overload::base_name(m);
                if b.starts_with("__") || it.params.first().map(|p| p.name.as_str()) != Some("self") {
                    continue;
                }
                if !out.iter().any(|x| x == b) {
                    out.push(b.to_string());
                }
            }
        }
        out.sort();
        out
    }

    /// `Name { field: value, ... }` for a concrete struct/class type (values via repr).
    fn fields_text(&mut self, v: TExpr, line: u32) -> Result<TExpr> {
        let t = self.deep_nn(&v.ty);
        let Ty::Adt(n, _) = &t else {
            return Ok(mk(TK::Intr(Intr::ToStr(true), vec![v]), Ty::Str, line));
        };
        // an enum behind one of its interfaces
        if !self.is_struct_like(n) && !self.is_class_ty(&t) {
            return Ok(mk(TK::Intr(Intr::ToStr(true), vec![v]), Ty::Str, line));
        }
        let name = n.clone();
        let fs = self.reflect_fields(&t)?;
        let tmp = self.new_var(t.clone());
        let mut acc = s(&format!("{} {{", crate::hir::shown_name(&name)), line);
        for (k, (i, fname, fty)) in fs.iter().enumerate() {
            acc = concat(acc, s(&format!("{} {fname}: ", if k > 0 { "," } else { "" }), line), line);
            let fv = mk(TK::Field(bx(mk(TK::Var(tmp), t.clone(), line)), *i), fty.clone(), line);
            acc = concat(acc, self.guarded_repr(fv, line), line);
        }
        acc = concat(acc, s(if fs.is_empty() { "}" } else { " }" }, line), line);
        Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(v))], bx(acc)), Ty::Str, line))
    }

    /// repr of a field value; unset (null) references print as `null`.
    fn guarded_repr(&mut self, fv: TExpr, line: u32) -> TExpr {
        let ft = self.deep_nn(&fv.ty);
        let heap = matches!(ft, Ty::Str | Ty::List(_) | Ty::Map(..) | Ty::Array(_) | Ty::Adt(..));
        if !heap {
            return mk(TK::Intr(Intr::ToStr(true), vec![fv]), Ty::Str, line);
        }
        let tmp = self.new_var(ft.clone());
        let var = || mk(TK::Var(tmp), ft.clone(), line);
        let isnull = mk(TK::Intr(Intr::IsNull, vec![var()]), Ty::Bool, line);
        let r = mk(TK::Intr(Intr::ToStr(true), vec![var()]), Ty::Str, line);
        let e = mk(TK::If(bx(isnull), bx(s("null", line)), bx(r)), Ty::Str, line);
        mk(TK::Block(vec![TStmt::Let(tmp, Some(fv))], bx(e)), Ty::Str, line)
    }

    /// A synthesized `debug` function for a class type: shows the dynamic class and its fields.
    pub fn class_debug_fn(&mut self, ty: &Ty, line: u32) -> Result<usize> {
        if let Some(&i) = self.repr_cache.get(&(ty.clone(), false)) {
            return Ok(i);
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.repr_cache.insert((ty.clone(), false), idx);
        // build the body in a private context
        let saved = std::mem::replace(&mut self.st.ctxs, vec![FnCtx::new(Ty::Str, false)]);
        let p = self.new_var(ty.clone());
        let r = self.by_class(mk(TK::Var(p), ty.clone(), line), Ty::Str, line, &mut |s, v| s.fields_text(v, line));
        let ctx = std::mem::replace(&mut self.st.ctxs, saved).pop().unwrap();
        let body = r?;
        let mut f = TFunc { name: format!("debug<{}>", ty.display()), params: vec![p], ret: Ty::Str, body: vec![TStmt::Return(Some(body))], var_tys: ctx.var_tys };
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        Ok(idx)
    }

    fn debug_of(&mut self, v: TExpr, line: u32, col: u32) -> Result<TExpr> {
        if self.nullable_inner(&v.ty).is_some() {
            let nt = v.ty.clone();
            let tmp = self.new_var(nt.clone());
            let isnull = mk(TK::Intr(Intr::IsNull, vec![mk(TK::Var(tmp), nt.clone(), line)]), Ty::Bool, line);
            let x = self.unwrap(mk(TK::Var(tmp), nt, line));
            let text = self.debug_of(x, line, col)?;
            let r = mk(TK::If(bx(isnull), bx(s("null", line)), bx(text)), Ty::Str, line);
            return Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(v))], bx(r)), Ty::Str, line));
        }
        let t = self.deep_nn(&v.ty);
        if super::zonk::has_var(&t) {
            return err(line, col, "the type of this value is not known yet; add a type annotation");
        }
        if self.is_class_ty(&t) {
            let f = self.class_debug_fn(&t, line)?;
            return Ok(mk(TK::Call(FnRef::Done(f), vec![v]), Ty::Str, line));
        }
        if matches!(&t, Ty::Adt(..) | Ty::Tuple(_)) {
            let f = self.repr_fn(&t, line)?;
            return Ok(mk(TK::Call(FnRef::Done(f), vec![v]), Ty::Str, line));
        }
        Ok(mk(TK::Intr(Intr::ToStr(true), vec![v]), Ty::Str, line))
    }

    /// `x.to_map()`: field name -> formatted value.
    pub fn reflect_to_map(&mut self, v: TExpr, line: u32, col: u32) -> Result<TExpr> {
        let t = self.deep_nn(&v.ty);
        if !matches!(&t, Ty::Adt(n, _) if self.is_struct_like(n) || self.is_iface(n)) {
            return err(line, col, format!("to_map() needs a struct or class value, found {}", self.show(&t)));
        }
        let mt = Ty::Map(Box::new(Ty::Str), Box::new(Ty::Str));
        self.by_class(v, mt.clone(), line, &mut |s, v| {
            let t = s.deep(&v.ty);
            let fs = s.reflect_fields(&t)?;
            let obj = s.new_var(t.clone());
            let m = s.new_var(mt.clone());
            let mut stmts = vec![TStmt::Let(obj, Some(v)), TStmt::Let(m, Some(mk(TK::Intr(Intr::MapNew, vec![]), mt.clone(), line)))];
            for (i, name, fty) in fs {
                let fv = mk(TK::Field(bx(mk(TK::Var(obj), t.clone(), line)), i), fty, line);
                let val = mk(TK::Intr(Intr::ToStr(false), vec![fv]), Ty::Str, line);
                let set = mk(TK::Intr(Intr::Rt("firefly_map_set", false), vec![mk(TK::Var(m), mt.clone(), line), self::s(&name, line), val]), Ty::Void, line);
                stmts.push(TStmt::Expr(set));
            }
            Ok(mk(TK::Block(stmts, bx(mk(TK::Var(m), mt.clone(), line))), mt.clone(), line))
        })
    }

    /// The reflection built-ins; `Ok(None)` if `name` is not one.
    pub fn check_reflect_call(&mut self, name: &str, args: &[Arg], line: u32, col: u32, hint: Option<&Ty>) -> Result<Option<TExpr>> {
        if !NAMES.contains(&name) {
            return Ok(None);
        }
        let want = |k: usize| -> Result<()> {
            if args.len() != k {
                err(line, col, format!("'{name}' expects {k} argument(s), but {} were given", args.len()))
            } else {
                Ok(())
            }
        };
        let r = match name {
            "type_name" => {
                want(1)?;
                let v = self.check_expr(&args[0].value, None)?;
                self.by_class(v, Ty::Str, line, &mut |s, v| {
                    let n = s.static_type_name(&v.ty);
                    Ok(mk(TK::Block(vec![TStmt::Expr(v)], bx(self::s(&n, line))), Ty::Str, line))
                })?
            }
            "debug" => {
                want(1)?;
                let v = self.check_expr(&args[0].value, None)?;
                self.debug_of(v, line, col)?
            }
            "fields" => {
                want(1)?;
                let v = self.check_expr(&args[0].value, None)?;
                let lt = Ty::List(Box::new(Ty::Str));
                self.by_class(v, lt, line, &mut |s, v| {
                    let t = s.deep(&v.ty);
                    let names: Vec<TExpr> = s.reflect_fields(&t)?.into_iter().map(|f| self::s(&f.1, line)).collect();
                    let l = s.str_list(names, line);
                    let ty = l.ty.clone();
                    Ok(mk(TK::Block(vec![TStmt::Expr(v)], bx(l)), ty, line))
                })?
            }
            "methods" => {
                want(1)?;
                let v = self.check_expr(&args[0].value, None)?;
                let lt = Ty::List(Box::new(Ty::Str));
                self.by_class(v, lt, line, &mut |s, v| {
                    let t = s.deep(&v.ty);
                    let names: Vec<TExpr> = s.method_names(&t).into_iter().map(|n| self::s(&n, line)).collect();
                    let l = s.str_list(names, line);
                    let ty = l.ty.clone();
                    Ok(mk(TK::Block(vec![TStmt::Expr(v)], bx(l)), ty, line))
                })?
            }
            "is_instance" => {
                want(2)?;
                let ExprKind::Str(cn) = &args[1].value.kind else {
                    return err(args[1].value.line, args[1].value.col, "is_instance needs the class name as a string literal");
                };
                let v = self.check_expr(&args[0].value, None)?;
                let t = self.deep_nn(&v.ty);
                let main_cn = format!("{}{cn}", crate::hir::MAIN_PREFIX);
                let cn = if self.class_ids.contains_key(&main_cn) { &main_cn } else { cn };
                if self.is_class_ty(&t) && self.class_ids.contains_key(cn) {
                    let id = self.class_ids[cn];
                    let mut v = v;
                    v.ty = Ty::Int;
                    mk(TK::Intr(Intr::Rt("firefly_is_instance", false), vec![v, mk(TK::Int(id), Ty::Int, line)]), Ty::Bool, line)
                } else {
                    let head = match &t {
                        Ty::Adt(n, _) => n.clone(),
                        _ => t.display(),
                    };
                    let yes = head == *cn || t.display() == *cn || crate::hir::shown_name(&head) == *cn || t.shown() == *cn;
                    mk(TK::Block(vec![TStmt::Expr(v)], bx(mk(TK::Bool(yes), Ty::Bool, line))), Ty::Bool, line)
                }
            }
            "field_value" | "get_field" => {
                want(2)?;
                let v = self.check_expr(&args[0].value, None)?;
                let key = self.check_to(&args[1].value, &Ty::Str)?;
                let typed = name == "get_field";
                let rty = if typed {
                    match hint.map(|h| self.deep_nn(h)) {
                        Some(h) if !super::zonk::has_var(&h) => h,
                        _ => return err(line, col, "get_field needs a known result type, e.g. `float v = get_field(p, \"x\")`"),
                    }
                } else {
                    Ty::Str
                };
                let kt = self.new_var(Ty::Str);
                let r = self.by_class(v, rty.clone(), line, &mut |s, v| {
                    let t = s.deep(&v.ty);
                    let fs = s.reflect_fields(&t)?;
                    let obj = s.new_var(t.clone());
                    let msg = concat(self::s(&format!("{} has no field named ", t.display()), line), mk(TK::Var(kt), Ty::Str, line), line);
                    let mut acc = s.panic_expr(msg, rty.clone(), line);
                    for (i, fname, fty) in fs.into_iter().rev() {
                        let fv = mk(TK::Field(bx(mk(TK::Var(obj), t.clone(), line)), i), fty.clone(), line);
                        let val = if typed {
                            if s.deep(&fty) != rty {
                                let m = format!("field '{fname}' of {} is a {}, not a {}", t.display(), s.show(&fty), rty.display());
                                s.panic_expr(self::s(&m, line), rty.clone(), line)
                            } else {
                                fv
                            }
                        } else {
                            mk(TK::Intr(Intr::ToStr(false), vec![fv]), Ty::Str, line)
                        };
                        let test = mk(TK::Intr(Intr::Rt("firefly_str_eq", false), vec![mk(TK::Var(kt), Ty::Str, line), self::s(&fname, line)]), Ty::Bool, line);
                        acc = mk(TK::If(bx(test), bx(val), bx(acc)), rty.clone(), line);
                    }
                    Ok(mk(TK::Block(vec![TStmt::Let(obj, Some(v))], bx(acc)), rty.clone(), line))
                })?;
                mk(TK::Block(vec![TStmt::Let(kt, Some(key))], bx(r)), rty, line)
            }
            "set_field" => {
                want(3)?;
                let v = self.check_expr(&args[0].value, None)?;
                let key = self.check_to(&args[1].value, &Ty::Str)?;
                let val = self.check_expr(&args[2].value, None)?;
                let vt = self.deep_nn(&val.ty);
                let kt = self.new_var(Ty::Str);
                let vv = self.new_var(vt.clone());
                let r = self.by_class(v, Ty::Void, line, &mut |s, v| {
                    let t = s.deep(&v.ty);
                    let fs = s.reflect_fields(&t)?;
                    let obj = s.new_var(t.clone());
                    let msg = concat(self::s(&format!("{} has no field named ", t.display()), line), mk(TK::Var(kt), Ty::Str, line), line);
                    let mut acc = s.panic_expr(msg, Ty::Void, line);
                    for (i, fname, fty) in fs.into_iter().rev() {
                        let ft = s.deep(&fty);
                        let body = if ft == vt || (ft == Ty::Float && vt == Ty::Int) {
                            let mut x = mk(TK::Var(vv), vt.clone(), line);
                            if ft != vt {
                                x = mk(TK::IntToFloat(bx(x)), Ty::Float, line);
                            }
                            let st = TStmt::SetField { obj: mk(TK::Var(obj), t.clone(), line), idx: i, val: x };
                            mk(TK::Block(vec![st], bx(mk(TK::Unit, Ty::Void, line))), Ty::Void, line)
                        } else {
                            let m = format!("field '{fname}' of {} is a {}, not a {}", t.display(), ft.display(), vt.display());
                            s.panic_expr(self::s(&m, line), Ty::Void, line)
                        };
                        let test = mk(TK::Intr(Intr::Rt("firefly_str_eq", false), vec![mk(TK::Var(kt), Ty::Str, line), self::s(&fname, line)]), Ty::Bool, line);
                        acc = mk(TK::If(bx(test), bx(body), bx(acc)), Ty::Void, line);
                    }
                    Ok(mk(TK::Block(vec![TStmt::Let(obj, Some(v))], bx(acc)), Ty::Void, line))
                })?;
                mk(TK::Block(vec![TStmt::Let(kt, Some(key)), TStmt::Let(vv, Some(val))], bx(r)), Ty::Void, line)
            }
            _ => unreachable!(),
        };
        Ok(Some(r))
    }
}
