//! Type checker: unification-based inference, template-style monomorphization
//! of generics, impl/trait method lookup, closures, patterns.
//!
//! Generic functions are checked per instantiation (like C++ templates): the
//! body is type-checked with the type parameters bound to concrete types, so
//! every function that reaches code generation is monomorphic.

use crate::ast::*;
use crate::error::{FireflyError, Result};
use crate::hir::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod builtins;
mod expr;
mod stmt;
mod synth;
mod zonk;

pub struct FnDecl {
    pub item: FnItem,
    pub impl_id: Option<usize>,
    pub n_impl_generics: usize,
    /// impl generics followed by the function's own generics
    pub generics: Vec<GenericParam>,
    pub is_prelude: bool,
}

pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    pub self_ty: TypeExpr,
    pub trait_name: Option<String>,
    pub methods: HashMap<String, usize>,
}

pub enum AdtKind {
    Struct(Vec<(String, TypeExpr)>),
    Enum(Vec<VariantItem>),
}

pub struct AdtDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub kind: AdtKind,
}

pub struct Capture {
    pub outer_id: usize,
    pub local_id: usize,
    pub ty: Ty,
}

pub struct FnCtx {
    pub scopes: Vec<HashMap<String, usize>>,
    pub var_tys: Vec<Ty>,
    pub ret: Ty,
    pub loop_depth: u32,
    pub is_lambda: bool,
    pub captures: Vec<Capture>,
    pub cap_names: HashMap<String, usize>,
    pub captured_ids: HashSet<usize>,
    pub ret_seen: bool,
}

impl FnCtx {
    pub fn new(ret: Ty, is_lambda: bool) -> Self {
        FnCtx {
            scopes: vec![HashMap::new()],
            var_tys: Vec::new(),
            ret,
            loop_depth: 0,
            is_lambda,
            captures: Vec::new(),
            cap_names: HashMap::new(),
            captured_ids: HashSet::new(),
            ret_seen: false,
        }
    }
}

pub struct State {
    pub vars: Vec<Option<Ty>>,
    pub ctxs: Vec<FnCtx>,
    pub env: HashMap<String, Ty>,
    pub lambdas: Vec<usize>,
    pub const_depth: u32,
    pub zline: u32,
}

impl State {
    pub fn new(env: HashMap<String, Ty>) -> Self {
        State { vars: Vec::new(), ctxs: Vec::new(), env, lambdas: Vec::new(), const_depth: 0, zline: 0 }
    }
}

#[derive(Clone)]
pub enum Want {
    /// the value is thrown away
    Discard,
    Value(Option<Ty>),
}

pub struct Checker {
    pub fns: Vec<FnDecl>,
    pub free_fns: HashMap<String, usize>,
    pub adts: HashMap<String, Rc<AdtDecl>>,
    pub traits: HashMap<String, TraitItem>,
    pub impls: Vec<ImplDecl>,
    pub consts: HashMap<String, ConstItem>,
    /// unqualified variants (`Some`, `None`, `Ok`, `Err`): name -> (enum, index)
    pub global_variants: HashMap<String, (String, usize)>,
    pub funcs: Vec<Option<TFunc>>,
    pub inst: HashMap<(usize, Vec<Ty>), usize>,
    pub queue: Vec<(usize, Vec<Ty>, usize)>,
    pub adt_cache: HashMap<Ty, AdtInfo>,
    pub repr_cache: HashMap<(Ty, bool), usize>,
    pub eq_cache: HashMap<Ty, usize>,
    pub wrappers: HashMap<usize, usize>,
    pub st: State,
}

pub fn err<T>(line: u32, col: u32, msg: impl Into<String>) -> Result<T> {
    Err(FireflyError::new(line, col, msg))
}

const BUILTIN_TYPE_NAMES: &[&str] = &["int", "float", "bool", "string", "void", "List", "Map", "Self"];

impl Checker {
    // ------------------------------------------------------------ set-up

