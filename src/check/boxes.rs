//! Data classes, value classes and enums that implement interfaces.
//!
//! Their values are plain structs without a class pointer, so an interface variable cannot hold
//! one directly. For every `data class P implements I` (or `enum P`) the checker adds a hidden class `P$obj`
//! with one field `v` of type `P`, which implements the same interfaces by calling the methods of
//! `v`. A `P` converted to `I` is wrapped in a `P$obj` (like boxing in C#); `x is P` and `x as P`
//! look for the wrapper, and `==`, printing and reflection see through it. Calls on a value whose
//! type is known to be `P`, also in generic code (`T extends I`), stay direct calls.
//! A data class is a reference, so the wrapper shares it; a value class is copied into it.

use super::expr::{bx, mk};
use super::*;

const SUFFIX: &str = "$obj";

fn void(t: &TypeExpr) -> bool {
    match &t.kind {
        TyKind::Named(n, a) if n == "__Throws" && a.len() == 1 => void(&a[0]),
        TyKind::Named(n, _) => n == "void",
        _ => false,
    }
}

/// The hidden wrapper classes for the data classes of a program.
pub fn object_classes(items: &Items) -> Vec<ClassItem> {
    let mut out = Vec::new();
    let data = items.structs.iter().map(|s| (&s.name, &s.generics, &s.interfaces, (s.line, s.col)));
    let enums = items.enums.iter().map(|s| (&s.name, &s.generics, &s.interfaces, (s.line, s.col)));
    for (name, generics, interfaces, (line, col)) in data.chain(enums).filter(|s| !s.2.is_empty()) {
        let te = |kind| TypeExpr { kind, line, col };
        let args = generics.iter().map(|g| te(TyKind::Named(g.name.clone(), vec![]))).collect();
        let this = te(TyKind::Named(name.clone(), args));
        let par = |name: &str, ty: Option<TypeExpr>| ParamItem { name: name.into(), ty, default: None, variadic: false, line, col };
        let methods = items.impls.iter().filter(|i| matches!(&i.self_ty.kind, TyKind::Named(n, _) if n == name)).flat_map(|i| &i.methods);
        let mut fwd = Vec::new();
        for m in methods {
            if m.mods.is_static || m.mods.vis == Vis::Private || !m.generics.is_empty() || m.params.iter().any(|p| p.variadic) || m.body.is_none() {
                continue;
            }
            let ex = |kind| Expr { kind, line: m.line, col: m.col };
            let v = ex(ExprKind::Field(Box::new(ex(ExprKind::Ident("self".into()))), "v".into()));
            let args = m.params.iter().skip(1).map(|p| Arg { name: None, value: ex(ExprKind::Ident(p.name.clone())) }).collect();
            let call = ex(ExprKind::MethodCall { recv: Box::new(v), name: m.name.clone(), args });
            let kind = if void(&m.ret) { StmtKind::Expr(call) } else { StmtKind::Return(Some(call)) };
            fwd.push(FnItem { body: Some(vec![Stmt { kind, line: m.line, col: m.col }]), ..m.clone() });
        }
        let ex = |kind| Expr { kind, line, col };
        let set = StmtKind::Assign {
            target: ex(ExprKind::Field(Box::new(ex(ExprKind::Ident("self".into()))), "v".into())),
            op: None,
            value: ex(ExprKind::Ident("v".into())),
        };
        let init = FnItem {
            mods: Mods::default(),
            name: "__init".into(),
            generics: vec![],
            params: vec![par("self", None), par("v", Some(this.clone()))],
            ret: te(TyKind::Named("void".into(), vec![])),
            body: Some(vec![Stmt { kind: set, line, col }]),
            line,
            col,
        };
        out.push(ClassItem {
            name: format!("{name}{SUFFIX}"),
            generics: generics.clone(),
            parent: None,
            interfaces: interfaces.clone(),
            is_abstract: false,
            is_final: true,
            fields: vec![FieldItem { is_static: false, name: "v".into(), ty: this, vis: Vis::Public, init: None, json: None, line, col }],
            methods: fwd,
            ctors: vec![init],
            line,
            col,
        });
    }
    out
}

impl Checker {
    /// The wrapper class type of a data class type that implements interfaces.
    pub fn box_ty(&self, t: &Ty) -> Option<Ty> {
        let Ty::Adt(n, a) = self.shallow(t) else { return None };
        let b = format!("{n}{SUFFIX}");
        self.adts.contains_key(&b).then(|| Ty::Adt(b, a))
    }

