//! Classes, interfaces, inheritance and virtual dispatch.
//!
//! A class instance is a heap object `[vtable, field0, field1, ...]`; a subclass keeps its
//! parent's fields as a prefix, so an up-cast is free. Every virtual method gets a global
//! *slot*; each live class has a vtable mapping slots to the function implementing them.

use super::expr::{bx, mk};
use super::*;

impl Checker {
    // ----------------------------------------------------------- name level

    pub fn is_class(&self, name: &str) -> bool {
        matches!(self.adts.get(name).map(|d| &d.kind), Some(AdtKind::Class(_)))
    }
    pub fn is_iface(&self, name: &str) -> bool {
        matches!(self.adts.get(name).map(|d| &d.kind), Some(AdtKind::Interface(_)))
    }
    pub fn is_struct_like(&self, name: &str) -> bool {
        matches!(self.adts.get(name).map(|d| &d.kind), Some(AdtKind::Struct(_) | AdtKind::Class(_)))
    }
    pub fn is_class_ty(&self, t: &Ty) -> bool {
        matches!(t, Ty::Adt(n, _) if self.is_class(n) || self.is_iface(n))
    }

    fn te_name(te: &TypeExpr) -> Option<String> {
        match &te.kind {
            TyKind::Named(n, _) => Some(n.clone()),
            _ => None,
        }
    }

    pub fn parent_name(&self, name: &str) -> Option<String> {
        match &self.adts.get(name)?.kind {
            AdtKind::Class(c) => c.parent.as_ref().and_then(Self::te_name),
            _ => None,
        }
    }

