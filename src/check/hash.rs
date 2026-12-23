//! Keys of maps and sets. Numbers, text and value classes are handled by the runtime alone; for
//! every other type the compiler makes a function that turns equal values into equal numbers,
//! next to the one for `==`. `hash_of(x)` calls the same function.

use super::expr::{bx, mk};
use super::nulls::{cell_value, is_cell};
use super::*;

/// Keys that the runtime compares as 64-bit values or as text.
pub fn plain_key(k: &Ty) -> bool {
    matches!(k, Ty::Int | Ty::Bool | Ty::Str | Ty::Char | Ty::Sized(_))
}

fn int(v: i64, line: u32) -> TExpr {
    mk(TK::Int(v), Ty::Int, line)
}

fn mix(h: TExpr, x: TExpr, line: u32) -> TExpr {
    mk(TK::Intr(Intr::Rt("firefly_hash_mix", false), vec![h, x]), Ty::Int, line)
}

impl Checker {
    pub fn check_map_key(&mut self, k: &Ty) -> Result<()> {
        if plain_key(k) || self.is_value_ty(k) && self.value_key_ok(k)? {
            return Ok(());
        }
        let why = match k {
            Ty::Float | Ty::F32 => "numbers with a fraction are rarely exactly equal; use int, or text",
            Ty::Map(..) => "a map can't be compared",
            Ty::Fn(..) => "functions can't be compared",
            Ty::Nullable(_) => "a key can't be null",
            Ty::Adt(n, _) if is_cell(k) || n == "Json" => "it has no fixed value",
            Ty::Adt(n, _) if self.is_iface(n) => "use a class or an enum",
            _ => return self.validate(k),
        };
        err(self.st.zline, 1, format!("{} can't be the type of map keys: {why}", k.display()))
    }

    /// `[hash, eq]`, the closures for `firefly_map_new_by`.
    pub fn map_key_fns(&mut self, k: &Ty, line: u32) -> Result<Vec<TExpr>> {
        let fns = match self.map_key_cache.get(k) {
            Some(&f) => f,
            None => {
                let var = |i: usize| mk(TK::Var(i), k.clone(), line);
                let h = self.lower_hash(var(1), line)?;
                let eq = self.lower_eq(var(1), var(2), false, line)?;
                let eq = mk(TK::If(bx(eq), bx(int(1, line)), bx(int(0, line))), Ty::Int, line);
                let mut made = [0; 2];
                for (i, (name, body, n)) in [("hash", h, 1), ("eq", eq, 2)].into_iter().enumerate() {
                    made[i] = self.funcs.len();
                    let mut var_tys = vec![Ty::Int];
                    var_tys.extend(vec![k.clone(); n]);
                    self.funcs.push(Some(TFunc {
                        name: format!("{name}-key<{}>", k.display()),
                        params: (0..=n).collect(),
                        ret: Ty::Int,
                        body: vec![TStmt::Return(Some(body))],
                        var_tys,
                    }));
                }
                self.map_key_cache.insert(k.clone(), made);
                made
            }
        };
        Ok(fns
            .iter()
            .enumerate()
            .map(|(i, &f)| mk(TK::MakeClosure { func: f, captures: vec![] }, Ty::Fn(vec![k.clone(); i + 1], Box::new(Ty::Int)), line))
            .collect())
    }

    /// `hash_of(x)` of a value whose type is known.
    pub fn lower_hash(&mut self, x: TExpr, line: u32) -> Result<TExpr> {
        Ok(match x.ty.clone() {
            Ty::Int => x,
            Ty::Bool => mk(TK::If(bx(x), bx(int(1, line)), bx(int(0, line))), Ty::Int, line),
            Ty::Char | Ty::Sized(_) => mk(TK::Conv(bx(x)), Ty::Int, line),
            Ty::F32 => {
                let f = mk(TK::Conv(bx(x)), Ty::Float, line);
                mk(TK::Intr(Intr::Rt("firefly_hash_float", false), vec![f]), Ty::Int, line)
            }
            Ty::Float | Ty::Unit(_) => mk(TK::Intr(Intr::Rt("firefly_hash_float", false), vec![x]), Ty::Int, line),
            Ty::Str => mk(TK::Intr(Intr::Rt("firefly_hash_str", false), vec![x]), Ty::Int, line),
            t => {
                let f = self.hash_fn(&t, line)?;
                mk(TK::Call(FnRef::Done(f), vec![x]), Ty::Int, line)
            }
        })
    }