    pub fn new(items: Items) -> Result<Checker> {
        let mut ck = Checker {
            fns: Vec::new(),
            free_fns: HashMap::new(),
            adts: HashMap::new(),
            traits: HashMap::new(),
            impls: Vec::new(),
            consts: HashMap::new(),
            global_variants: HashMap::new(),
            funcs: Vec::new(),
            inst: HashMap::new(),
            queue: Vec::new(),
            adt_cache: HashMap::new(),
            repr_cache: HashMap::new(),
            eq_cache: HashMap::new(),
            wrappers: HashMap::new(),
            st: State::new(HashMap::new()),
        };

        for s in items.structs {
            ck.check_type_name_free(&s.name, s.line, s.col)?;
            ck.adts.insert(
                s.name.clone(),
                Rc::new(AdtDecl { name: s.name, generics: s.generics, kind: AdtKind::Struct(s.fields) }),
            );
        }
        for e in items.enums {
            ck.check_type_name_free(&e.name, e.line, e.col)?;
            if e.name == "Option" || e.name == "Result" {
                for (i, v) in e.variants.iter().enumerate() {
                    ck.global_variants.insert(v.name.clone(), (e.name.clone(), i));
                }
            }
            ck.adts.insert(
                e.name.clone(),
                Rc::new(AdtDecl { name: e.name, generics: e.generics, kind: AdtKind::Enum(e.variants) }),
            );
        }
        // variants with a unique name can be used without their enum prefix
        let mut seen: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        for (en, d) in &ck.adts {
            if let AdtKind::Enum(vs) = &d.kind {
                for (i, v) in vs.iter().enumerate() {
                    seen.entry(v.name.clone()).or_default().push((en.clone(), i));
                }
            }
        }
        for (name, v) in seen {
            if v.len() == 1 && !ck.global_variants.contains_key(&name) {
                ck.global_variants.insert(name, v[0].clone());
            }
        }
        for t in items.traits {
            if ck.traits.contains_key(&t.name) {
                return err(t.line, t.col, format!("trait '{}' is defined twice", t.name));
            }
            ck.traits.insert(t.name.clone(), t);
        }
        for f in items.fns {
            if ck.free_fns.contains_key(&f.name) {
                return err(f.line, f.col, format!("function '{}' is defined twice", f.name));
            }
            let id = ck.fns.len();
            ck.free_fns.insert(f.name.clone(), id);
            let generics = f.generics.clone();
            let is_prelude = (f.line >> 20) == 1;
            ck.fns.push(FnDecl { item: f, impl_id: None, n_impl_generics: 0, generics, is_prelude });
        }
        for im in items.impls {
            ck.add_impl(im)?;
        }
        for c in items.consts {
            if ck.consts.contains_key(&c.name) {
                return err(c.line, c.col, format!("constant '{}' is defined twice", c.name));
            }
            ck.consts.insert(c.name.clone(), c);
        }
        Ok(ck)
    }

    fn check_type_name_free(&self, name: &str, line: u32, col: u32) -> Result<()> {
        if BUILTIN_TYPE_NAMES.contains(&name) {
            return err(line, col, format!("'{name}' is a built-in type name"));
        }
        if self.adts.contains_key(name) {
            return err(line, col, format!("type '{name}' is defined twice"));
        }
        Ok(())
    }

