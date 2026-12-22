//! Generic constraints: `T extends Number & Comparable<T>` (also `implements`, or the older
//! `T: A + B`). A bound is
//!   * a built-in: `Number` (int, float, sized ints, f32, quantities with units, and number-like
//!     types such as `Dual` / `Var` that numbers convert to), `Integer` (int and sized ints),
//!     `Ordered` (numbers, char, string, and types with a `cmp(self, T) -> int` method);
//!   * a `trait` (the type needs an `impl Trait for Type`);
//!   * an interface or class (the type must implement / extend it; generic arguments may mention
//!     the type parameters, as in `Comparable<T>`).
//! Generics are monomorphized, so inside the body the bound's methods (and operators, for
//! `Number`) are simply those of the concrete type; the bound states the requirement up front
//! and is checked at each instantiation, where a violation is reported at the call site.

use super::*;

const BUILTIN_BOUNDS: &[&str] = &["Number", "Numeric", "Integer", "Ordered"];

impl Checker {
    /// Check the bounds of `generics` against concrete `targs` (`what`: the generic's name).
    pub fn check_bounds(&mut self, generics: &[GenericParam], targs: &[Ty], what: &str, line: u32, col: u32) -> Result<()> {
        if generics.iter().all(|g| g.bound_types.is_empty()) {
            return Ok(());
        }
        let env: HashMap<String, Ty> = generics.iter().zip(targs).map(|(g, t)| (g.name.clone(), t.clone())).collect();
        for (g, t) in generics.iter().zip(targs) {
            for bte in &g.bound_types {
                let bound_txt = bound_text(bte);
                if let Some(why) = self.violates(t, bte, &env)? {
                    return err(
                        line,
                        col,
                        format!("type '{}' does not satisfy the bound `{} extends {bound_txt}` of '{what}': {why}", self.show(t), g.name),
                    );
                }
            }
        }
        Ok(())
    }

    /// Why `t` does not satisfy bound `bte` (None: it does).
    fn violates(&mut self, t: &Ty, bte: &TypeExpr, env: &HashMap<String, Ty>) -> Result<Option<String>> {
        let TyKind::Named(name, args) = &bte.kind else {
            return err(bte.line, bte.col, "a bound must be a trait, an interface, a class or Number / Integer / Ordered");
        };
        let t = self.deep(t);
        let t = match t {
            Ty::Nullable(x) => super::nulls::uncell(*x),
            t => t,
        };
        if args.is_empty() && BUILTIN_BOUNDS.contains(&name.as_str()) && !self.adts.contains_key(name) {
            let ok = match name.as_str() {
                "Integer" => matches!(t, Ty::Int | Ty::Sized(_)),
                "Ordered" => t.is_numeric() || matches!(t, Ty::Char | Ty::Str) || self.find_method(&t, "cmp").is_some(),
                _ => self.is_number_like(&t),
            };
            return Ok((!ok).then(|| match name.as_str() {
                "Integer" => "it is not an integer type".to_string(),
                "Ordered" => "it cannot be compared with < (give it a `int cmp(self, Other o)` method)".to_string(),
                _ => "it is not a number type (int, float, sized integers, f32, quantities, Dual, Var)".to_string(),
            }));
        }
        if args.is_empty() && self.traits.contains_key(name) {
            return Ok((!self.implements(&t, name)).then(|| format!("it does not implement trait '{name}' (no `impl {name} for {}`)", self.show(&t))));
        }
        if self.adts.contains_key(name) {
            let bt = self.with_env(env.clone(), |s| s.resolve_ty(bte))?;
            let ok = self.try_unify(&t, &bt) || self.is_subtype(&t, &bt) || self.boxes_to(&t, &bt);
            let rel = if self.is_iface(name) { "implement" } else { "extend" };
            return Ok((!ok).then(|| format!("it does not {rel} {}", self.show(&bt))));
        }
        err(bte.line, bte.col, format!("unknown bound '{name}': expected a trait, an interface, a class, Number, Integer or Ordered"))
    }

    /// Numbers and types numbers convert to (`__lift_<Type>` in the standard library).
    pub fn is_number_like(&self, t: &Ty) -> bool {
        match t {
            Ty::Int | Ty::Float | Ty::Sized(_) | Ty::F32 | Ty::Unit(_) => true,
            Ty::Adt(n, a) if a.is_empty() => self.free_fns.contains_key(&format!("__lift_{n}")),
            _ => false,
        }
    }

    /// Bounds of function declaration `decl` (impl generics then its own) at a call site.
    pub fn check_decl_bounds(&mut self, decl: usize, targs: &[Ty], line: u32) -> Result<()> {
        if !self.bounds_done.insert((decl, targs.to_vec())) {
            return Ok(());
        }
        let generics = self.fns[decl].generics.clone();
        let name = self.fns[decl].item.name.clone();
        self.check_bounds(&generics, targs, &name, line, 1)
    }

    /// Bounds of a generic struct / class / enum / interface, once its arguments are concrete.
    pub fn check_adt_bounds(&mut self, t: &Ty) -> Result<()> {
        let Ty::Adt(n, args) = t else { return Ok(()) };
        let Some(d) = self.adts.get(n).cloned() else { return Ok(()) };
        self.check_bounds(&d.generics, args, n, self.st.zline, 1)
    }

    /// Declared bounds must name something that exists (checked once per declaration).
    pub fn check_bound_names(&mut self, generics: &[GenericParam]) -> Result<()> {
        for g in generics {
            for b in &g.bound_types {
                if let TyKind::Named(n, _) = &b.kind {
                    if !(BUILTIN_BOUNDS.contains(&n.as_str()) || self.traits.contains_key(n) || self.adts.contains_key(n)) {
                        return err(b.line, b.col, format!("unknown bound '{n}': expected a trait, an interface, a class, Number, Integer or Ordered"));
                    }
                }
            }
        }
        Ok(())
    }
}

fn bound_text(t: &TypeExpr) -> String {
    match &t.kind {
        TyKind::Named(n, a) if a.is_empty() => n.clone(),
        TyKind::Named(n, a) => format!("{n}<{}>", a.iter().map(bound_text).collect::<Vec<_>>().join(", ")),
        _ => "?".into(),
    }
}