    fn hash_fn(&mut self, ty: &Ty, line: u32) -> Result<usize> {
        if let Some(&i) = self.hash_cache.get(ty) {
            return Ok(i);
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.hash_cache.insert(ty.clone(), idx);
        let mut var_tys = vec![ty.clone()];
        let p = || mk(TK::Var(0), ty.clone(), line);
        let of = |x: TExpr| mk(TK::Intr(Intr::HashOp, vec![x]), Ty::Int, line);
        let all = |xs: Vec<TExpr>| xs.into_iter().fold(int(1, line), |h, x| mix(h, x, line));
        let body = match ty {
            _ if is_cell(ty) => of(cell_value(p(), ty)),
            Ty::Tuple(ts) => all(ts.iter().enumerate().map(|(i, t)| of(mk(TK::Field(bx(p()), i), t.clone(), line))).collect()),
            Ty::List(el) => self.prelude_call("__hash_list", vec![(**el).clone()], vec![p()], Ty::Int, line),
            Ty::Adt(n, _) if self.is_class_ty(ty) => match self.class_method_target(ty, "hash", Ty::Int) {
                Some(target) => self.build_class_call(target, vec![p()], Ty::Int, line),
                None if self.class_method_target(ty, "equals", Ty::Bool).is_some() => {
                    return err(line, 1, format!("'{n}' has its own `equals`, so as a map key it also needs `int hash()`, the same for equal objects: `int hash() {{ return hash_of((a, b)) }}` with the fields that `equals` compares"));
                }
                // an object without `equals` is only equal to itself
                None => mk(TK::Var(0), Ty::Int, line),
            },
            Ty::Adt(n, _) => match self.method_with_self(ty, "hash", Ty::Int) {
                Some(f) => mk(TK::Call(FnRef::Done(f), vec![p()]), Ty::Int, line),
                None if self.method_with_self(ty, "eq", Ty::Bool).is_some() => {
                    return err(line, 1, format!("'{n}' has its own `eq`, so as a map key it also needs `int hash()`, the same for equal values"));
                }
                None => match self.adt_info(ty)? {
                    AdtInfo::Struct { fields, .. } => {
                        let ts: Vec<Ty> = fields.iter().map(|f| self.deep(&f.1)).collect();
                        all(ts.into_iter().enumerate().map(|(i, t)| of(mk(TK::Field(bx(p()), i), t, line))).collect())
                    }
                    AdtInfo::Enum { variants, .. } => {
                        let mut arms = Vec::new();
                        for (vi, (_, ftys)) in variants.iter().enumerate() {
                            let mut pats = Vec::new();
                            let mut parts = vec![int(vi as i64, line)];
                            for ft in ftys {
                                let ft = self.deep(ft);
                                let v = var_tys.len();
                                var_tys.push(ft.clone());
                                pats.push(TPatN { pat: TPat::Bind(v), ty: ft.clone() });
                                parts.push(of(mk(TK::Var(v), ft, line)));
                            }
                            arms.push(TArm { pat: TPatN { pat: TPat::Variant { idx: vi, fields: pats }, ty: ty.clone() }, guard: None, body: all(parts) });
                        }
                        mk(TK::Match { scrut: bx(p()), arms }, Ty::Int, line)
                    }
                },
            },
            _ => return err(line, 1, format!("{} can't be a map key or be used with hash_of", ty.display())),
        };
        let body = if self.ref_like(ty) == Some(true) {
            let isnull = mk(TK::Intr(Intr::IsNull, vec![p()]), Ty::Bool, line);
            mk(TK::If(bx(isnull), bx(int(0, line)), bx(body)), Ty::Int, line)
        } else {
            body
        };
        let mut f = TFunc { name: format!("hash<{}>", ty.display()), params: vec![0], ret: Ty::Int, body: vec![TStmt::Return(Some(body))], var_tys };
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        Ok(idx)
    }
}
