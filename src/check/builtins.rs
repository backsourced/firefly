//! Built-in functions and methods. Most map straight onto runtime functions and are
//! described by a tiny signature language:
//!   i int, f float, s string, b bool, v void, A..K type variables,
//!   L<T> List, M<K,V> Map, [T] array.

use super::expr::mk;
use super::*;

/// (name, runtime function, signature, appends source line, is a method of its first parameter)
pub type Entry = (&'static str, &'static str, &'static str, bool, bool);

pub const TABLE: &[Entry] = &[
    // math
    ("sin", "firefly_sin", "f->f", false, false),
    ("cos", "firefly_cos", "f->f", false, false),
    ("tan", "firefly_tan", "f->f", false, false),
    ("asin", "firefly_asin", "f->f", false, false),
    ("acos", "firefly_acos", "f->f", false, false),
    ("atan", "firefly_atan", "f->f", false, false),
    ("sinh", "firefly_sinh", "f->f", false, false),
    ("cosh", "firefly_cosh", "f->f", false, false),
    ("tanh", "firefly_tanh", "f->f", false, false),
    ("exp", "firefly_exp", "f->f", false, false),
    ("ln", "firefly_ln", "f->f", false, false),
    ("log10", "firefly_log10", "f->f", false, false),
    ("round", "firefly_round", "f->f", false, false),
    ("cbrt", "firefly_cbrt", "f->f", false, false),
    ("pow", "firefly_pow", "f,f->f", false, false),
    ("atan2", "firefly_atan2", "f,f->f", false, false),
    ("hypot", "firefly_hypot", "f,f->f", false, false),
    ("rand", "firefly_rand", "->f", false, false),
    ("seed", "firefly_seed", "i->v", false, false),
    ("clock", "firefly_clock", "->f", false, false),
    // process / memory / io
    ("exit", "firefly_exit", "i->v", false, false),
    ("flush", "firefly_flush", "->v", false, false),
    ("gc", "firefly_gc_collect", "->v", false, false),
    ("heap_bytes", "firefly_heap_bytes", "->i", false, false),
    ("args", "firefly_args", "->L<s>", false, false),
    ("file_exists", "firefly_file_exists", "s->b", false, false),
    ("last_error", "firefly_last_error", "->s", false, false),
    ("chr", "firefly_str_from_code", "i->s", false, false),
    ("__read_line", "firefly_read_line", "->s", false, false),
    ("__read_file", "firefly_read_file", "s->s", false, false),
    ("__write_file", "firefly_write_file", "s,s,b->b", false, false),
    // strings
    ("substr", "firefly_str_substr", "s,i,i->s", true, true),
    ("find_from", "firefly_str_find", "s,s,i->i", false, true),
    ("upper", "firefly_str_upper", "s->s", false, true),
    ("lower", "firefly_str_lower", "s->s", false, true),
    ("trim", "firefly_str_trim", "s->s", false, true),
    ("replace", "firefly_str_replace", "s,s,s->s", false, true),
    ("split", "firefly_str_split", "s,s->L<s>", false, true),
    ("char_at", "firefly_str_char_at", "s,i->s", true, true),
    ("code", "firefly_str_code", "s,i->i", true, true),
    ("repeat", "firefly_str_repeat", "s,i->s", false, true),
    ("is_int", "firefly_str_is_int", "s->b", false, true),
    ("__to_int", "firefly_str_to_int", "s->i", false, true),
    ("is_float", "firefly_str_is_float", "s->b", false, true),
    ("__to_float", "firefly_str_to_float", "s->f", false, true),
    // lists
    ("push", "firefly_list_push", "L<A>,A->v", false, true),
    ("pop", "firefly_list_pop", "L<A>->A", true, true),
    ("insert", "firefly_list_insert", "L<A>,i,A->v", true, true),
    ("remove", "firefly_list_remove", "L<A>,i->A", true, true),
    ("clear", "firefly_list_clear", "L<A>->v", false, true),
    // maps
    ("has", "firefly_map_has", "M<A,B>,A->b", false, true),
    ("get", "firefly_map_get", "M<A,B>,A->B", true, true),
    ("set", "firefly_map_set", "M<A,B>,A,B->v", false, true),
    ("remove", "firefly_map_remove", "M<A,B>,A->b", false, true),
    ("clear", "firefly_map_clear", "M<A,B>->v", false, true),
    ("keys", "firefly_map_keys", "M<A,B>->L<A>", false, true),
    ("values", "firefly_map_values", "M<A,B>->L<B>", false, true),
    // arrays
    ("copy", "firefly_arr_copy", "[A]->[A]", false, true),
];

const HAND_CODED: &[&str] = &[
    "print", "write", "len", "str", "repr", "fmt", "int", "float", "sqrt", "floor", "ceil", "abs", "min", "max", "sum",
    "dot", "copy", "panic", "__is_null", "__arr_alloc",
];

impl Checker {
    fn sig_ty(&mut self, cs: &[char], i: &mut usize, vars: &mut HashMap<char, Ty>) -> Ty {
        let c = cs[*i];
        *i += 1;
        match c {
            'i' => Ty::Int,
            'f' => Ty::Float,
            's' => Ty::Str,
            'b' => Ty::Bool,
            'v' => Ty::Void,
            'L' => {
                *i += 1; // <
                let t = self.sig_ty(cs, i, vars);
                *i += 1; // >
                Ty::List(Box::new(t))
            }
            'M' => {
                *i += 1;
                let k = self.sig_ty(cs, i, vars);
                *i += 1; // ,
                let v = self.sig_ty(cs, i, vars);
                *i += 1;
                Ty::Map(Box::new(k), Box::new(v))
            }
            '[' => {
                let t = self.sig_ty(cs, i, vars);
                *i += 1;
                Ty::Array(Box::new(t))
            }
            v if v.is_ascii_uppercase() => {
                if let Some(t) = vars.get(&v) {
                    t.clone()
                } else {
                    let t = self.fresh();
                    vars.insert(v, t.clone());
                    t
                }
            }
            other => panic!("bad builtin signature character '{other}'"),
        }
    }

    pub fn parse_sig(&mut self, sig: &str) -> (Vec<Ty>, Ty) {
        let (p, r) = sig.split_once("->").expect("signature has ->");
        let mut vars = HashMap::new();
        let mut params = Vec::new();
        if !p.is_empty() {
            // split on top-level commas
            let mut depth = 0;
            let mut cur = String::new();
            for ch in p.chars() {
                match ch {
                    '<' | '[' => depth += 1,
                    '>' | ']' => depth -= 1,
                    _ => {}
                }
                if ch == ',' && depth == 0 {
                    let cs: Vec<char> = cur.chars().collect();
                    params.push(self.sig_ty(&cs, &mut 0, &mut vars));
                    cur.clear();
                } else {
                    cur.push(ch);
                }
            }
            let cs: Vec<char> = cur.chars().collect();
            params.push(self.sig_ty(&cs, &mut 0, &mut vars));
        }
        let cs: Vec<char> = r.chars().collect();
        let ret = self.sig_ty(&cs, &mut 0, &mut vars);
        (params, ret)
    }

    /// Find a table method for a receiver type.
    pub fn builtin_method(&mut self, recv: &Ty, name: &str) -> Option<(usize, Vec<Ty>, Ty)> {
        for (i, e) in TABLE.iter().enumerate() {
            if e.4 && e.0 == name {
                let (ps, r) = self.parse_sig(e.2);
                if self.try_unify(&ps[0], recv) {
                    return Some((i, ps, r));
                }
            }
        }
        None
    }

    /// Build the runtime call for a table entry from checked arguments.
    pub fn table_call(&mut self, entry: usize, ret: Ty, args: Vec<TExpr>, line: u32) -> TExpr {
        let e = &TABLE[entry];
        mk(TK::Intr(Intr::Rt(e.1, e.3), args), ret, line)
    }

    pub fn is_builtin_name(&self, name: &str) -> bool {
        HAND_CODED.contains(&name) || TABLE.iter().any(|e| !e.4 && e.0 == name)
    }

    /// Check a call to a built-in function by name; `Ok(None)` if `name` is not one.
    pub fn check_builtin_call(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
        want: Option<&Ty>,
    ) -> Result<Option<TExpr>> {
        if !self.is_builtin_name(name) {
            return Ok(None);
        }
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            return err(a.value.line, a.value.col, format!("built-in function '{name}' takes positional arguments"));
        }
        let n = args.len();
        let arity = |k: usize| -> Result<()> {
            if n != k {
                err(line, col, format!("'{name}' expects {k} argument(s), but {n} were given"))
            } else {
                Ok(())
            }
        };
        let r = match name {
            "print" | "write" => {
                let mut xs = Vec::new();
                for a in args {
                    let t = self.check_expr(&a.value, None)?;
                    if matches!(self.shallow(&t.ty), Ty::Void) {
                        return err(a.value.line, a.value.col, "cannot print a void value");
                    }
                    xs.push(t);
                }
                mk(TK::Intr(Intr::Print { newline: name == "print" }, xs), Ty::Void, line)
            }
            "len" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                let (a, c) = (args[0].value.line, args[0].value.col);
                match self.shallow(&x.ty) {
                    Ty::Array(_) => mk(TK::Intr(Intr::ArrLen, vec![x]), Ty::Int, line),
                    Ty::List(_) => mk(TK::Intr(Intr::ListLen, vec![x]), Ty::Int, line),
                    Ty::Str => mk(TK::Intr(Intr::StrLen, vec![x]), Ty::Int, line),
                    Ty::Map(..) => mk(TK::Intr(Intr::Rt("firefly_map_len", false), vec![x]), Ty::Int, line),
                    t => return err(a, c, format!("len() needs an array, list, string or map, found {}", self.show(&t))),
                }
            }
            "str" | "repr" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                if matches!(self.shallow(&x.ty), Ty::Void) {
                    return err(args[0].value.line, args[0].value.col, "cannot convert a void value to a string");
                }
                mk(TK::Intr(Intr::ToStr(name == "repr"), vec![x]), Ty::Str, line)
            }
            "fmt" => {
                arity(2)?;
                let x = self.check_to(&args[0].value, &Ty::Float)?;
                let d = self.check_to(&args[1].value, &Ty::Int)?;
                mk(TK::Intr(Intr::Rt("firefly_str_fmt_float", false), vec![x, d]), Ty::Str, line)
            }
            "int" | "float" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                let t = self.shallow(&x.ty);
                let (a, c) = (args[0].value.line, args[0].value.col);
                match (name, t) {
                    ("int", Ty::Int) | ("float", Ty::Float) => x,
                    ("int", Ty::Float) => mk(TK::FloatToInt(Box::new(x)), Ty::Int, line),
                    ("float", Ty::Int) => mk(TK::IntToFloat(Box::new(x)), Ty::Float, line),
                    ("int", Ty::Bool) => mk(
                        TK::If(Box::new(x), Box::new(mk(TK::Int(1), Ty::Int, line)), Box::new(mk(TK::Int(0), Ty::Int, line))),
                        Ty::Int,
                        line,
                    ),
                    (_, Ty::Str) => {
                        return err(a, c, format!("use parse_{name}(s) to convert a string to a number"));
                    }
                    (_, t) => return err(a, c, format!("cannot convert {} to {name}", self.show(&t))),
                }
            }
            "sqrt" | "floor" | "ceil" => {
                arity(1)?;
                let x = self.check_to(&args[0].value, &Ty::Float)?;
                let k = match name {
                    "sqrt" => Intr::Sqrt,
                    "floor" => Intr::Floor,
                    _ => Intr::Ceil,
                };
                mk(TK::Intr(k, vec![x]), Ty::Float, line)
            }
            "abs" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                match self.shallow(&x.ty) {
                    t @ (Ty::Int | Ty::Float) => mk(TK::Intr(Intr::Abs, vec![x]), t, line),
                    t => return err(args[0].value.line, args[0].value.col, format!("abs() needs a number, found {}", self.show(&t))),
                }
            }
            "min" | "max" => {
                arity(2)?;
                let a = self.check_expr(&args[0].value, None)?;
                let b = self.check_expr(&args[1].value, None)?;
                let (ta, tb) = (self.shallow(&a.ty), self.shallow(&b.ty));
                if !(ta.is_num() && tb.is_num()) {
                    return err(
                        line,
                        col,
                        format!("{name}() needs two numbers, found {} and {}", self.show(&ta), self.show(&tb)),
                    );
                }
                let (a, b, t) = self.promote(a, b);
                mk(TK::Intr(if name == "min" { Intr::Min } else { Intr::Max }, vec![a, b]), t, line)
            }
            "sum" | "copy" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                let t = self.shallow(&x.ty);
                let (a, c) = (args[0].value.line, args[0].value.col);
                match (name, &t) {
                    ("copy", Ty::Array(_)) => mk(TK::Intr(Intr::Rt("firefly_arr_copy", false), vec![x]), t.clone(), line),
                    ("sum", Ty::Array(el)) => match self.shallow(el) {
                        Ty::Int => mk(TK::Intr(Intr::Rt("firefly_sum_i", false), vec![x]), Ty::Int, line),
                        Ty::Float => mk(TK::Intr(Intr::Rt("firefly_sum_f", false), vec![x]), Ty::Float, line),
                        _ => return err(a, c, "sum() needs an int[] or float[]"),
                    },
                    _ => return err(a, c, format!("{name}() needs an array, found {}", self.show(&t))),
                }
            }
            "dot" => {
                arity(2)?;
                let x = self.check_expr(&args[0].value, None)?;
                let y = self.check_expr(&args[1].value, Some(&x.ty))?;
                let (tx, ty_) = (self.shallow(&x.ty), self.shallow(&y.ty));
                match (&tx, &ty_) {
                    (Ty::Array(a), Ty::Array(b)) if self.shallow(a) == self.shallow(b) => match self.shallow(a) {
                        Ty::Int => mk(TK::Intr(Intr::Rt("firefly_dot_i", true), vec![x, y]), Ty::Int, line),
                        Ty::Float => mk(TK::Intr(Intr::Rt("firefly_dot_f", true), vec![x, y]), Ty::Float, line),
                        _ => return err(line, col, "dot() needs int[] or float[] arguments"),
                    },
                    _ => {
                        return err(
                            line,
                            col,
                            format!("dot() needs two arrays of the same type, found {} and {}", self.show(&tx), self.show(&ty_)),
                        )
                    }
                }
            }
            "panic" => {
                arity(1)?;
                let m = self.check_to(&args[0].value, &Ty::Str)?;
                mk(TK::Intr(Intr::Panic, vec![m]), Ty::Never, line)
            }
            "__is_null" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                mk(TK::Intr(Intr::IsNull, vec![x]), Ty::Bool, line)
            }
            "__arr_alloc" => {
                arity(1)?;
                let n = self.check_to(&args[0].value, &Ty::Int)?;
                let el = self.fresh();
                let t = Ty::Array(Box::new(el));
                if let Some(w) = want {
                    self.try_unify(&t, w);
                }
                mk(TK::Intr(Intr::ArrNew, vec![n]), t, line)
            }
            _ => {
                // table-driven free function
                let idx = TABLE.iter().position(|e| !e.4 && e.0 == name).unwrap();
                let (ps, ret) = self.parse_sig(TABLE[idx].2);
                arity(ps.len())?;
                let mut xs = Vec::new();
                for (a, p) in args.iter().zip(&ps) {
                    xs.push(self.check_to(&a.value, p)?);
                }
                self.table_call(idx, ret, xs, line)
            }
        };
        Ok(Some(r))
    }

    /// Promote two numeric operands to a common type.
    pub fn promote(&mut self, a: TExpr, b: TExpr) -> (TExpr, TExpr, Ty) {
        let (ta, tb) = (self.shallow(&a.ty), self.shallow(&b.ty));
        match (ta, tb) {
            (Ty::Int, Ty::Float) => {
                let l = a.line;
                (mk(TK::IntToFloat(Box::new(a)), Ty::Float, l), b, Ty::Float)
            }
            (Ty::Float, Ty::Int) => {
                let l = b.line;
                (a, mk(TK::IntToFloat(Box::new(b)), Ty::Float, l), Ty::Float)
            }
            (t, _) => (a, b, t),
        }
    }
}
