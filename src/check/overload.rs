//! Function and method overloading.
//!
//! Several free functions, methods or constructors may share a name if their parameter lists
//! differ. Overloaded *methods* are registered under a mangled name `name#types` (the textual
//! parameter types, without `self`), so an override in a subclass matches the overload with the
//! same parameter types and every overload gets its own vtable slot. Overloaded *free functions*
//! keep their name; `fn_overloads` lists their declarations.
//!
//! A call is resolved by arity first (counting defaults, variadics and named arguments), then by
//! the argument types: an exact match costs 0, an implicit conversion (int→float, sized→int,
//! literal retyping, subclass→superclass) costs 1 per argument; a generic candidate loses a tie
//! against a non-generic one. A remaining tie is an "ambiguous call" error listing candidates.

use super::*;

/// What is known about one argument before the overload is chosen.
#[derive(Clone)]
pub enum ArgInfo {
    /// checked type, and whether the argument is a numeric literal
    Typed(Ty, bool),
    /// a lambda with this many parameters (typed only once the parameter types are known)
    Lambda(usize),
    /// not probed (contains a lambda): compatible with anything
    Unknown,
}

/// Textual form of a type expression (used for mangled method names and messages).
pub fn te_text(te: &TypeExpr) -> String {
    match &te.kind {
        TyKind::Named(n, a) if a.is_empty() => n.clone(),
        TyKind::Named(n, a) => format!("{n}<{}>", a.iter().map(te_text).collect::<Vec<_>>().join(",")),
        TyKind::Array(t) => format!("{}[]", te_text(t)),
        TyKind::Fn(ps, r) => format!("fn({})->{}", ps.iter().map(te_text).collect::<Vec<_>>().join(","), te_text(r)),
        TyKind::Unit(d) => format!("float<{}>", crate::hir::unit_label(d)),
        TyKind::Tuple(ts) => format!("({})", ts.iter().map(te_text).collect::<Vec<_>>().join(",")),
        TyKind::Infer => "var".into(),
    }
}

/// Parameter-type text of a declaration, without `self`.
pub fn sig_text(f: &FnItem) -> String {
    f.params.iter().filter(|p| p.ty.is_some()).map(|p| te_text(p.ty.as_ref().unwrap())).collect::<Vec<_>>().join(",")
}

/// `foo#int,float` -> `foo(int, float)`; other names unchanged.
pub fn pretty_name(n: &str) -> String {
    match n.split_once('#') {
        Some((b, s)) => format!("{b}({})", s.replace(',', ", ")),
        None => n.to_string(),
    }
}

pub fn base_name(n: &str) -> &str {
    n.split('#').next().unwrap_or(n)
}

/// Names declared more than once in one scope (free functions; methods of one class/interface/impl).
pub fn overloaded_names(items: &Items) -> (HashSet<String>, HashSet<String>) {
    let dup = |fs: &mut dyn Iterator<Item = &FnItem>| -> Vec<String> {
        let mut seen: HashMap<String, Vec<String>> = HashMap::new();
        for f in fs {
            seen.entry(f.name.clone()).or_default().push(sig_text(f));
        }
        seen.into_iter().filter(|(_, v)| v.len() > 1).map(|(k, _)| k).collect()
    };
    let free: HashSet<String> = dup(&mut items.fns.iter()).into_iter().collect();
    let mut meth: HashSet<String> = HashSet::new();
    for c in &items.classes {
        meth.extend(dup(&mut c.methods.iter()));
    }
    for i in &items.interfaces {
        meth.extend(dup(&mut i.methods.iter()));
    }
    for im in &items.impls {
        if im.trait_name.is_none() {
            meth.extend(dup(&mut im.methods.iter()));
        }
    }
    (free, meth)
}

/// Does this expression contain a lambda anywhere (then it is not probed before resolution)?
pub fn has_lambda(e: &Expr) -> bool {
    let any = |xs: &[Expr]| xs.iter().any(has_lambda);
    let stm = |ss: &[Stmt]| ss.iter().any(stmt_has_lambda);
    match &e.kind {
        ExprKind::Lambda { .. } => true,
        ExprKind::Interp(ps) => ps.iter().any(|p| matches!(p, InterpPart::Expr(x, _) if has_lambda(x))),
        ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Is(x, _) | ExprKind::As(x, _) | ExprKind::Field(x, _) => has_lambda(x),
        ExprKind::UnitLit { value, .. } => has_lambda(value),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => has_lambda(a) || has_lambda(b),
        ExprKind::Call { callee, args } => has_lambda(callee) || args.iter().any(|a| has_lambda(&a.value)),
        ExprKind::MethodCall { recv, args, .. } => has_lambda(recv) || args.iter().any(|a| has_lambda(&a.value)),
        ExprKind::NewObj { args, .. } => args.iter().any(|a| has_lambda(&a.value)),
        ExprKind::NewArray { len, .. } => has_lambda(len),
        ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => any(xs),
        ExprKind::Slice { base, lo, hi, .. } => {
            has_lambda(base) || lo.as_deref().map_or(false, has_lambda) || hi.as_deref().map_or(false, has_lambda)
        }
        ExprKind::If { cond, then_b, else_b } => has_lambda(cond) || stm(then_b) || else_b.as_deref().map_or(false, stm),
        ExprKind::Match { scrut, arms } => has_lambda(scrut) || arms.iter().any(|a| stm(&a.body)),
        _ => false,
    }
}

