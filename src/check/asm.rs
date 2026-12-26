//! Inline assembly (GCC extended-asm syntax, C backend only).
//!
//!     asm("nop")                                            // statement, no operands
//!     asm("mfence", clobbers: "memory")
//!     int t = asm_int("rdtsc; shl $32, %%rdx; or %%rdx, %%rax", out: "=a", clobbers: "rdx")
//!     int s = asm_int("lea (%1,%2), %0", a, b)              // inputs: %1, %2 (int -> "r")
//!     float r = asm_float("sqrtsd %1, %0", x)               // float inputs/outputs -> "x"
//!
//! Operands are numbered output first (`%0`), then the inputs in order. Named options:
//! `out:` the output constraint (default `=r` / `=x`), `inputs:` comma-separated input constraints
//! (default `r` for int/bool, `x` for float), `clobbers:` comma-separated clobber list. With any
//! operand or clobber the template is extended asm (write registers as `%%rax`); a bare
//! `asm("...")` is basic asm. Templates must be string literals. The code is architecture
//! specific and is passed to the C compiler unchanged.

use super::expr::mk;
use super::*;
use crate::hir::AsmSpec;

impl Checker {
    /// `asm`, `asm_int`, `asm_float`; `Ok(None)` if `name` is not one of them (or is user-defined).
    pub fn check_asm_call(&mut self, name: &str, args: &[Arg], line: u32, col: u32) -> Result<Option<TExpr>> {
        let ret = match name {
            "asm" => Ty::Void,
            "asm_int" => Ty::Int,
            "asm_float" => Ty::Float,
            _ => return Ok(None),
        };
        crate::access::raw_code(line, col, "`asm`")?;
        let lit = |a: &Arg, what: &str| -> Result<String> {
            match &a.value.kind {
                ExprKind::Str(s) => Ok(s.clone()),
                _ => err(a.value.line, a.value.col, format!("the {what} of `{name}` must be a string literal")),
            }
        };
        let Some(first) = args.first().filter(|a| a.name.is_none()) else {
            return err(line, col, format!("`{name}` needs the assembly template as its first argument, e.g. {name}(\"nop\")"));
        };
        let template = lit(first, "template")?;
        let (mut out, mut ins_c, mut clobbers) = (None, None, String::new());
        let mut inputs = Vec::new();
        for a in &args[1..] {
            match a.name.as_deref() {
                None => inputs.push(a),
                Some("out") => out = Some(lit(a, "output constraint")?),
                Some("inputs") => ins_c = Some(lit(a, "input constraint list")?),
                Some("clobbers") => clobbers = lit(a, "clobber list")?,
                Some(o) => return err(a.value.line, a.value.col, format!("`{name}` has no option '{o}' (use out:, inputs:, clobbers:)")),
            }
        }
        if ret == Ty::Void && out.is_some() {
            return err(line, col, "`asm` has no result; use asm_int or asm_float for an output operand");
        }
        let mut xs = Vec::new();
        let mut defaults = Vec::new();
        for a in inputs {
            let v = self.check_expr(&a.value, None)?;
            let t = self.shallow(&v.ty);
            let (v, c) = match t {
                Ty::Float => (v, "x"),
                Ty::Int | Ty::Bool | Ty::Char | Ty::Sized(_) => (v, "r"),
                Ty::Var(_) => (self.coerce(v, &Ty::Int, a.value.line, a.value.col)?, "r"),
                t => return err(a.value.line, a.value.col, format!("inline assembly inputs must be int, float or bool, found {}", self.show(&t))),
            };
            defaults.push(c.to_string());
            xs.push(v);
        }
        let ins: Vec<String> = match ins_c {
            Some(s) => {
                let v: Vec<String> = s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                if v.len() != xs.len() {
                    return err(line, col, format!("`inputs:` lists {} constraint(s) for {} input(s)", v.len(), xs.len()));
                }
                v
            }
            None => defaults,
        };
        // default outputs are early-clobber: a template that writes %0 before reading every
        // input stays correct whichever registers the C compiler picks (clang reuses an input
        // register for a plain "=r" output; gcc usually does not)
        let out = match ret {
            Ty::Void => None,
            Ty::Float => Some(out.unwrap_or_else(|| "=&x".into())),
            _ => Some(out.unwrap_or_else(|| "=&r".into())),
        };
        if let Some(o) = &out {
            if !o.starts_with('=') && !o.starts_with('+') {
                return err(line, col, format!("output constraint '{o}' must start with '=' (e.g. \"=r\", \"=a\")"));
            }
        }
        let clobbers = clobbers.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
        self.uses_asm = true;
        let spec = AsmSpec { template, out, ins, clobbers };
        Ok(Some(mk(TK::Intr(Intr::Asm(Box::new(spec)), xs), ret, line)))
    }
}