    /// The data class type behind a wrapper class type.
    pub fn unbox_ty(&self, t: &Ty) -> Option<Ty> {
        let Ty::Adt(n, a) = t else { return None };
        n.strip_suffix(SUFFIX).map(|n| Ty::Adt(n.to_string(), a.clone()))
    }

    /// `from` implements interface `to` through its wrapper.
    pub fn boxes_to(&mut self, from: &Ty, to: &Ty) -> bool {
        match self.box_ty(from) {
            Some(b) => matches!(self.shallow(to), Ty::Adt(n, _) if self.is_iface(&n)) && self.is_subtype(&b, to),
            None => false,
        }
    }

    /// Wrap a data class value.
    pub fn box_value(&mut self, e: TExpr, line: u32) -> Result<TExpr> {
        let bt = self.box_ty(&e.ty).unwrap();
        let Ty::Adt(n, args) = &bt else { unreachable!() };
        let decl = self.impls[self.class_impl[n]].methods["__init"];
        let tmp = self.new_var(bt.clone());
        let var = || mk(TK::Var(tmp), bt.clone(), line);
        let init = mk(TK::Call(FnRef::Pending(decl, args.clone()), vec![var(), e]), Ty::Void, line);
        let stmts = vec![TStmt::Let(tmp, Some(mk(TK::ClassAlloc, bt.clone(), line))), TStmt::Expr(init)];
        Ok(mk(TK::Block(stmts, bx(var())), bt.clone(), line))
    }

    /// The wrapped value of `e`, which is a wrapper object (its type is replaced).
    pub fn unbox_value(&mut self, mut e: TExpr, bt: &Ty, line: u32) -> TExpr {
        e.ty = bt.clone();
        let t = self.unbox_ty(bt).unwrap();
        // field 0 is the class pointer
        mk(TK::Field(bx(e), 1), t, line)
    }

    /// `==` for an interface without `equals`: the same object, or two equal data class values.
    /// None if no data class implements the interface.
    pub fn iface_eq_fn(&mut self, ty: &Ty, line: u32) -> Result<Option<usize>> {
        let Ty::Adt(n, _) = ty else { return Ok(None) };
        let mut boxes: Vec<String> = self.adts.iter().filter(|(c, d)| c.ends_with(SUFFIX) && d.generics.is_empty() && self.name_conforms(c, n)).map(|(c, _)| c.clone()).collect();
        if boxes.is_empty() {
            return Ok(None);
        }
        boxes.sort();
        if let Some(&i) = self.eq_cache.get(ty) {
            return Ok(Some(i));
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.eq_cache.insert(ty.clone(), idx);
        let saved = std::mem::replace(&mut self.st.ctxs, vec![FnCtx::new(Ty::Bool, false)]);
        let (a, b) = (self.new_var(ty.clone()), self.new_var(ty.clone()));
        let var = |v: usize, t: Ty| mk(TK::Var(v), t, line);
        let is = |v: usize, id: i64| mk(TK::Intr(Intr::Rt("firefly_is_instance", false), vec![var(v, Ty::Int), mk(TK::Int(id), Ty::Int, line)]), Ty::Bool, line);
        let r = (|| -> Result<TExpr> {
            let mut acc = mk(TK::Bin(BinOp::Eq, bx(var(a, Ty::Int)), bx(var(b, Ty::Int))), Ty::Bool, line);
            for c in boxes {
                let (id, bt) = (self.class_ids[&c], Ty::Adt(c.clone(), vec![]));
                let (x, y) = (self.unbox_value(var(a, bt.clone()), &bt, line), self.unbox_value(var(b, bt.clone()), &bt, line));
                let eq = self.lower_eq(x, y, false, line)?;
                let both = mk(TK::If(bx(is(b, id)), bx(eq), bx(mk(TK::Bool(false), Ty::Bool, line))), Ty::Bool, line);
                acc = mk(TK::If(bx(is(a, id)), bx(both), bx(acc)), Ty::Bool, line);
            }
            Ok(acc)
        })();
        let ctx = std::mem::replace(&mut self.st.ctxs, saved).pop().unwrap();
        let mut f = TFunc { name: format!("eq<{}>", ty.display()), params: vec![a, b], ret: Ty::Bool, body: vec![TStmt::Return(Some(r?))], var_tys: ctx.var_tys };
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        Ok(Some(idx))
    }
}
