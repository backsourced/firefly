//! Compiler-synthesised functions: textual form (`repr`) and structural equality for
//! structs, enums and tuples.

use super::expr::{bx, concat, mk};
use super::*;

fn concat_all(parts: Vec<TExpr>, line: u32) -> TExpr {
    let mut it = parts.into_iter();
    let first = it.next().unwrap_or_else(|| mk(TK::Str(String::new()), Ty::Str, line));
    it.fold(first, |a, b| concat(a, b, line))
}

fn conj(parts: Vec<TExpr>, line: u32) -> TExpr {
    let mut it = parts.into_iter();
    let first = it.next().unwrap_or_else(|| mk(TK::Bool(true), Ty::Bool, line));
    it.fold(first, |a, b| mk(TK::And(bx(a), bx(b)), Ty::Bool, line))
}

impl Checker {
    pub fn repr_fn(&mut self, ty: &Ty, line: u32) -> Result<usize> {
        if let Some(&i) = self.repr_cache.get(&(ty.clone(), true)) {
            return Ok(i);
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.repr_cache.insert((ty.clone(), true), idx);
        let mut var_tys = vec![ty.clone()];
        let p = || mk(TK::Var(0), ty.clone(), line);
        let s = |x: &str| mk(TK::Str(x.to_string()), Ty::Str, line);
        let tos = |e: TExpr| mk(TK::Intr(Intr::ToStr(true), vec![e]), Ty::Str, line);
        let body = match ty {
            Ty::Tuple(ts) => {
                let mut parts = vec![s("(")];
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        parts.push(s(", "));
                    }
                    parts.push(tos(mk(TK::Field(bx(p()), i), t.clone(), line)));
                }
                parts.push(s(")"));
                concat_all(parts, line)
            }
            Ty::Adt(..) => match self.adt_info(ty)? {
                AdtInfo::Struct { name, fields } => {
                    let mut parts = vec![s(&format!("{} {{", crate::hir::shown_name(&name)))];
                    for (i, (fname, ft)) in fields.iter().enumerate() {
                        parts.push(s(&format!("{} {fname}: ", if i > 0 { "," } else { "" })));
                        let ft = self.deep(ft);
                        parts.push(tos(mk(TK::Field(bx(p()), i), ft, line)));
                    }
                    parts.push(s(if fields.is_empty() { "}" } else { " }" }));
                    concat_all(parts, line)
                }
                AdtInfo::Enum { variants, .. } => {
                    let mut arms = Vec::new();
                    for (vi, (vname, ftys)) in variants.iter().enumerate() {
                        let mut pats = Vec::new();
                        let mut parts = vec![s(vname)];
                        if !ftys.is_empty() {
                            parts.push(s("("));
                        }
                        for (j, ft) in ftys.iter().enumerate() {
                            let ft = self.deep(ft);
                            let v = var_tys.len();
                            var_tys.push(ft.clone());
                            pats.push(TPatN { pat: TPat::Bind(v), ty: ft.clone() });
                            if j > 0 {
                                parts.push(s(", "));
                            }
                            parts.push(tos(mk(TK::Var(v), ft, line)));
                        }
                        if !ftys.is_empty() {
                            parts.push(s(")"));
                        }
                        arms.push(TArm {
                            pat: TPatN { pat: TPat::Variant { idx: vi, fields: pats }, ty: ty.clone() },
                            guard: None,
                            body: concat_all(parts, line),
                        });
                    }
                    mk(TK::Match { scrut: bx(p()), arms }, Ty::Str, line)
                }
            },
            _ => return err(line, 1, format!("cannot convert {} to a string", ty.display())),
        };
        let mut f = TFunc {
            name: format!("repr<{}>", ty.display()),
            params: vec![0],
            ret: Ty::Str,
            body: vec![TStmt::Return(Some(body))],
            var_tys,
        };
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        Ok(idx)
    }

    pub fn eq_fn(&mut self, ty: &Ty, line: u32) -> Result<usize> {
        if let Some(&i) = self.eq_cache.get(ty) {
            return Ok(i);
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.eq_cache.insert(ty.clone(), idx);
        let mut var_tys = vec![ty.clone(), ty.clone()];
        let a = || mk(TK::Var(0), ty.clone(), line);
        let b = || mk(TK::Var(1), ty.clone(), line);
        let eqop = |x: TExpr, y: TExpr| mk(TK::Intr(Intr::EqOp(false), vec![x, y]), Ty::Bool, line);
        let field_eqs = |ts: &[Ty]| -> Vec<TExpr> {
            ts.iter()
                .enumerate()
                .map(|(i, t)| eqop(mk(TK::Field(bx(a()), i), t.clone(), line), mk(TK::Field(bx(b()), i), t.clone(), line)))
                .collect()
        };
        let body = match ty {
            Ty::Tuple(ts) => conj(field_eqs(ts), line),
            Ty::Adt(..) => match self.adt_info(ty)? {
                AdtInfo::Struct { fields, .. } => {
                    let ts: Vec<Ty> = fields.iter().map(|f| self.deep(&f.1)).collect();
                    conj(field_eqs(&ts), line)
                }
                AdtInfo::Enum { variants, .. } => {
                    let mut arms = Vec::new();
                    for (vi, (_, ftys)) in variants.iter().enumerate() {
                        let mut pa = Vec::new();
                        let mut pb = Vec::new();
                        let mut eqs = Vec::new();
                        for ft in ftys {
                            let ft = self.deep(ft);
                            let (x, y) = (var_tys.len(), var_tys.len() + 1);
                            var_tys.push(ft.clone());
                            var_tys.push(ft.clone());
                            pa.push(TPatN { pat: TPat::Bind(x), ty: ft.clone() });
                            pb.push(TPatN { pat: TPat::Bind(y), ty: ft.clone() });
                            eqs.push(eqop(mk(TK::Var(x), ft.clone(), line), mk(TK::Var(y), ft, line)));
                        }
                        let inner = mk(
                            TK::Match {
                                scrut: bx(b()),
                                arms: vec![
                                    TArm {
                                        pat: TPatN { pat: TPat::Variant { idx: vi, fields: pb }, ty: ty.clone() },
                                        guard: None,
                                        body: conj(eqs, line),
                                    },
                                    TArm {
                                        pat: TPatN { pat: TPat::Wild, ty: ty.clone() },
                                        guard: None,
                                        body: mk(TK::Bool(false), Ty::Bool, line),
                                    },
                                ],
                            },
                            Ty::Bool,
                            line,
                        );
                        arms.push(TArm {
                            pat: TPatN { pat: TPat::Variant { idx: vi, fields: pa }, ty: ty.clone() },
                            guard: None,
                            body: inner,
                        });
                    }
                    mk(TK::Match { scrut: bx(a()), arms }, Ty::Bool, line)
                }
            },
            _ => return err(line, 1, format!("cannot compare values of type {}", ty.display())),
        };
        let mut f = TFunc {
            name: format!("eq<{}>", ty.display()),
            params: vec![0, 1],
            ret: Ty::Bool,
            body: vec![TStmt::Return(Some(body))],
            var_tys,
        };
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        Ok(idx)
    }
}