fn stmt_has_lambda(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Expr(e) | StmtKind::Return(Some(e)) => has_lambda(e),
        StmtKind::Decl { init: Some(e), .. } | StmtKind::DeclPat { init: e, .. } => has_lambda(e),
        StmtKind::Assign { value, .. } => has_lambda(value),
        _ => true, // loops etc. inside an argument: do not probe
    }
}

fn is_num_literal(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) => true,
        ExprKind::Unary(UnOp::Neg, x) => is_num_literal(x),
        _ => false,
    }
}

impl Checker {
    /// Check each argument once (without an expected type) to learn its type.
    pub fn probe_args(&mut self, args: &[Arg]) -> Result<Vec<ArgInfo>> {
        let mut out = Vec::new();
        for a in args {
            if let ExprKind::Lambda { params, .. } = &a.value.kind {
                out.push(ArgInfo::Lambda(params.len()));
                continue;
            }
            if has_lambda(&a.value) {
                out.push(ArgInfo::Unknown);
                continue;
            }
            let t = self.check_expr(&a.value, None)?;
            let ty = self.deep(&t.ty);
            out.push(ArgInfo::Typed(ty, is_num_literal(&a.value)));
        }
        Ok(out)
    }

    /// Human-readable signature of a declaration for messages: `name(int, float)`.
    pub fn decl_display(&self, decl: usize) -> String {
        let it = &self.fns[decl].item;
        let name = base_name(&it.name);
        let name = if name.starts_with("__init") {
            self.decl_owner(decl).unwrap_or_else(|| "constructor".into())
        } else {
            name.to_string()
        };
        let ps: Vec<String> = it.params.iter().filter(|p| p.ty.is_some()).map(|p| te_text(p.ty.as_ref().unwrap())).collect();
        format!("{name}({})", ps.join(", "))
    }

    /// Can this declaration take these arguments by count and names? (`skip` parameters are
    /// supplied separately, e.g. the receiver.)
    fn arity_ok(&self, decl: usize, skip: usize, args: &[Arg]) -> bool {
        let ps = &self.fns[decl].item.params;
        if ps.len() < skip {
            return false;
        }
        let ps = &ps[skip..];
        let positional = args.iter().take_while(|a| a.name.is_none()).count();
        let variadic = ps.last().map_or(false, |p| p.variadic);
        let fixed = if variadic { ps.len() - 1 } else { ps.len() };
        if positional > fixed && !variadic {
            return false;
        }
        let mut given = vec![false; ps.len()];
        for (i, g) in given.iter_mut().enumerate().take(positional.min(ps.len())) {
            let _ = i;
            *g = true;
        }
        for a in args.iter().skip(positional) {
            let Some(n) = &a.name else { return false };
            match ps.iter().position(|p| &p.name == n) {
                Some(i) => given[i] = true,
                None => return false,
            }
        }
        ps.iter().zip(&given).all(|(p, g)| *g || p.default.is_some() || p.variadic)
    }

    fn widens(&mut self, a: &Ty, p: &Ty, lit: bool) -> bool {
        let p = self.shallow(p);
        match (a, &p) {
            (Ty::Int, Ty::Float) => true,
            (Ty::Sized(k), Ty::Int) => *k != Sk::U64,
            (Ty::F32, Ty::Float) => true,
            (Ty::Int, Ty::Sized(_) | Ty::F32) | (Ty::Float, Ty::F32) => lit,
            (Ty::Int | Ty::Float, Ty::Adt(n, x)) => n == "Dual" && x.is_empty(),
            (Ty::Adt(..), Ty::Adt(..)) => self.is_subtype(a, &p) || self.boxes_to(a, &p),
            _ => false,
        }
    }