    fn add_impl(&mut self, im: ImplItem) -> Result<()> {
        let impl_id = self.impls.len();
        let is_prelude = (im.line >> 20) == 1;
        let mut methods: HashMap<String, usize> = HashMap::new();
        let mut items: Vec<FnItem> = im.methods.clone();

        if let Some((tn, tl, tc)) = &im.trait_name {
            let Some(tr) = self.traits.get(tn).cloned() else {
                return err(*tl, *tc, format!("unknown trait '{tn}'"));
            };
            for tm in &tr.methods {
                let defined = items.iter().any(|m| m.name == tm.name);
                if !defined {
                    if tm.body.is_some() {
                        items.push(tm.clone()); // default method
                    } else {
                        return err(
                            im.line,
                            im.col,
                            format!("impl of trait '{tn}' is missing method '{}'", tm.name),
                        );
                    }
                }
            }
            for m in &items {
                if !tr.methods.iter().any(|t| t.name == m.name) {
                    return err(m.line, m.col, format!("method '{}' is not part of trait '{tn}'", m.name));
                }
            }
        }

        for m in items {
            if methods.contains_key(&m.name) {
                return err(m.line, m.col, format!("method '{}' is defined twice in this impl", m.name));
            }
            let id = self.fns.len();
            let mut generics = im.generics.clone();
            generics.extend(m.generics.iter().cloned());
            methods.insert(m.name.clone(), id);
            self.fns.push(FnDecl {
                item: m,
                impl_id: Some(impl_id),
                n_impl_generics: im.generics.len(),
                generics,
                is_prelude,
            });
        }
        self.impls.push(ImplDecl {
            generics: im.generics,
            self_ty: im.self_ty,
            trait_name: im.trait_name.map(|t| t.0),
            methods,
        });
        Ok(())
    }

    // --------------------------------------------------------- inference

    pub fn fresh(&mut self) -> Ty {
        let id = self.st.vars.len() as u32;
        self.st.vars.push(None);
        Ty::Var(id)
    }

