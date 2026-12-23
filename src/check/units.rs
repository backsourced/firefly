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
        Ty::Nullable(x) => erase_units(*x),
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
                // offset (affine) unit: `unit degC = K + 273.15`
                Some(Expr { kind: ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub), a, b), .. })
                    if matches!(b.kind, ExprKind::Int(_) | ExprKind::Float(_)) =>
                {
                    let (scale, dims) = self.eval_unit(a)?;
                    let (off, _) = self.eval_unit(b)?;
                    let off = if *op == BinOp::Sub { -off } else { off };
                    self.unit_offsets.insert(u.name.clone(), off);
                    (scale, dims)
                }
                Some(e) => self.eval_unit(e)?,
            };
            self.units.insert(u.name, def);
        }
        Ok(())
    }

    /// Offset of a unit expression that is a single offset unit (`degC`), else 0 / error.
    fn unit_offset(&self, e: &Expr) -> Result<f64> {
        if let ExprKind::UnitRef(n) | ExprKind::Ident(n) = &e.kind {
            return Ok(self.unit_offsets.get(n).copied().unwrap_or(0.0));
        }
        let mut uses = Vec::new();
        collect_unit_names(e, &mut uses);
        if let Some(n) = uses.iter().find(|n| self.unit_offsets.contains_key(*n)) {
            return err(e.line, e.col, format!("'{n}' has an offset (like degrees Celsius) and cannot be combined with other units; convert it first"));
        }
        Ok(0.0)
    }

    /// `q.to(km/hour)`: the number of target units in `q` (dimensions must match).
    pub fn check_unit_to(&mut self, recv: &Expr, unit: &Expr, as_text: bool, line: u32, col: u32) -> Result<Option<TExpr>> {
        if !is_unit_expr(unit, &self.units) {
            return Ok(None);
        }
        let q = self.check_expr(recv, Some(&Ty::Float))?;
        let qd = match self.shallow(&q.ty) {
            Ty::Unit(d) => d,
            Ty::Float => vec![],
            _ => return Ok(None),
        };
        let (scale, dims) = self.eval_unit(unit)?;
        if norm(dims.clone()) != qd {
            return err(line, col, format!("cannot express {} in {}", self.show(&unit_ty(qd)), self.show(&unit_ty(dims))));
        }
        let off = self.unit_offset(unit)?;
        let mut v = q;
        v.ty = Ty::Float;
        if off != 0.0 {
            v = mk(TK::Bin(BinOp::Sub, bx(v), bx(mk(TK::Float(off), Ty::Float, line))), Ty::Float, line);
        }
        if scale != 1.0 {
            v = mk(TK::Bin(BinOp::Div, bx(v), bx(mk(TK::Float(scale), Ty::Float, line))), Ty::Float, line);
        }
        if !as_text {
            return Ok(Some(v));
        }
        let s = mk(TK::Intr(Intr::ToStr(false), vec![v]), Ty::Str, line);
        let label = mk(TK::Str(format!(" {}", unit_text(unit))), Ty::Str, line);
        Ok(Some(super::expr::concat(s, label, line)))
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
        let off = self.unit_offset(unit)?;
        let line = value.line;
        let mut v = if scale == 1.0 { v } else { mk(TK::Bin(BinOp::Mul, bx(v), bx(mk(TK::Float(scale), Ty::Float, line))), Ty::Float, line) };
        if off != 0.0 {
            v = mk(TK::Bin(BinOp::Add, bx(v), bx(mk(TK::Float(off), Ty::Float, line))), Ty::Float, line);
        }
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
            return err(line, col, format!("`{}` does not work on {} and {}", super::expr::symbol(op), self.show(&lt), self.show(&rt)));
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

fn collect_unit_names(e: &Expr, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::UnitRef(n) | ExprKind::Ident(n) => out.push(n.clone()),
        ExprKind::Binary(_, a, b) => {
            collect_unit_names(a, out);
            collect_unit_names(b, out);
        }
        ExprKind::UnitLit { unit, .. } => collect_unit_names(unit, out),
        _ => {}
    }
}

/// Is `e` built only from unit names, `*`, `/` and `**` with whole-number exponents?
fn is_unit_expr(e: &Expr, units: &HashMap<String, (f64, Dims)>) -> bool {
    match &e.kind {
        ExprKind::UnitRef(n) | ExprKind::Ident(n) => units.contains_key(n),
        ExprKind::Binary(BinOp::Mul | BinOp::Div, a, b) => is_unit_expr(a, units) && is_unit_expr(b, units),
        ExprKind::Binary(BinOp::Pow, a, b) => is_unit_expr(a, units) && matches!(b.kind, ExprKind::Int(_)),
        _ => false,
    }
}

/// Source-like text of a unit expression, e.g. `km/hour`.
fn unit_text(e: &Expr) -> String {
    match &e.kind {
        ExprKind::UnitRef(n) | ExprKind::Ident(n) => n.clone(),
        ExprKind::Binary(op, a, b) => {
            let o = match op {
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Pow => "^",
                _ => "?",
            };
            let r = match &b.kind {
                ExprKind::Int(k) => k.to_string(),
                _ => unit_text(b),
            };
            let r = if matches!(b.kind, ExprKind::Binary(..)) { format!("({r})") } else { r };
            format!("{}{o}{r}", unit_text(a))
        }
        _ => "?".into(),
    }
}