    /// Cost of calling `decl` with these arguments, or None if it cannot take them.
    fn overload_cost(&mut self, decl: usize, vars: &[Ty], skip: usize, args: &[Arg], info: &[ArgInfo]) -> Result<Option<u32>> {
        let snap = self.st.vars.clone();
        let (_, ptys, _) = self.decl_sig(decl, vars.to_vec())?;
        let params = self.fns[decl].item.params.clone();
        let ps = &params[skip..];
        let ptys = &ptys[skip..];
        let variadic = ps.last().map_or(false, |p| p.variadic);
        let fixed = if variadic { ps.len() - 1 } else { ps.len() };
        let mut cost = 0u32;
        let mut ok = true;
        for (k, (a, inf)) in args.iter().zip(info).enumerate() {
            let pty = match &a.name {
                Some(n) => {
                    let i = ps.iter().position(|p| &p.name == n).unwrap();
                    ptys[i].clone()
                }
                None if k < fixed => ptys[k].clone(),
                None => match self.shallow(&ptys[fixed]) {
                    Ty::List(el) => *el,
                    t => t,
                },
            };
            match inf {
                ArgInfo::Unknown => {}
                ArgInfo::Lambda(n) => match self.shallow(&pty) {
                    Ty::Fn(ps, _) if ps.len() == *n => {}
                    Ty::Var(_) => {}
                    _ => ok = false,
                },
                ArgInfo::Typed(t, lit) => {
                    if self.try_unify(t, &pty) {
                    } else if self.widens(t, &pty, *lit) {
                        cost += 1;
                    } else {
                        ok = false;
                    }
                }
            }
            if !ok {
                break;
            }
        }
        self.st.vars = snap;
        Ok(if ok { Some(cost) } else { None })
    }

    /// Choose among overloaded declarations for a call with `args` (after `skip` implicit parameters).
    pub fn resolve_overload(
        &mut self,
        cands: Vec<(usize, Vec<Ty>)>,
        skip: usize,
        args: &[Arg],
        name: &str,
        line: u32,
        col: u32,
    ) -> Result<(usize, Vec<Ty>)> {
        let list = |s: &Self, cs: &[(usize, Vec<Ty>)]| cs.iter().map(|c| s.decl_display(c.0)).collect::<Vec<_>>().join(", ");
        let viable: Vec<(usize, Vec<Ty>)> = cands.iter().filter(|c| self.arity_ok(c.0, skip, args)).cloned().collect();
        let name = base_name(name).to_string();
        if viable.is_empty() {
            return err(
                line,
                col,
                format!("no overload of '{name}' takes {} argument(s); candidates: {}", args.len(), list(self, &cands)),
            );
        }
        if viable.len() == 1 {
            return Ok(viable.into_iter().next().unwrap());
        }
        let info = self.probe_args(args)?;
        let mut scored: Vec<((u32, u32), (usize, Vec<Ty>))> = Vec::new();
        for c in viable.iter() {
            if let Some(cost) = self.overload_cost(c.0, &c.1, skip, args, &info)? {
                let generic = (self.fns[c.0].generics.len() > self.fns[c.0].n_impl_generics) as u32;
                scored.push(((cost, generic), c.clone()));
            }
        }
        let shown: Vec<String> = info
            .iter()
            .map(|i| match i {
                ArgInfo::Typed(t, _) => t.display(),
                ArgInfo::Lambda(_) => "lambda".into(),
                ArgInfo::Unknown => "_".into(),
            })
            .collect();
        if scored.is_empty() {
            return err(
                line,
                col,
                format!("no overload of '{name}' matches the argument types ({}); candidates: {}", shown.join(", "), list(self, &viable)),
            );
        }
        let best = scored.iter().map(|s| s.0).min().unwrap();
        let top: Vec<(usize, Vec<Ty>)> = scored.into_iter().filter(|s| s.0 == best).map(|s| s.1).collect();
        if top.len() > 1 {
            return err(
                line,
                col,
                format!("ambiguous call to '{name}' with argument types ({}); candidates: {}", shown.join(", "), list(self, &top)),
            );
        }
        Ok(top.into_iter().next().unwrap())
    }

    /// The method for a binary operator whose right side has type `arg`, chosen among overloads
    /// such as `add(BigInt)` and `add(int)`.
    pub fn pick_operator(&mut self, ty: &Ty, name: &str, arg: &Ty) -> Result<Option<(usize, Vec<Ty>)>> {
        if !self.method_variants.contains_key(name) {
            return Ok(self.find_method(ty, name));
        }
        let mut widened = None;
        for c in self.method_cands(ty, name) {
            let snap = self.st.vars.clone();
            let (_, ps, _) = self.decl_sig(c.0, c.1.clone())?;
            if ps.len() != 2 {
                continue;
            }
            if self.try_unify(arg, &ps[1]) {
                self.st.vars = snap;
                return Ok(Some(c));
            }
            self.st.vars = snap;
            if widened.is_none() && self.widens(arg, &ps[1], false) {
                widened = Some(c);
            }
        }
        Ok(widened.or_else(|| self.find_method(ty, name)))
    }