    pub fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.st.vars[v as usize] {
                Some(b) => t = b.clone(),
                None => break,
            }
        }
        t
    }

    pub fn deep(&self, t: &Ty) -> Ty {
        match self.shallow(t) {
            Ty::Array(x) => Ty::Array(Box::new(self.deep(&x))),
            Ty::List(x) => Ty::List(Box::new(self.deep(&x))),
            Ty::Map(k, v) => Ty::Map(Box::new(self.deep(&k)), Box::new(self.deep(&v))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|x| self.deep(x)).collect()),
            Ty::Fn(ps, r) => Ty::Fn(ps.iter().map(|x| self.deep(x)).collect(), Box::new(self.deep(&r))),
            Ty::Adt(n, args) => Ty::Adt(n, args.iter().map(|x| self.deep(x)).collect()),
            other => other,
        }
    }

    fn occurs(&self, v: u32, t: &Ty) -> bool {
        match self.shallow(t) {
            Ty::Var(w) => v == w,
            Ty::Array(x) | Ty::List(x) => self.occurs(v, &x),
            Ty::Map(k, x) => self.occurs(v, &k) || self.occurs(v, &x),
            Ty::Tuple(ts) => ts.iter().any(|x| self.occurs(v, x)),
            Ty::Fn(ps, r) => ps.iter().any(|x| self.occurs(v, x)) || self.occurs(v, &r),
            Ty::Adt(_, args) => args.iter().any(|x| self.occurs(v, x)),
            _ => false,
        }
    }

    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (a, b) {
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), t) | (t, Ty::Var(x)) => {
                if t == Ty::Never {
                    return true;
                }
                if self.occurs(x, &t) {
                    return false;
                }
                self.st.vars[x as usize] = Some(t);
                true
            }
            (Ty::Never, _) | (_, Ty::Never) => true,
            (Ty::Array(x), Ty::Array(y)) | (Ty::List(x), Ty::List(y)) => self.unify(&x, &y),
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) => self.unify(&k1, &k2) && self.unify(&v1, &v2),
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Fn(p1, r1), Ty::Fn(p2, r2)) => {
                p1.len() == p2.len() && p1.iter().zip(p2.iter()).all(|(x, y)| self.unify(x, y)) && self.unify(&r1, &r2)
            }
            (Ty::Adt(n1, a1), Ty::Adt(n2, a2)) => {
                n1 == n2 && a1.len() == a2.len() && a1.iter().zip(a2.iter()).all(|(x, y)| self.unify(x, y))
            }
            (x, y) => x == y,
        }
    }

    /// Unify, undoing any partial bindings on failure.
    pub fn try_unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let snap = self.st.vars.clone();
        if self.unify(a, b) {
            true
        } else {
            self.st.vars = snap;
            false
        }
    }

    // ------------------------------------------------------------- types

    pub fn resolve_ty(&mut self, te: &TypeExpr) -> Result<Ty> {
        match &te.kind {
            TyKind::Infer => Ok(self.fresh()),
            TyKind::Array(inner) => Ok(Ty::Array(Box::new(self.resolve_ty(inner)?))),
            TyKind::Tuple(ts) => {
                let mut out = Vec::new();
                for t in ts {
                    out.push(self.resolve_ty(t)?);
                }
                Ok(Ty::Tuple(out))
            }
            TyKind::Fn(ps, r) => {
                let mut out = Vec::new();
                for t in ps {
                    out.push(self.resolve_ty(t)?);
                }
                Ok(Ty::Fn(out, Box::new(self.resolve_ty(r)?)))
            }
            TyKind::Named(name, args) => {
                if args.is_empty() {
                    if let Some(t) = self.st.env.get(name) {
                        return Ok(t.clone());
                    }
                }
                let mut targs = Vec::new();
                for a in args {
                    targs.push(self.resolve_ty(a)?);
                }
                let need = |n: usize, targs: &Vec<Ty>| -> Result<()> {
                    if targs.len() != n {
                        err(te.line, te.col, format!("type '{name}' takes {n} type argument(s), but {} were given", targs.len()))
                    } else {
                        Ok(())
                    }
                };
                match name.as_str() {
                    "int" => {
                        need(0, &targs)?;
                        Ok(Ty::Int)
                    }
                    "float" => {
                        need(0, &targs)?;
                        Ok(Ty::Float)
                    }
                    "bool" => {
                        need(0, &targs)?;
                        Ok(Ty::Bool)
                    }
                    "string" => {
                        need(0, &targs)?;
                        Ok(Ty::Str)
                    }
                    "void" => {
                        need(0, &targs)?;
                        Ok(Ty::Void)
                    }
                    "List" => {
                        need(1, &targs)?;
                        Ok(Ty::List(Box::new(targs.remove(0))))
                    }
                    "Map" => {
                        need(2, &targs)?;
                        let v = targs.pop().unwrap();
                        let k = targs.pop().unwrap();
                        Ok(Ty::Map(Box::new(k), Box::new(v)))
                    }
                    _ => {
                        if let Some(d) = self.adts.get(name).cloned() {
                            need(d.generics.len(), &targs)?;
                            Ok(Ty::Adt(name.clone(), targs))
                        } else {
                            err(te.line, te.col, format!("unknown type '{name}'"))
                        }
                    }
                }
            }
        }
    }

    pub fn with_env<T>(&mut self, env: HashMap<String, Ty>, f: impl FnOnce(&mut Self) -> T) -> T {
        let old = std::mem::replace(&mut self.st.env, env);
        let r = f(self);
        self.st.env = old;
        r
    }

    /// Field / payload types of an ADT type (its arguments may contain variables).
    pub fn adt_info(&mut self, ty: &Ty) -> Result<AdtInfo> {
        let Ty::Adt(name, args) = ty else { panic!("adt_info on non-ADT {ty:?}") };
        let decl = self.adts.get(name).cloned().expect("known ADT");
        let mut env = HashMap::new();
        for (g, a) in decl.generics.iter().zip(args) {
            env.insert(g.name.clone(), a.clone());
        }
        self.with_env(env, |s| match &decl.kind {
            AdtKind::Struct(fields) => {
                let mut out = Vec::new();
                for (n, te) in fields {
                    out.push((n.clone(), s.resolve_ty(te)?));
                }
                Ok(AdtInfo::Struct { name: name.clone(), fields: out })
            }
            AdtKind::Enum(vs) => {
                let mut out = Vec::new();
                for v in vs {
                    let mut fs = Vec::new();
                    for te in &v.fields {
                        fs.push(s.resolve_ty(te)?);
                    }
                    out.push((v.name.clone(), fs));
                }
                Ok(AdtInfo::Enum { name: name.clone(), variants: out })
            }
        })
    }

    pub fn fresh_adt(&mut self, name: &str) -> Ty {
        let n = self.adts[name].generics.len();
        let args = (0..n).map(|_| self.fresh()).collect();
        Ty::Adt(name.to_string(), args)
    }

    // ------------------------------------------------------- impl lookup

    /// Try to match impl `impl_id` against `ty`; on success returns the impl's type arguments.
    fn match_impl(&mut self, impl_id: usize, ty: &Ty) -> Option<Vec<Ty>> {
        let snap = self.st.vars.clone();
        let generics = self.impls[impl_id].generics.clone();
        let vars: Vec<Ty> = generics.iter().map(|_| self.fresh()).collect();
        let mut env = HashMap::new();
        for (g, v) in generics.iter().zip(&vars) {
            env.insert(g.name.clone(), v.clone());
        }
        let te = self.impls[impl_id].self_ty.clone();
        let pat = self.with_env(env, |s| s.resolve_ty(&te));
        let ok = match pat {
            Ok(p) => self.unify(&p, ty),
            Err(_) => false,
        };
        if ok {
            Some(vars)
        } else {
            self.st.vars = snap;
            None
        }
    }

    pub fn find_method(&mut self, ty: &Ty, name: &str) -> Option<(usize, Vec<Ty>)> {
        for impl_id in 0..self.impls.len() {
            if let Some(&decl) = self.impls[impl_id].methods.get(name) {
                if let Some(vars) = self.match_impl(impl_id, ty) {
                    return Some((decl, vars));
                }
            }
        }
        None
    }

    pub fn implements(&mut self, ty: &Ty, trait_name: &str) -> bool {
        for impl_id in 0..self.impls.len() {
            if self.impls[impl_id].trait_name.as_deref() == Some(trait_name) {
                let snap = self.st.vars.clone();
                if self.match_impl(impl_id, ty).is_some() {
                    self.st.vars = snap;
                    return true;
                }
            }
        }
        false
    }

    /// Instantiate a declaration's signature with the impl's type arguments and fresh variables
    /// for its own generics. Returns (all type args, parameter types incl. self, return type).
    pub fn decl_sig(&mut self, decl: usize, impl_vars: Vec<Ty>) -> Result<(Vec<Ty>, Vec<Ty>, Ty)> {
        let generics = self.fns[decl].generics.clone();
        let mut targs = impl_vars;
        while targs.len() < generics.len() {
            let v = self.fresh();
            targs.push(v);
        }
        let item = self.fns[decl].item.clone();
        let impl_id = self.fns[decl].impl_id;
        let mut env = HashMap::new();
        for (g, t) in generics.iter().zip(&targs) {
            env.insert(g.name.clone(), t.clone());
        }
        let self_te = impl_id.map(|i| self.impls[i].self_ty.clone());
        let r = self.with_env(env, |s| -> Result<(Vec<Ty>, Ty)> {
            if let Some(te) = &self_te {
                let st = s.resolve_ty(te)?;
                s.st.env.insert("Self".into(), st);
            }
            let mut ps = Vec::new();
            for p in &item.params {
                match &p.ty {
                    Some(te) => ps.push(s.resolve_ty(te)?),
                    None => match s.st.env.get("Self") {
                        Some(t) => ps.push(t.clone()),
                        None => return err(p.line, p.col, "`self` is only allowed in methods"),
                    },
                }
            }
            let ret = s.resolve_ty(&item.ret)?;
            Ok((ps, ret))
        })?;
        Ok((targs, r.0, r.1))
    }

    // ------------------------------------------------------- instances

    pub fn instance(&mut self, decl: usize, targs: Vec<Ty>) -> usize {
        let key = (decl, targs.clone());
        if let Some(&i) = self.inst.get(&key) {
            return i;
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.inst.insert(key, idx);
        self.queue.push((decl, targs, idx));
        idx
    }

    fn check_instance(&mut self, decl: usize, targs: Vec<Ty>, idx: usize) -> Result<()> {
        let item = self.fns[decl].item.clone();
        let generics = self.fns[decl].generics.clone();
        let impl_id = self.fns[decl].impl_id;
        let mut env = HashMap::new();
        for (g, t) in generics.iter().zip(&targs) {
            env.insert(g.name.clone(), t.clone());
        }
        self.st = State::new(env);
        if let Some(i) = impl_id {
            let te = self.impls[i].self_ty.clone();
            let st = self.resolve_ty(&te)?;
            self.st.env.insert("Self".into(), st);
        }
        // trait bounds on type parameters
        for (g, t) in generics.iter().zip(&targs) {
            for b in &g.bounds {
                if !self.traits.contains_key(b) {
                    return err(item.line, item.col, format!("unknown trait '{b}'"));
                }
                if !self.implements(t, b) {
                    return err(
                        item.line,
                        item.col,
                        format!("type '{}' does not implement trait '{b}' (required by `{}: {b}` on '{}')", t.display(), g.name, item.name),
                    );
                }
            }
        }
        let ret = self.resolve_ty(&item.ret)?;
        let mut ctx = FnCtx::new(ret.clone(), false);
        let mut params = Vec::new();
        for p in &item.params {
            let ty = match &p.ty {
                Some(te) => self.resolve_ty(te)?,
                None => match self.st.env.get("Self") {
                    Some(t) => t.clone(),
                    None => return err(p.line, p.col, "`self` is only allowed in methods"),
                },
            };
            if ctx.scopes[0].contains_key(&p.name) {
                return err(p.line, p.col, format!("parameter '{}' is declared twice", p.name));
            }
            let id = ctx.var_tys.len();
            ctx.var_tys.push(ty);
            ctx.scopes[0].insert(p.name.clone(), id);
            params.push(id);
        }
        self.st.ctxs.push(ctx);
        let body_ast = item.body.as_ref().expect("instantiated functions have bodies");
        let body = self.check_stmts(body_ast)?;
        let ctx = self.st.ctxs.pop().unwrap();
        if ret != Ty::Void && !returns_stmts(&body) {
            return err(
                item.line,
                item.col,
                format!("function '{}' may reach its end without returning a {} value", item.name, ret.display()),
            );
        }
        let mut name = item.name.clone();
        if !targs.is_empty() {
            name.push_str(&format!("<{}>", targs.iter().map(|t| t.display()).collect::<Vec<_>>().join(",")));
        }
        let f = TFunc { name, params, ret, body, var_tys: ctx.var_tys };
        self.finish_job(idx, f)
    }

    fn check_main(&mut self, stmts: &[Stmt], idx: usize) -> Result<()> {
        self.st = State::new(HashMap::new());
        self.st.ctxs.push(FnCtx::new(Ty::Void, false));
        let body = self.check_stmts_noscope(stmts)?;
        let ctx = self.st.ctxs.pop().unwrap();
        let f = TFunc { name: "__main".into(), params: vec![], ret: Ty::Void, body, var_tys: ctx.var_tys };
        self.finish_job(idx, f)
    }

    /// Resolve inference variables, lower deferred nodes, and store the function.
    fn finish_job(&mut self, idx: usize, mut f: TFunc) -> Result<()> {
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        let lambdas = std::mem::take(&mut self.st.lambdas);
        for l in lambdas {
            let mut lf = self.funcs[l].take().expect("lambda body");
            self.zonk_func(&mut lf)?;
            self.funcs[l] = Some(lf);
        }
        Ok(())
    }

    // ------------------------------------------------------------ scopes

    pub fn ctx(&mut self) -> &mut FnCtx {
        self.st.ctxs.last_mut().expect("function context")
    }

    pub fn push_scope(&mut self) {
        self.ctx().scopes.push(HashMap::new());
    }
    pub fn pop_scope(&mut self) {
        self.ctx().scopes.pop();
    }

    pub fn new_var(&mut self, ty: Ty) -> usize {
        let c = self.ctx();
        c.var_tys.push(ty);
        c.var_tys.len() - 1
    }

    pub fn declare(&mut self, name: &str, ty: Ty, line: u32, col: u32) -> Result<usize> {
        let c = self.ctx();
        for s in &c.scopes {
            if s.contains_key(name) {
                let same = c.scopes.last().unwrap().contains_key(name);
                return err(
                    line,
                    col,
                    if same {
                        format!("'{name}' is already declared in this scope")
                    } else {
                        format!("'{name}' shadows a variable from an enclosing scope; pick another name")
                    },
                );
            }
        }
        let id = self.new_var(ty);
        self.ctx().scopes.last_mut().unwrap().insert(name.to_string(), id);
        Ok(id)
    }

    /// Find a variable, threading captures through enclosing lambdas.
    pub fn lookup_var(&mut self, name: &str) -> Option<(usize, Ty)> {
        let top = self.st.ctxs.len() - 1;
        let mut found = None;
        for l in (0..=top).rev() {
            let c = &self.st.ctxs[l];
            if let Some(id) = c.scopes.iter().rev().find_map(|s| s.get(name).copied()) {
                found = Some((l, id));
                break;
            }
            if let Some(&id) = c.cap_names.get(name) {
                found = Some((l, id));
                break;
            }
        }
        let (l, mut id) = found?;
        let ty = self.st.ctxs[l].var_tys[id].clone();
        for j in l + 1..=top {
            let c = &mut self.st.ctxs[j];
            let new_id = c.var_tys.len();
            c.var_tys.push(ty.clone());
            c.captures.push(Capture { outer_id: id, local_id: new_id, ty: ty.clone() });
            c.cap_names.insert(name.to_string(), new_id);
            c.captured_ids.insert(new_id);
            id = new_id;
        }
        Some((id, ty))
    }
}

