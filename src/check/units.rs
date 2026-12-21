//! Units of measure: dimension checking for `float<m/s^2>` values.
//!
//! A unit is a (scale, dimension) pair. `unit m` declares a base dimension; `unit km = 1000 m`
//! a scaled one. Quantities are stored as plain floats in base units, so `5 km` is `5000.0`
//! with type `float<m>`; the compiler only checks that dimensions agree and erases them
//! before code generation, so units cost nothing at run time.

use super::expr::{bx, mk};
use super::*;

pub type Dims = Vec<(String, i32)>;

pub fn norm(mut d: Dims) -> Dims {
    d.sort();
    let mut out: Dims = Vec::new();
    for (n, e) in d {
        match out.last_mut() {
            Some((ln, le)) if *ln == n => *le += e,
            _ => out.push((n, e)),
        }
    }
    out.retain(|(_, e)| *e != 0);
    out
}

fn combine(a: &Dims, b: &Dims, sign: i32) -> Dims {
    let mut v = a.clone();
    v.extend(b.iter().map(|(n, e)| (n.clone(), e * sign)));
    norm(v)
}

fn scaled(a: &Dims, k: i32) -> Dims {
    norm(a.iter().map(|(n, e)| (n.clone(), e * k)).collect())
}

pub fn unit_ty(d: Dims) -> Ty {
    if d.is_empty() {
        Ty::Float
    } else {
        Ty::Unit(d)
    }
}

pub fn erase_units(t: Ty) -> Ty {
    match t {
        Ty::Unit(_) => Ty::Float,
        Ty::Array(x) => Ty::Array(Box::new(erase_units(*x))),
        Ty::List(x) => Ty::List(Box::new(erase_units(*x))),
        Ty::Map(k, v) => Ty::Map(Box::new(erase_units(*k)), Box::new(erase_units(*v))),
        Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(erase_units).collect()),
        Ty::Fn(ps, r) => Ty::Fn(ps.into_iter().map(erase_units).collect(), Box::new(erase_units(*r))),
        Ty::Adt(n, args) => Ty::Adt(n, args.into_iter().map(erase_units).collect()),
        other => other,
    }
}

impl Checker {
    pub fn register_units(&mut self, items: Vec<UnitItem>) -> Result<()> {
        for u in items {
            if self.units.contains_key(&u.name) {
                return err(u.line, u.col, format!("unit '{}' is defined twice", u.name));
            }
            let def = match &u.def {
                None => (1.0, vec![(u.name.clone(), 1)]),
                Some(e) => self.eval_unit(e)?,
            };
            self.units.insert(u.name, def);
        }
        Ok(())
    }

    /// Evaluate a unit expression such as `1000 m`, `kg*m/s**2` or a bare number.
    pub fn eval_unit(&self, e: &Expr) -> Result<(f64, Dims)> {
        match &e.kind {
            ExprKind::Int(v) => Ok((*v as f64, vec![])),
            ExprKind::Float(v) => Ok((*v, vec![])),
            ExprKind::UnitRef(n) | ExprKind::Ident(n) => match self.units.get(n) {
                Some((s, d)) => Ok((*s, d.clone())),
                None => err(e.line, e.col, format!("unknown unit '{n}' (declare it with `unit {n}`)")),
            },
            ExprKind::UnitLit { value, unit } => {
                let (a, da) = self.eval_unit(value)?;
                let (b, db) = self.eval_unit(unit)?;
                Ok((a * b, combine(&da, &db, 1)))
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                let (a, d) = self.eval_unit(x)?;
                Ok((-a, d))
            }
            ExprKind::Binary(op, a, b) => {
                if *op == BinOp::Pow {
                    let (x, dx) = self.eval_unit(a)?;
                    let ExprKind::Int(n) = b.kind else {
                        return err(e.line, e.col, "a unit exponent must be a whole number");
                    };
                    return Ok((x.powi(n as i32), scaled(&dx, n as i32)));
                }
                let (x, dx) = self.eval_unit(a)?;
                let (y, dy) = self.eval_unit(b)?;
                match op {
                    BinOp::Mul => Ok((x * y, combine(&dx, &dy, 1))),
                    BinOp::Div => Ok((x / y, combine(&dx, &dy, -1))),
                    _ => err(e.line, e.col, "units can only be combined with *, / and **"),
                }
            }
            _ => err(e.line, e.col, "this is not a valid unit expression"),
        }
    }