    pub fn operator_takes(&mut self, ty: &Ty, name: &str, arg: &Ty) -> Result<bool> {
        let Some((decl, vars)) = self.pick_operator(ty, name, arg)? else { return Ok(false) };
        let snap = self.st.vars.clone();
        let (_, ps, _) = self.decl_sig(decl, vars)?;
        let ok = ps.len() == 2 && self.try_unify(arg, &ps[1]);
        self.st.vars = snap;
        Ok(ok)
    }

    /// Every overload of method `base` that type `ty` has (own, inherited, interface defaults).
    pub fn method_cands(&mut self, ty: &Ty, base: &str) -> Vec<(usize, Vec<Ty>)> {
        let mut names: Vec<String> = vec![base.to_string()];
        if let Some(v) = self.method_variants.get(base) {
            names.extend(v.iter().cloned());
        }
        let mut out: Vec<(usize, Vec<Ty>)> = Vec::new();
        for n in names {
            if let Some((d, v)) = self.find_method_exact(ty, &n) {
                if !out.iter().any(|o| o.0 == d) {
                    out.push((d, v));
                }
            }
        }
        out
    }

    /// Choose a method overload for a receiver call `recv.base(args)`, if `base` is overloaded.
    pub fn pick_method(&mut self, ty: &Ty, base: &str, args: &[Arg], line: u32, col: u32) -> Result<Option<(usize, Vec<Ty>)>> {
        if !self.method_variants.contains_key(base) {
            return Ok(None);
        }
        let cands: Vec<(usize, Vec<Ty>)> = self
            .method_cands(ty, base)
            .into_iter()
            .filter(|c| self.fns[c.0].item.params.first().map(|p| p.name.as_str()) == Some("self"))
            .collect();
        if cands.is_empty() {
            return Ok(None);
        }
        if cands.len() == 1 {
            return Ok(cands.into_iter().next());
        }
        self.resolve_overload(cands, 1, args, base, line, col).map(Some)
    }

    /// Choose a static function `Type::base(args)` (no receiver), if `base` is overloaded.
    pub fn pick_static(&mut self, ty: &Ty, base: &str, args: &[Arg], line: u32, col: u32) -> Result<Option<(usize, Vec<Ty>)>> {
        if !self.method_variants.contains_key(base) {
            return Ok(None);
        }
        let cands = self.method_cands(ty, base);
        match cands.len() {
            0 => Ok(None),
            1 => Ok(cands.into_iter().next()),
            _ => self.resolve_overload(cands, 0, args, base, line, col).map(Some),
        }
    }

    /// Choose a constructor of class type `ty` for `args`.
    pub fn pick_ctor_args(&mut self, ty: &Ty, args: &[Arg], what: &str, line: u32, col: u32) -> Result<Option<(usize, Vec<Ty>)>> {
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
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.pop()),
            _ => {
                let viable: Vec<(usize, Vec<Ty>)> = found.iter().filter(|c| self.arity_ok(c.0, 1, args)).cloned().collect();
                if viable.is_empty() {
                    return Ok(None);
                }
                self.resolve_overload(viable, 1, args, what, line, col).map(Some)
            }
        }
    }

    /// An overloaded function used as a value: the expected function type must pick one.
    pub fn pick_fn_value(&mut self, cands: Vec<(usize, Vec<Ty>)>, hint: Option<&Ty>, name: &str, line: u32, col: u32) -> Result<(usize, Vec<Ty>)> {
        let list = cands.iter().map(|c| self.decl_display(c.0)).collect::<Vec<_>>().join(", ");
        let want = hint.map(|h| self.shallow(h));
        if let Some(Ty::Fn(..)) = &want {
            let want = want.unwrap();
            let mut hits = Vec::new();
            for c in &cands {
                let snap = self.st.vars.clone();
                let (_, ps, r) = self.decl_sig(c.0, c.1.clone())?;
                if self.try_unify(&Ty::Fn(ps, Box::new(r)), &want) {
                    hits.push(c.clone());
                }
                self.st.vars = snap;
            }
            if hits.len() == 1 {
                return Ok(hits.pop().unwrap());
            }
            if hits.len() > 1 {
                return err(line, col, format!("'{name}' is overloaded and the expected type {} matches several: {list}", self.show(&want)));
            }
            return err(line, col, format!("no overload of '{name}' has the expected type {}; candidates: {list}", self.show(&want)));
        }
        err(line, col, format!("'{name}' is overloaded; give the expected function type (e.g. `fn(int) -> int f = {name}`) to choose one of: {list}"))
    }
}