/// Does executing these statements always end in a `return` (or a diverging call)?
pub fn returns_stmts(stmts: &[TStmt]) -> bool {
    stmts.iter().any(returns_stmt)
}

fn returns_stmt(s: &TStmt) -> bool {
    match s {
        TStmt::Return(_) => true,
        TStmt::Expr(e) => returns_expr(e),
        TStmt::While(c, body) => matches!(c.kind, TK::Bool(true)) && !has_break(body),
        _ => false,
    }
}

pub fn returns_expr(e: &TExpr) -> bool {
    if e.ty == Ty::Never {
        return true;
    }
    match &e.kind {
        TK::If(_, a, b) => returns_expr(a) && returns_expr(b),
        TK::Match { arms, .. } => !arms.is_empty() && arms.iter().all(|a| returns_expr(&a.body)),
        TK::Block(stmts, v) => returns_stmts(stmts) || returns_expr(v),
        _ => false,
    }
}

fn has_break(stmts: &[TStmt]) -> bool {
    stmts.iter().any(|s| match s {
        TStmt::Break => true,
        TStmt::Expr(e) => expr_has_break(e),
        _ => false,
    })
}

fn expr_has_break(e: &TExpr) -> bool {
    match &e.kind {
        TK::If(_, a, b) => expr_has_break(a) || expr_has_break(b),
        TK::Match { arms, .. } => arms.iter().any(|a| expr_has_break(&a.body)),
        TK::Block(stmts, v) => has_break(stmts) || expr_has_break(v),
        _ => false,
    }
}

/// Entry point: check a parsed program (prelude and imports already merged).
pub fn check_program(prog: Program_) -> Result<crate::hir::Program> {
    let mut ck = Checker::new(prog.items)?;

    let main_idx = ck.funcs.len();
    ck.funcs.push(None);
    ck.check_main(&prog.main, main_idx)?;

    // check every non-generic user function eagerly so errors in unused code surface
    for d in 0..ck.fns.len() {
        let decl = &ck.fns[d];
        if !decl.is_prelude && decl.generics.is_empty() && decl.item.body.is_some() {
            if decl.item.params.iter().any(|p| p.ty.is_none()) && decl.impl_id.is_none() {
                continue;
            }
            ck.instance(d, vec![]);
        }
    }
    while let Some((decl, targs, idx)) = ck.queue.pop() {
        ck.check_instance(decl, targs, idx)?;
    }

    let funcs: Vec<TFunc> = ck.funcs.into_iter().map(|f| f.expect("every function body is checked")).collect();
    Ok(crate::hir::Program { funcs, main: main_idx, adts: ck.adt_cache })
}

pub type Program_ = crate::ast::Program;