    /// `float<m/s>` → its dimension (derived unit names expand to base dimensions).
    pub fn resolve_unit_type(&self, factors: &[(String, i32)], line: u32, col: u32) -> Result<Ty> {
        let mut d: Dims = Vec::new();
        for (n, e) in factors {
            let Some((_, nd)) = self.units.get(n) else {
                return err(line, col, format!("unknown unit '{n}' (declare it with `unit {n}`)"));
            };
            d.extend(nd.iter().map(|(b, x)| (b.clone(), x * e)));
        }
        Ok(unit_ty(norm(d)))
    }

    pub fn unit_const(&self, name: &str, line: u32) -> Option<TExpr> {
        let (s, d) = self.units.get(name)?;
        Some(mk(TK::Float(*s), unit_ty(d.clone()), line))
    }

    pub fn check_unit_lit(&mut self, value: &Expr, unit: &Expr) -> Result<TExpr> {
        let v = self.check_to(value, &Ty::Float)?;
        let (scale, dims) = self.eval_unit(unit)?;
        let line = value.line;
        let v = if scale == 1.0 { v } else { mk(TK::Bin(BinOp::Mul, bx(v), bx(mk(TK::Float(scale), Ty::Float, line))), Ty::Float, line) };
        Ok(TExpr { ty: unit_ty(dims), ..v })
    }

    /// Binary operator where at least one side carries a unit. `Ok(None)`: no units involved.
    pub fn unit_bin(&mut self, op: BinOp, l: &TExpr, r: &TExpr, line: u32, col: u32) -> Result<Option<Ty>> {
        use BinOp::*;
        let (lt, rt) = (self.shallow(&l.ty), self.shallow(&r.ty));
        if !matches!(lt, Ty::Unit(_)) && !matches!(rt, Ty::Unit(_)) {
            return Ok(None);
        }
        let dims = |t: &Ty| -> Option<Dims> {
            match t {
                Ty::Unit(d) => Some(d.clone()),
                Ty::Float | Ty::Int => Some(vec![]),
                _ => None,
            }
        };
        let (Some(dl), Some(dr)) = (dims(&lt), dims(&rt)) else {
            return err(line, col, format!("operator cannot be applied to {} and {}", self.show(&lt), self.show(&rt)));
        };
        let name = |d: &Dims, t: &Ty| if d.is_empty() { format!("a plain {}", t.display()) } else { t.display() };
        match op {
            Add | Sub | Rem | Lt | Le | Gt | Ge | Eq | Ne => {
                if dl != dr {
                    return err(
                        line,
                        col,
                        format!("unit mismatch: cannot combine {} with {}", name(&dl, &lt), name(&dr, &rt)),
                    );
                }
                let cmp = matches!(op, Lt | Le | Gt | Ge | Eq | Ne);
                Ok(Some(if cmp { Ty::Bool } else { unit_ty(dl) }))
            }
            Mul => Ok(Some(unit_ty(combine(&dl, &dr, 1)))),
            Div => Ok(Some(unit_ty(combine(&dl, &dr, -1)))),
            Pow => {
                let TK::Int(n) = r.kind else {
                    return err(line, col, "a power of a quantity with a unit needs a whole-number literal exponent, like `x ** 2`");
                };
                if !dr.is_empty() {
                    return err(line, col, "the exponent cannot have a unit");
                }
                Ok(Some(unit_ty(scaled(&dl, n as i32))))
            }
            _ => err(line, col, "bitwise operators cannot be applied to quantities with units"),
        }
    }
}