    /// the class followed by its ancestors
    pub fn class_chain(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_string()];
        let mut cur = self.parent_name(name);
        while let Some(p) = cur {
            if out.contains(&p) {
                break;
            }
            cur = self.parent_name(&p);
            out.push(p);
        }
        out
    }

    /// the interface and every interface it extends
    pub fn iface_closure(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_string()];
        let mut i = 0;
        while i < out.len() {
            if let Some(AdtKind::Interface(d)) = self.adts.get(&out[i]).map(|d| &d.kind) {
                for e in &d.extends {
                    if let Some(n) = Self::te_name(e) {
                        if !out.contains(&n) {
                            out.push(n);
                        }
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// every interface a class implements (through its whole chain)
    pub fn all_ifaces_of_class(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in self.class_chain(name) {
            if let Some(AdtKind::Class(cd)) = self.adts.get(&c).map(|d| &d.kind) {
                for i in &cd.interfaces {
                    if let Some(n) = Self::te_name(i) {
                        for x in self.iface_closure(&n) {
                            if !out.contains(&x) {
                                out.push(x);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// The type itself and every class and interface type it is one of, with their type arguments:
    /// `Names` that implements `Sorted<string>` gives `Names`, `Sorted<string>`, `Container<string>`.
    pub fn conformed(&mut self, ty: &Ty) -> Vec<Ty> {
        let mut out = vec![self.deep(ty)];
        let mut i = 0;
        while i < out.len() {
            let Ty::Adt(name, args) = out[i].clone() else { break };
            i += 1;
            let Some(d) = self.adts.get(&name).cloned() else { continue };
            let above: Vec<TypeExpr> = match &d.kind {
                AdtKind::Class(cd) => cd.parent.iter().chain(&cd.interfaces).cloned().collect(),
                AdtKind::Interface(id) => id.extends.clone(),
                _ => continue,
            };
            let env: HashMap<String, Ty> = d.generics.iter().map(|g| g.name.clone()).zip(args).collect();
            for te in above {
                // (a type that inherits from itself with ever larger arguments has no end)
                let seen = out.iter().filter(|t| matches!(t, Ty::Adt(n, _) if Some(n) == Self::te_name(&te).as_ref())).count();
                if seen >= 16 {
                    continue;
                }
                if let Ok(t) = self.with_env(env.clone(), |s| s.resolve_ty(&te)) {
                    if !out.contains(&t) {
                        out.push(t);
                    }
                }
            }
        }
        out
    }

    /// Does a class or interface that is an `iface` by name agree with the type arguments of `to`?
    fn iface_args_match(&mut self, from: &Ty, iface: &str, to: &Ty) -> bool {
        self.conformed(from).iter().any(|t| matches!(t, Ty::Adt(n, _) if n == iface) && self.try_unify(t, to))
    }

    pub fn name_conforms(&self, sub: &str, sup: &str) -> bool {
        if sub == sup {
            return true;
        }
        if self.is_class(sub) {
            self.class_chain(sub).iter().any(|c| c == sup) || self.all_ifaces_of_class(sub).iter().any(|c| c == sup)
        } else if self.is_iface(sub) {
            self.iface_closure(sub).iter().any(|c| c == sup)
        } else {
            false
        }
    }

    /// The global variable behind `Class.field` (searching parent classes too).
    pub fn static_mangled(&self, class: &str, field: &str) -> Option<String> {
        if self.statics.is_empty() {
            return None;
        }
        self.class_chain(class).into_iter().find_map(|c| self.statics.get(&(c, field.to_string())).cloned())
    }

    /// A bare `name` inside a class method that names one of the class's static fields.
    pub fn static_in_scope(&self, name: &str) -> Option<String> {
        let cls = self.current_class()?;
        self.static_mangled(&cls, name)
    }

    /// `Class.field` where `Class` is a class name (not shadowed by a variable).
    pub fn static_via_class(&mut self, obj: &Expr, field: &str) -> Option<String> {
        let ExprKind::Ident(c) = &obj.kind else { return None };
        if self.lookup_var(c).is_some() || !self.is_class(c) {
            return None;
        }
        self.static_mangled(c, field)
    }

    // ------------------------------------------------ statics of generic classes

    /// The global behind the per-instantiation static `mangled` of `class<args>` (created, with
    /// its initialiser queued for the start of main, on first use).
    pub fn gstatic_global(&mut self, mangled: &str, args: &[Ty], line: u32, col: u32) -> Result<(usize, Ty)> {
        let gs = self.gstatics.get(mangled).cloned().expect("generic static");
        let args: Vec<Ty> = args.iter().map(|a| self.deep(a)).collect();
        if args.len() != gs.generics.len() || args.iter().any(super::zonk::has_var) {
            return err(line, col, format!("cannot tell which instantiation of '{}' the static field '{}' belongs to; write {}<...>.{}", gs.class, gs.field, gs.class, gs.field));
        }
        let key = (mangled.to_string(), args.clone());
        if let Some(&g) = self.gstatic_globals.get(&key) {
            return Ok((g, self.global_tys[g].clone()));
        }
        let env: HashMap<String, Ty> = gs.generics.iter().cloned().zip(args.iter().cloned()).collect();
        let ty = self.with_env(env, |s| s.resolve_ty(&gs.ty))?;
        let ty = self.deep(&ty);
        let g = self.global_tys.len();
        self.global_tys.push(ty.clone());
        self.gstatic_globals.insert(key, g);
        if let Some(m) = &gs.init {
            let cty = Ty::Adt(gs.class.clone(), args.clone());
            let Some((decl, vars)) = self.find_method(&cty, m) else { return err(line, col, "static initialiser not found") };
            let (targs, _, _) = self.decl_sig(decl, vars)?;
            let targs: Vec<Ty> = targs.iter().map(|t| self.deep(t)).collect();
            let idx = self.instance(decl, targs);
            let call = mk(TK::Call(FnRef::Done(idx), vec![]), ty.clone(), line);
            self.gstatic_inits.push(TStmt::SetGlobal(g, call));
        }
        Ok((g, ty))
    }

    /// A per-instantiation static named inside its class: the instantiation is `Self`'s.
    pub fn gstatic_in_scope(&mut self, mangled: &str, line: u32, col: u32) -> Result<(usize, Ty)> {
        let class = self.gstatics[mangled].class.clone();
        let args = match self.st.env.get("Self").map(|t| self.shallow(t)) {
            Some(Ty::Adt(n, a)) if n == class => a,
            _ => vec![],
        };
        self.gstatic_global(mangled, &args, line, col)
    }

    /// `Box<int>.field`: the global holding that static (per-instantiation or shared).
    pub fn static_via_type(&mut self, te: &crate::ast::TypeExpr, field: &str, line: u32, col: u32) -> Result<Option<(usize, Ty)>> {
        let t = self.resolve_ty(te)?;
        let Ty::Adt(c, args) = self.shallow(&t) else { return Ok(None) };
        let Some(m) = self.static_mangled(&c, field) else { return Ok(None) };
        if self.gstatics.contains_key(&m) {
            let owner = self.gstatics[&m].class.clone();
            if owner != c {
                return err(line, col, format!("the static field '{field}' belongs to '{owner}'; write {owner}<...>.{field}"));
            }
            return self.gstatic_global(&m, &args, line, col).map(Some);
        }
        Ok(self.globals.get(&m).map(|&g| (g, self.global_tys[g].clone())))
    }

    pub fn current_class(&self) -> Option<String> {
        match self.st.env.get("Self").map(|t| self.shallow(t)) {
            Some(Ty::Adt(n, _)) if self.is_class(&n) || self.is_iface(&n) => Some(n),
            _ => None,
        }
    }

    // ------------------------------------------------------------ type level

    pub fn parent_ty(&mut self, ty: &Ty) -> Option<Ty> {
        let Ty::Adt(name, args) = self.shallow(ty) else { return None };
        let decl = self.adts.get(&name)?.clone();
        let AdtKind::Class(cd) = &decl.kind else { return None };
        let te = cd.parent.clone()?;
        let mut env = HashMap::new();
        for (g, a) in decl.generics.iter().zip(&args) {
            env.insert(g.name.clone(), a.clone());
        }
        self.with_env(env, |s| s.resolve_ty(&te)).ok()
    }

    pub fn is_subtype(&mut self, from: &Ty, to: &Ty) -> bool {
        let (Ty::Adt(a, _), Ty::Adt(b, _)) = (self.shallow(from), self.shallow(to)) else { return false };
        if a == b {
            return self.try_unify(from, to);
        }
        if self.is_iface(&b) {
            if !((self.is_class(&a) || self.is_iface(&a)) && self.name_conforms(&a, &b)) {
                return false;
            }
            // generic interface: the arguments the class declared must match
            let to_args = match self.shallow(to) {
                Ty::Adt(_, args) => args,
                _ => vec![],
            };
            if to_args.is_empty() {
                return true;
            }
            return self.iface_args_match(from, &b, to);
        }
        if !self.is_class(&a) || !self.is_class(&b) {
            return false;
        }
        let mut cur = self.parent_ty(from);
        while let Some(p) = cur {
            if let Ty::Adt(pn, _) = &p {
                if *pn == b {
                    return self.try_unify(&p, to);
                }
            }
            cur = self.parent_ty(&p);
        }
        false
    }

    /// method declared directly in the impl block of this class / interface
    /// Choose among a class's constructors by argument count.
    pub fn pick_ctor(&mut self, ty: &Ty, nargs: usize) -> Option<(usize, Vec<Ty>)> {
        let mut found: Vec<(usize, Vec<Ty>)> = Vec::new();
        let mut i = 0;
        loop {
            let name = if i == 0 { "__init".to_string() } else { format!("__init{i}") };
            match self.own_method(ty, &name) {
                Some(m) => found.push(m),
                None => break,
            }
            i += 1;
        }
        if found.len() == 1 {
            return found.pop();
        }
        for (decl, vars) in found {
            let ps = &self.fns[decl].item.params[1..];
            let required = ps.iter().filter(|p| p.default.is_none() && !p.variadic).count();
            let max = if ps.iter().any(|p| p.variadic) { usize::MAX } else { ps.len() };
            if nargs >= required && nargs <= max {
                return Some((decl, vars));
            }
        }
        None
    }

    pub fn own_method(&mut self, ty: &Ty, name: &str) -> Option<(usize, Vec<Ty>)> {
        for impl_id in 0..self.impls.len() {
            if let Some(&decl) = self.impls[impl_id].methods.get(name) {
                if let Some(vars) = self.match_impl_pub(impl_id, ty) {
                    return Some((decl, vars));
                }
            }
        }
        None
    }

    /// method lookup through the inheritance chain and implemented interfaces
    pub fn find_method_inherited(&mut self, ty: &Ty, name: &str) -> Option<(usize, Vec<Ty>)> {
        let t = self.shallow(ty);
        let Ty::Adt(n, _) = &t else { return None };
        if self.is_class(n) {
            if let Some(p) = self.parent_ty(&t) {
                if let Some(r) = self.find_method_exact(&p, name) {
                    return Some(r);
                }
            }
            let ifaces: Vec<String> = match self.adts.get(n).map(|d| d.clone()) {
                Some(d) => match &d.kind {
                    AdtKind::Class(cd) => cd.interfaces.iter().filter_map(Self::te_name).collect(),
                    _ => vec![],
                },
                None => vec![],
            };
            for i in ifaces {
                let generic = self.adts.get(&i).is_some_and(|d| !d.generics.is_empty());
                let it = if generic { self.implemented_iface_ty(&t, &i) } else { Ty::Adt(i, vec![]) };
                if let Some(r) = self.find_method_exact(&it, name) {
                    return Some(r);
                }
            }
        } else if self.is_iface(n) {
            for i in self.conformed(&t).into_iter().skip(1) {
                if let Some(r) = self.own_method(&i, name) {
                    return Some(r);
                }
            }
        }
        None
    }

    // -------------------------------------------------------- access control

    pub fn field_owner(&self, class: &str, field: &str) -> Option<(Vis, String)> {
        for c in self.class_chain(class) {
            if let Some(AdtKind::Class(cd)) = self.adts.get(&c).map(|d| &d.kind) {
                if let Some(f) = cd.fields.iter().find(|f| f.name == field) {
                    return Some((f.vis, c));
                }
            }
        }
        None
    }

    pub fn check_access(&self, vis: Vis, owner: &str, what: &str, line: u32, col: u32) -> Result<()> {
        if vis == Vis::Public {
            return Ok(());
        }
        let cur = self.current_class();
        let ok = match (&cur, vis) {
            (Some(c), Vis::Private) => c == owner,
            (Some(c), Vis::Protected) => self.name_conforms(c, owner),
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            let word = if vis == Vis::Private { "private" } else { "protected" };
            err(line, col, format!("{what} is {word} in class '{owner}' and cannot be used here"))
        }
    }

    pub fn decl_owner(&self, decl: usize) -> Option<String> {
        let impl_id = self.fns[decl].impl_id?;
        match &self.impls[impl_id].self_ty.kind {
            TyKind::Named(n, _) if self.is_class(n) || self.is_iface(n) => Some(n.clone()),
            _ => None,
        }
    }

    // ----------------------------------------------------------------- slots

    fn slot_root(&self, cname: &str, m: &str) -> String {
        let declares = |c: &str| -> bool {
            self.class_impl
                .get(c)
                .and_then(|i| self.impls[*i].methods.get(m))
                .map(|d| self.fns[*d].item.mods.vis != Vis::Private)
                .unwrap_or(false)
        };
        let order: Vec<String> =
            if self.is_class(cname) { self.class_chain(cname) } else { self.iface_closure(cname) };
        for c in order.iter().rev() {
            if declares(c) {
                return c.clone();
            }
        }
        cname.to_string()
    }

    /// The vtable slot used to call method `decl` virtually, or None for a static call.
    pub fn virtual_slot(&mut self, decl: usize) -> Option<usize> {
        let d = &self.fns[decl];
        let owner = self.decl_owner(decl)?;
        let it = &d.item;
        if it.name.starts_with("__init")
            || it.mods.is_static
            || it.mods.vis == Vis::Private
            || it.mods.is_final
            || !it.generics.is_empty()
            || it.params.first().map(|p| p.name.as_str()) != Some("self")
        {
            return None;
        }
        let name = it.name.clone();
        let root = self.slot_root(&owner, &name);
        let key = (root, name);
        if let Some(&s) = self.slot_ids.get(&key) {
            return Some(s);
        }
        let s = self.slots.len();
        self.slots.push(key.clone());
        self.slot_ids.insert(key, s);
        Some(s)
    }

    /// Turn a static call into a virtual one when the callee is overridable.
    pub fn maybe_virtual(&mut self, decl: usize, e: TExpr) -> TExpr {
        if let Some(slot) = self.virtual_slot(decl) {
            if let TK::Call(_, args) = e.kind {
                return TExpr { kind: TK::CallVirtual { slot, args }, ty: e.ty, line: e.line };
            }
        }
        e
    }

    // ------------------------------------------------------------ validation

    fn decl_has_body(&self, class: &str, m: &str) -> Option<bool> {
        let d = self.class_impl.get(class).and_then(|i| self.impls[*i].methods.get(m))?;
        Some(self.fns[*d].item.body.is_some())
    }

    pub fn check_classes(&mut self) -> Result<()> {
        let mut names: Vec<String> = self.adts.keys().cloned().collect();
        names.sort();
        for n in names {
            let decl = self.adts[&n].clone();
            match &decl.kind {
                AdtKind::Interface(d) => {
                    for e in &d.extends {
                        match Self::te_name(e) {
                            Some(x) if self.is_iface(&x) => {}
                            _ => super::diag::report(crate::error::FireflyError::new(e.line, e.col, format!("interface '{n}' can only extend interfaces"))),
                        }
                    }
                }
                AdtKind::Class(cd) => {
                    if let Err(e) = self.check_one_class(&n, cd) {
                        super::diag::report(e);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn check_one_class(&mut self, n: &str, cd: &ClassDecl) -> Result<()> {
        let (line, col) = (cd.line, cd.col);
        if let Some(p) = &cd.parent {
            let Some(pn) = Self::te_name(p).filter(|x| self.is_class(x)) else {
                return err(p.line, p.col, format!("class '{n}' can only extend a class (use `implements` for interfaces)"));
            };
            if let Some(AdtKind::Class(pd)) = self.adts.get(&pn).map(|d| &d.kind) {
                if pd.is_final {
                    return err(p.line, p.col, format!("class '{pn}' is final and cannot be extended"));
                }
            }
            if self.class_chain(n).len() > 1 && self.class_chain(n).iter().filter(|c| *c == n).count() > 1 {
                return err(line, col, format!("class '{n}' inherits from itself"));
            }
            if pn == n || self.class_chain(&pn).contains(&n.to_string()) {
                return err(line, col, format!("class '{n}' inherits from itself"));
            }
        }
        for i in &cd.interfaces {
            match Self::te_name(i) {
                Some(x) if self.is_iface(&x) => {}
                _ => return err(i.line, i.col, format!("'{}' is not an interface", i.kind_name())),
            }
        }
        // duplicate fields across the hierarchy
        for f in &cd.fields {
            for anc in self.class_chain(n).into_iter().skip(1) {
                if self.field_owner(&anc, &f.name).is_some() {
                    return err(f.line, f.col, format!("field '{}' is already declared in parent class '{anc}'", f.name));
                }
            }
        }
        // member checks
        let Some(&impl_id) = self.class_impl.get(n) else { return Ok(()) };
        let mut mnames: Vec<(String, usize)> = self.impls[impl_id].methods.iter().map(|(k, v)| (k.clone(), *v)).collect();
        mnames.sort();
        let anc_classes: Vec<String> = self.class_chain(n).into_iter().skip(1).collect();
        let ifaces = self.all_ifaces_of_class(n);
        for (m, d) in &mnames {
            if m.starts_with("__init") {
                continue;
            }
            let it = self.fns[*d].item.clone();
            if it.mods.is_abstract && !cd.is_abstract {
                return err(it.line, it.col, format!("class '{n}' has the abstract method '{m}' but is not declared `abstract`"));
            }
            let mut base: Option<usize> = None;
            for a in anc_classes.iter().chain(ifaces.iter()) {
                if let Some(&bd) = self.class_impl.get(a).and_then(|i| self.impls[*i].methods.get(m)) {
                    if self.fns[bd].item.mods.vis != Vis::Private || self.is_iface(a) {
                        if self.fns[bd].item.mods.is_final {
                            return err(it.line, it.col, format!("method '{m}' is final in '{a}' and cannot be overridden"));
                        }
                        base.get_or_insert(bd);
                    }
                }
            }
            if it.mods.is_override && base.is_none() {
                return err(it.line, it.col, format!("method '{m}' is marked `override` but there is nothing to override"));
            }
            if let Some(bd) = base {
                let bi = &self.fns[bd].item;
                let (bp, bs) = (bi.params.len(), bi.mods.is_static);
                if bp != it.params.len() || bs != it.mods.is_static {
                    return err(
                        it.line,
                        it.col,
                        format!("method '{m}' has {} parameter(s) but the method it overrides has {}", it.params.len() - 1, bp - 1),
                    );
                }
                let generic = !cd.generic_free || self.fns[bd].n_impl_generics > 0;
                if !generic {
                    if let (Ok((_, p1, r1)), Ok((_, p2, r2))) = (self.decl_sig(*d, vec![]), self.decl_sig(bd, vec![])) {
                        let same = p1.iter().skip(1).zip(p2.iter().skip(1)).all(|(a, b)| self.deep(a) == self.deep(b))
                            && self.deep(&r1) == self.deep(&r2);
                        if !same {
                            return err(it.line, it.col, format!("method '{m}' does not have the same signature as the method it overrides"));
                        }
                    }
                }
            }
        }
        // every abstract / interface method must be implemented by a concrete class
        if !cd.is_abstract {
            let mut required: Vec<String> = Vec::new();
            for a in self.class_chain(n).iter().chain(ifaces.iter()) {
                if let Some(i) = self.class_impl.get(a) {
                    for (m, d) in &self.impls[*i].methods {
                        if self.fns[*d].item.body.is_none() && !required.contains(m) {
                            required.push(m.clone());
                        }
                    }
                }
            }
            required.sort();
            for m in required {
                let in_class = self.class_chain(n).iter().any(|c| self.decl_has_body(c, &m) == Some(true));
                let in_iface = ifaces.iter().any(|c| self.decl_has_body(c, &m) == Some(true));
                if !in_class && !in_iface {
                    return err(line, col, format!("class '{n}' must implement the abstract method '{m}'"));
                }
            }
        }
        Ok(())
    }

    // ----------------------------------------------------------- construction

    pub fn make_class(&mut self, name: &str, args: &[Arg], hint: Option<&Ty>, line: u32, col: u32) -> Result<TExpr> {
        let abstract_ = matches!(self.adts.get(name).map(|d| &d.kind), Some(AdtKind::Class(c)) if c.is_abstract);
        if abstract_ {
            return err(line, col, format!("cannot create an instance of the abstract class '{name}'"));
        }
        let ty = self.fresh_adt(name);
        if let Some(h) = hint {
            self.try_unify(&ty, h);
        }
        let tmp = self.new_var(ty.clone());
        let Some((decl, vars)) = self.pick_ctor_args(&ty, args, name, line, col)? else {
            return err(line, col, format!("class '{name}' has no constructor taking {} argument(s)", args.len()));
        };
        let owner = self.decl_owner(decl).unwrap_or_default();
        let vis = self.fns[decl].item.mods.vis;
        self.check_access(vis, &owner, &format!("the constructor of '{name}'"), line, col)?;
        let dummy = Expr { kind: ExprKind::Bool(true), line, col };
        let this = mk(TK::Var(tmp), ty.clone(), line);
        let call = self.call_decl(decl, vars, Some(this), args, &dummy, name)?;
        let call = self.after_call(call)?;
        let stmts = vec![TStmt::Let(tmp, Some(mk(TK::ClassAlloc, ty.clone(), line))), TStmt::Expr(call)];
        Ok(mk(TK::Block(stmts, bx(mk(TK::Var(tmp), ty.clone(), line))), ty, line))
    }

    /// A method with `self` and the given return type on a class value, if the class has one.
    pub fn class_method_target(&mut self, ty: &Ty, name: &str, ret: Ty) -> Option<(usize, Vec<Ty>)> {
        let (decl, vars) = self.find_method(ty, name)?;
        if self.fns[decl].item.params.first().map(|p| p.name.as_str()) != Some("self") {
            return None;
        }
        let (targs, ps, r) = self.decl_sig(decl, vars).ok()?;
        if self.deep(&r) != ret || (name == "equals" && ps.len() != 2) || (name != "equals" && ps.len() != 1) {
            return None;
        }
        let targs: Vec<Ty> = targs.iter().map(|t| self.deep(t)).collect();
        Some((decl, targs))
    }

    pub fn build_class_call(&mut self, target: (usize, Vec<Ty>), args: Vec<TExpr>, ret: Ty, line: u32) -> TExpr {
        let (decl, targs) = target;
        if let Some(slot) = self.virtual_slot(decl) {
            return mk(TK::CallVirtual { slot, args }, ret, line);
        }
        let idx = self.instance(decl, targs);
        mk(TK::Call(FnRef::Done(idx), args), ret, line)
    }

    // --------------------------------------------------------------- vtables

    pub fn register_live(&mut self, ty: &Ty) {
        if !self.live_classes.contains(ty) {
            self.live_classes.push(ty.clone());
        }
    }

    fn resolve_impl(&mut self, ty: &Ty, m: &str) -> Option<usize> {
        let mut cur = Some(ty.clone());
        while let Some(c) = cur {
            if let Some((decl, vars)) = self.own_method(&c, m) {
                if self.fns[decl].item.body.is_some() {
                    return self.instance_of(decl, vars);
                }
            }
            cur = self.parent_ty(&c);
        }
        let Ty::Adt(n, _) = ty else { return None };
        for i in self.all_ifaces_of_class(n) {
            let ity = self.implemented_iface_ty(ty, &i);
            if let Some((decl, vars)) = self.own_method(&ity, m) {
                if self.fns[decl].item.body.is_some() {
                    return self.instance_of(decl, vars);
                }
            }
        }
        None
    }

    /// The interface type a concrete class type implements, e.g. `Stack<int>` → `Container<int>`.
    pub fn implemented_iface_ty(&mut self, class_ty: &Ty, iface: &str) -> Ty {
        if let Some(t) = self.conformed(class_ty).into_iter().find(|t| matches!(t, Ty::Adt(n, _) if n == iface)) {
            return t;
        }
        let n = self.adts.get(iface).map(|d| d.generics.len()).unwrap_or(0);
        let args = (0..n).map(|_| self.fresh()).collect();
        Ty::Adt(iface.to_string(), args)
    }

    fn instance_of(&mut self, decl: usize, vars: Vec<Ty>) -> Option<usize> {
        let (targs, _, _) = self.decl_sig(decl, vars).ok()?;
        let targs: Vec<Ty> = targs.iter().map(|t| self.deep(t)).collect();
        Some(self.instance(decl, targs))
    }

    /// Fill vtable entries for every live class and every known slot. Returns true when anything
    /// new was added (which may have queued more functions to check).
    pub fn build_vtables(&mut self) -> bool {
        let mut progress = false;
        let live = self.live_classes.clone();
        for ty in live {
            self.vtables.entry(ty.clone()).or_default();
            let Ty::Adt(cname, _) = &ty else { continue };
            let cname = cname.clone();
            let mut s = 0;
            while s < self.slots.len() {
                if self.vt_done.insert((ty.clone(), s)) {
                    progress = true;
                    let (root, m) = self.slots[s].clone();
                    if self.name_conforms(&cname, &root) {
                        if let Some(f) = self.resolve_impl(&ty, &m) {
                            let t = self.vtables.get_mut(&ty).unwrap();
                            if t.len() <= s {
                                t.resize(s + 1, None);
                            }
                            t[s] = Some(f);
                        }
                    }
                }
                s += 1;
            }
        }
        progress
    }

    /// What `is`, `as` and `catch` can ask an object of this class for: its class, the classes above it and its
    /// interfaces by name, and those with type arguments also with exactly these (`Box<int>` is no `Box<string>`:
    /// their fields hold different things).
    pub fn class_id_list(&mut self, ty: &Ty) -> Vec<i64> {
        let Ty::Adt(cname, _) = ty else { return vec![] };
        let mut ids: Vec<i64> = self.class_chain(cname).iter().map(|c| self.class_ids[c]).collect();
        ids.extend(self.all_ifaces_of_class(cname).iter().map(|i| self.class_ids[i]));
        ids.extend(self.conformed(ty).iter().filter_map(type_args_id));
        ids
    }

    /// The number an object is asked for to know that it is a `t` (see `class_id_list`).
    pub fn class_id(&mut self, t: &Ty) -> Option<i64> {
        let t = self.deep(t);
        let Ty::Adt(n, _) = &t else { return None };
        let by_name = self.class_ids.get(n).copied()?;
        Some(type_args_id(&t).unwrap_or(by_name))
    }
}

/// The number of a class type with type arguments. It comes from the type alone, so that it is the same in every
/// part of a program and in each input of the REPL; those of the names are small numbers.
fn type_args_id(t: &Ty) -> Option<i64> {
    use std::hash::{Hash, Hasher};
    let Ty::Adt(_, args) = t else { return None };
    if args.is_empty() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    Some((h.finish() >> 2 | 1 << 62) as i64)
}

trait KindName {
    fn kind_name(&self) -> String;
}
impl KindName for TypeExpr {
    fn kind_name(&self) -> String {
        match &self.kind {
            TyKind::Named(n, _) => n.clone(),
            _ => "this type".into(),
        }
    }
}
