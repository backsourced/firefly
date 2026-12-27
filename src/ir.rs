//! The written-down form of a checked program: what lies between the first half of the compiler (which
//! reads and checks Firefly) and the second (which makes machine code or C). docs/ir.md describes it.
//!
//! `firefly emit-ir FILE` writes it, and `firefly run`, `build` and `emit-c` read it from an `.ffir` file, so
//! either half can be replaced by a program that knows nothing but this format. `VERSION` changes
//! with every change that a reader or writer of the format has to know about.

use crate::ast::BinOp;
use crate::hir::*;
use std::collections::HashMap;
use std::fmt::Write as _;

pub const VERSION: u32 = 1;

/// Deeper than any program the checker accepts, and safe on the stack of the compiler.
const MAX_DEPTH: u32 = 12_000;

const OPS: &[(BinOp, &str)] = &[
    (BinOp::Add, "add"),
    (BinOp::Sub, "sub"),
    (BinOp::Mul, "mul"),
    (BinOp::AddW, "addw"),
    (BinOp::SubW, "subw"),
    (BinOp::MulW, "mulw"),
    (BinOp::Div, "div"),
    (BinOp::Rem, "rem"),
    (BinOp::Pow, "pow"),
    (BinOp::BitAnd, "and"),
    (BinOp::BitOr, "or"),
    (BinOp::BitXor, "xor"),
    (BinOp::Shl, "shl"),
    (BinOp::Shr, "shr"),
    (BinOp::Lt, "lt"),
    (BinOp::Le, "le"),
    (BinOp::Gt, "gt"),
    (BinOp::Ge, "ge"),
    (BinOp::Eq, "eq"),
    (BinOp::Ne, "ne"),
    (BinOp::And, "both"),
    (BinOp::Or, "either"),
];

const SHAPES: &[(Shape, &str)] = &[(Shape::AA, "aa"), (Shape::AS, "as"), (Shape::SA, "sa")];

/// Operations without a parameter of their own.
const PLAIN: &[(Intr, &str)] = &[
    (Intr::Sqrt, "sqrt"),
    (Intr::Floor, "floor"),
    (Intr::Ceil, "ceil"),
    (Intr::Abs, "abs"),
    (Intr::Min, "min"),
    (Intr::Max, "max"),
    (Intr::ArrLen, "arr_len"),
    (Intr::ListLen, "list_len"),
    (Intr::StrLen, "str_len"),
    (Intr::ListGet, "list_get"),
    (Intr::ListSet, "list_set"),
    (Intr::ListSort, "list_sort"),
    (Intr::ArrNew, "arr_new"),
    (Intr::ListNew, "list_new"),
    (Intr::MapNew, "map_new"),
    (Intr::IsNull, "is_null"),
    (Intr::TryMark, "try_mark"),
    (Intr::Yield, "yield"),
    (Intr::Panic, "panic"),
    (Intr::HashOp, "hash"),
];

fn name_in<T: PartialEq>(table: &[(T, &'static str)], x: &T) -> &'static str {
    table.iter().find(|(t, _)| t == x).map_or("?", |(_, n)| n)
}

// ---- writing ----

/// The whole program as text. The same program always gives the same text.
pub fn write(prog: &Program) -> String {
    let mut w = Writer { out: String::new(), types: HashMap::new(), list: Vec::new(), depth: 0 };
    w.program(prog);
    // the types were numbered while the rest was written, and come first
    let mut s = format!("firefly-ir {VERSION}\n");
    for (i, t) in w.list.iter().enumerate() {
        let _ = writeln!(s, "(type {i} {t})");
    }
    s.push_str(&w.out);
    s
}

struct Writer {
    out: String,
    types: HashMap<Ty, usize>,
    /// the written form of each type, by number
    list: Vec<String>,
    depth: usize,
}

fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 32 || c as u32 == 127 => {
                let _ = write!(o, "\\{:02x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// `file:line`, or `0` where there is none.
fn place(line: u32) -> String {
    match (line >> 20, line & 0xF_FFFF) {
        (0, l) => l.to_string(),
        (f, l) => format!("{f}:{l}"),
    }
}

impl Writer {
    fn ty(&mut self, t: &Ty) -> usize {
        if let Some(n) = self.types.get(t) {
            return *n;
        }
        // (parts first, so that each type only refers to earlier ones)
        let all = |w: &mut Self, ts: &[Ty]| ts.iter().map(|t| format!(" {}", w.ty(t))).collect::<String>();
        let s = match t {
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
            Ty::Char => "char".into(),
            Ty::Sized(k) => k.name().into(),
            Ty::F32 => "f32".into(),
            Ty::Unit(d) => format!("(unit{})", d.iter().map(|(n, e)| format!(" {} {e}", quote(n))).collect::<String>()),
            Ty::Bool => "bool".into(),
            Ty::Str => "string".into(),
            Ty::Void => "void".into(),
            Ty::Never => "never".into(),
            Ty::Array(t) => format!("(array {})", self.ty(t)),
            Ty::List(t) => format!("(list {})", self.ty(t)),
            Ty::Map(k, v) => format!("(map {} {})", self.ty(k), self.ty(v)),
            Ty::Tuple(ts) => format!("(tuple{})", all(self, ts)),
            Ty::Fn(ps, r) => format!("(fn {}{})", self.ty(r), all(self, ps)),
            Ty::Adt(n, args) => format!("(named {}{})", quote(n), all(self, args)),
            Ty::Nullable(t) => format!("(nullable {})", self.ty(t)),
            Ty::Var(n) => format!("(var {n})"),
        };
        self.list.push(s);
        self.types.insert(t.clone(), self.list.len() - 1);
        self.list.len() - 1
    }

    fn line(&mut self) {
        self.out.push('\n');
        for _ in 0..self.depth {
            self.out.push(' ');
        }
    }

    fn put(&mut self, s: impl std::fmt::Display) {
        let _ = write!(self.out, " {s}");
    }

    fn opt(&mut self, n: Option<usize>) {
        match n {
            Some(n) => self.put(n),
            None => self.put('_'),
        }
    }

    fn program(&mut self, p: &Program) {
        let w = |s: &mut Self, t: String| s.out.push_str(&t);
        for f in crate::debuginfo::portable_files(p) {
            w(self, format!("(file {})\n", quote(f)));
        }
        w(self, format!("(main {})\n", p.main));
        let mut adts: Vec<(&Ty, &AdtInfo)> = p.adts.iter().collect();
        // (`P` and the cell of a `P?` are shown alike)
        adts.sort_by_cached_key(|(t, _)| (t.display(), format!("{t:?}")));
        for (t, info) in adts {
            let t = self.ty(t);
            match info {
                AdtInfo::Struct { name, fields } => {
                    w(self, format!("(struct {t} {}", quote(name)));
                    for (n, ft) in fields {
                        let ft = self.ty(ft);
                        w(self, format!(" ({} {ft})", quote(n)));
                    }
                }
                AdtInfo::Enum { name, variants } => {
                    w(self, format!("(enum {t} {}", quote(name)));
                    for (n, tys) in variants {
                        w(self, format!(" ({}", quote(n)));
                        for x in tys {
                            let x = self.ty(x);
                            self.put(x);
                        }
                        w(self, ")".into());
                    }
                }
            }
            w(self, ")\n".into());
        }
        let mut values: Vec<&str> = p.vl.value_types().filter_map(|t| if let Ty::Adt(n, _) = t { Some(n.as_str()) } else { None }).collect();
        values.sort();
        values.dedup();
        for n in values {
            w(self, format!("(value {})\n", quote(n)));
        }
        for t in &p.globals {
            let t = self.ty(t);
            w(self, format!("(global {t})\n"));
        }
        for x in &p.externs {
            let ret = self.ty(&x.ret);
            w(self, format!("(extern {} {ret} {} {}", quote(&x.sym), x.variadic as u8, x.named));
            for t in &x.params {
                let t = self.ty(t);
                self.put(t);
            }
            w(self, ")\n".into());
        }
        for l in &p.links {
            w(self, format!("(link {})\n", quote(l)));
        }
        if p.uses_asm {
            w(self, "(asm)\n".into());
        }
        w(self, format!("(slots {}", p.n_slots));
        for s in &p.slot_single {
            self.opt(*s);
        }
        w(self, ")\n".into());
        for v in &p.vtables {
            let t = self.ty(&v.ty);
            w(self, format!("(vtable {t} ("));
            w(self, v.ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(" "));
            w(self, ")".into());
            for s in &v.slots {
                self.opt(*s);
            }
            w(self, ")\n".into());
        }
        for (i, f) in p.funcs.iter().enumerate() {
            self.func(p, i, f);
        }
    }

    fn func(&mut self, p: &Program, i: usize, f: &TFunc) {
        let ret = self.ty(&f.ret);
        let shown = p.dbg.fn_names.get(i).map_or("", |s| s.as_str());
        let at = place(p.dbg.fn_lines.get(i).copied().unwrap_or(0));
        let _ = write!(self.out, "(func {i} {} {} {at} {ret} (", quote(&f.name), quote(shown));
        self.out.push_str(&f.params.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" "));
        self.out.push_str(") (");
        let names = p.dbg.var_names.get(i);
        for (k, t) in f.var_tys.iter().enumerate() {
            let t = self.ty(t);
            let n = names.and_then(|v| v.get(k)).map_or("", |s| s.as_str());
            let _ = write!(self.out, "{}({t} {})", if k == 0 { "" } else { " " }, quote(n));
        }
        self.out.push(')');
        self.depth = 1;
        self.stmts(&f.body);
        self.depth = 0;
        self.out.push_str(")\n");
    }

    /// Statements in brackets, each on a line of its own.
    fn stmts(&mut self, ss: &[TStmt]) {
        self.out.push_str(" (");
        self.depth += 1;
        for s in ss {
            self.line();
            self.stmt(s);
        }
        self.depth -= 1;
        self.out.push(')');
    }

    fn stmt(&mut self, s: &TStmt) {
        let open = |w: &mut Self, t: String| {
            w.out.push('(');
            w.out.push_str(&t);
        };
        match s {
            TStmt::Let(v, e) => {
                open(self, format!("let {v}"));
                if let Some(e) = e {
                    self.expr(e);
                }
            }
            TStmt::Set(v, e) => {
                open(self, format!("set {v}"));
                self.expr(e);
            }
            TStmt::SetGlobal(g, e) => {
                open(self, format!("set_global {g}"));
                self.expr(e);
            }
            TStmt::SetIndex { arr, idx, op, val, line } => {
                open(self, format!("set_index {} {}", place(*line), op.map_or("_", |o| name_in(OPS, &o))));
                [arr, idx, val].into_iter().for_each(|e| self.expr(e));
            }
            TStmt::SetField { obj, idx, val } => {
                open(self, format!("set_field {idx}"));
                self.expr(obj);
                self.expr(val);
            }
            TStmt::Expr(e) => {
                open(self, "do".into());
                self.expr(e);
            }
            TStmt::While(c, b) => {
                open(self, "while".into());
                self.expr(c);
                self.stmts(b);
            }
            TStmt::For { var, start, end, inclusive, step, body } => {
                open(self, format!("for {var} {} {step}", *inclusive as u8));
                self.expr(start);
                self.expr(end);
                self.stmts(body);
            }
            TStmt::Break => open(self, "break 0".into()),
            TStmt::Continue => open(self, "continue 0".into()),
            TStmt::BreakN(n) => open(self, format!("break {n}")),
            TStmt::ContinueN(n) => open(self, format!("continue {n}")),
            TStmt::Return(e) => {
                open(self, "return".into());
                if let Some(e) = e {
                    self.expr(e);
                }
            }
        }
        self.out.push(')');
    }

    fn exprs(&mut self, es: &[TExpr]) {
        es.iter().for_each(|e| self.expr(e));
    }

    fn expr(&mut self, e: &TExpr) {
        let t = self.ty(&e.ty);
        let at = place(e.line);
        let mut tag = |name: &str| {
            let _ = write!(self.out, " ({name} {t} {at}");
        };
        match &e.kind {
            TK::Int(n) => {
                tag("int");
                self.put(n);
            }
            TK::Float(x) => {
                tag("float");
                self.put(format!("{:016x}", x.to_bits()));
            }
            TK::Bool(b) => {
                tag("bool");
                self.put(*b as u8);
            }
            TK::Str(s) => {
                tag("text");
                self.put(quote(s));
            }
            TK::Unit => tag("nothing"),
            TK::Var(v) => {
                tag("var");
                self.put(v);
            }
            TK::Global(g) => {
                tag("global");
                self.put(g);
            }
            TK::Neg(a) => {
                tag("neg");
                self.expr(a);
            }
            TK::Not(a) => {
                tag("not");
                self.expr(a);
            }
            TK::Bin(op, a, b) => {
                tag(name_in(OPS, op));
                self.expr(a);
                self.expr(b);
            }
            TK::ArrBin(op, shape, a, b) => {
                tag("arrays");
                self.put(name_in(OPS, op));
                self.put(name_in(SHAPES, shape));
                self.expr(a);
                self.expr(b);
            }
            TK::And(a, b) => {
                tag("both");
                self.expr(a);
                self.expr(b);
            }
            TK::Or(a, b) => {
                tag("either");
                self.expr(a);
                self.expr(b);
            }
            TK::Call(f, args) => {
                tag("call");
                self.target(f);
                self.exprs(args);
            }
            TK::CallClosure(f, args) => {
                tag("call_closure");
                self.expr(f);
                self.exprs(args);
            }
            TK::CallVirtual { slot, args } => {
                tag("call_virtual");
                self.put(slot);
                self.exprs(args);
            }
            TK::ClassAlloc => tag("alloc"),
            TK::FuncValue(f) => {
                tag("function");
                self.target(f);
            }
            TK::MakeClosure { func, captures } => {
                tag("closure");
                self.put(func);
                self.exprs(captures);
            }
            TK::Intr(i, args) => {
                match i {
                    Intr::Print { newline } => {
                        tag("print");
                        self.put(*newline as u8);
                    }
                    Intr::Rt(name, line) => {
                        tag("rt");
                        self.put(name);
                        self.put(*line as u8);
                    }
                    Intr::Extern(n) => {
                        tag("extern");
                        self.put(n);
                    }
                    Intr::FnAddr(n) => {
                        tag("address");
                        self.put(n);
                    }
                    Intr::EnvLoad(n) => {
                        tag("captured");
                        self.put(n);
                    }
                    Intr::ToStr(q) => {
                        tag("to_text");
                        self.put(*q as u8);
                    }
                    Intr::EqOp(neg) => {
                        tag("equal");
                        self.put(*neg as u8);
                    }
                    Intr::Asm(a) => {
                        tag("asm");
                        self.put(quote(&a.template));
                        self.put(a.out.as_deref().map_or("_".into(), quote));
                        for l in [&a.ins, &a.clobbers] {
                            self.put(format!("({})", l.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" ")));
                        }
                    }
                    plain => tag(name_in(PLAIN, plain)),
                }
                self.exprs(args);
            }
            TK::Index(a, i) => {
                tag("index");
                self.expr(a);
                self.expr(i);
            }
            TK::ArrLit(es) => {
                tag("array");
                self.exprs(es);
            }
            TK::StructNew(es) => {
                tag("new");
                self.exprs(es);
            }
            TK::TupleNew(es) => {
                tag("tuple");
                self.exprs(es);
            }
            TK::EnumNew { variant, fields } => {
                tag("variant");
                self.put(variant);
                self.exprs(fields);
            }
            TK::Field(a, i) => {
                tag("field");
                self.put(i);
                self.expr(a);
            }
            TK::Match { scrut, arms } => {
                tag("match");
                self.expr(scrut);
                self.depth += 1;
                for a in arms {
                    self.line();
                    self.out.push('(');
                    self.pat(&a.pat);
                    match &a.guard {
                        Some(g) => self.expr(g),
                        None => self.put('_'),
                    }
                    self.expr(&a.body);
                    self.out.push(')');
                }
                self.depth -= 1;
            }
            TK::If(c, a, b) => {
                tag("if");
                self.expr(c);
                self.depth += 1;
                for x in [a, b] {
                    self.line();
                    self.expr(x);
                }
                self.depth -= 1;
            }
            TK::Block(ss, r) => {
                tag("block");
                self.stmts(ss);
                self.expr(r);
            }
            TK::IntToFloat(a) => {
                tag("to_float");
                self.expr(a);
            }
            TK::Conv(a) => {
                tag("convert");
                self.expr(a);
            }
            TK::Wrap(a) => {
                tag("wrap");
                self.expr(a);
            }
            TK::FloatToInt(a) => {
                tag("to_int");
                self.expr(a);
            }
            TK::InBounds(a) => {
                tag("in_bounds");
                self.expr(a);
            }
        }
        self.out.push(')');
    }

    fn target(&mut self, f: &FnRef) {
        match f {
            FnRef::Done(n) => self.put(n),
            FnRef::Pending(..) => self.put('_'),
        }
    }

    fn pat(&mut self, p: &TPatN) {
        let t = self.ty(&p.ty);
        let mut tag = |name: &str| {
            let _ = write!(self.out, "({name} {t}");
        };
        match &p.pat {
            TPat::Wild => tag("any"),
            TPat::Bind(v) => {
                tag("bind");
                self.put(v);
            }
            TPat::Int(n) => {
                tag("int");
                self.put(n);
            }
            TPat::Float(x) => {
                tag("float");
                self.put(format!("{:016x}", x.to_bits()));
            }
            TPat::Bool(b) => {
                tag("bool");
                self.put(*b as u8);
            }
            TPat::Str(s) => {
                tag("text");
                self.put(quote(s));
            }
            TPat::Range(a, b) => {
                tag("range");
                self.put(a);
                self.put(b);
            }
            TPat::Variant { idx, fields } => {
                tag("variant");
                self.put(idx);
                self.pats(fields);
            }
            TPat::Tuple(ps) => {
                tag("tuple");
                self.pats(ps);
            }
        }
        self.out.push(')');
    }

    fn pats(&mut self, ps: &[TPatN]) {
        for p in ps {
            self.out.push(' ');
            self.pat(p);
        }
    }
}

// ---- reading ----

type Res<T> = Result<T, String>;

/// Reads what `write` wrote. Every number that refers to something is checked. That the types fit
/// together is not: like an object file, the text has to come from a compiler.
///
/// Such a text can hold anything that `unsafe` can, without the word, so a program with limits
/// can't come from one. This is asked here so that no way in can forget it.
pub fn read(text: &str) -> Res<Program> {
    if !firefly_rt::allow::raw() {
        return Err("a program in this form is not allowed to run with limits, as nothing in it is checked and it could get around them; run its source, or use `--allow-unsafe`, and then the limits protect from mistakes only".into());
    }
    // (deeply nested code needs more stack than some systems give a program)
    std::thread::scope(|s| {
        let deep = std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(s, || read_here(text));
        deep.map_err(|e| e.to_string())?.join().unwrap_or_else(|_| Err("this file is damaged".into()))
    })
}

fn read_here(text: &str) -> Res<Program> {
    let mut r = Reader { s: text, at: 0, types: Vec::new(), names: HashMap::new(), depth: 0, vars: 0, n_funcs: usize::MAX };
    match r.program() {
        Ok(p) => Ok(p),
        Err(e) => {
            let end = r.at.min(text.len());
            let line = text.as_bytes()[..end].iter().filter(|b| **b == b'\n').count() + 1;
            Err(format!("line {line}: {e}"))
        }
    }
}

struct Reader<'a> {
    s: &'a str,
    at: usize,
    types: Vec<Ty>,
    /// the functions of the runtime
    names: HashMap<&'static str, ()>,
    depth: u32,
    /// number of variables of the function being read
    vars: usize,
    /// number of functions; checked at the end, when it is known
    n_funcs: usize,
}

impl<'a> Reader<'a> {
    fn peek(&mut self) -> Option<u8> {
        let b = self.s.as_bytes();
        while self.at < b.len() && matches!(b[self.at], b' ' | b'\n' | b'\r' | b'\t') {
            self.at += 1;
        }
        b.get(self.at).copied()
    }

    fn open(&mut self) -> Res<()> {
        if self.peek() != Some(b'(') {
            return Err("expected `(`".into());
        }
        self.at += 1;
        Ok(())
    }

    fn close(&mut self) -> Res<()> {
        if self.peek() != Some(b')') {
            return Err("expected `)`".into());
        }
        self.at += 1;
        Ok(())
    }

    fn more(&mut self) -> bool {
        !matches!(self.peek(), Some(b')') | None)
    }

    fn word(&mut self) -> Res<&'a str> {
        self.peek();
        let s = self.s;
        let rest = &s.as_bytes()[self.at..];
        let n = rest.iter().position(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t' | b'(' | b')' | b'"')).unwrap_or(rest.len());
        if n == 0 {
            return Err("expected a word or a number".into());
        }
        let w = &s[self.at..self.at + n];
        self.at += n;
        Ok(w)
    }

    fn num<T: std::str::FromStr>(&mut self) -> Res<T> {
        let w = self.word()?;
        w.parse().map_err(|_| format!("`{w}` is not a number that fits here"))
    }

    fn flag(&mut self) -> Res<bool> {
        match self.word()? {
            "0" => Ok(false),
            "1" => Ok(true),
            w => Err(format!("expected 0 or 1, found `{w}`")),
        }
    }

    fn below(&mut self, limit: usize, what: &str) -> Res<usize> {
        let n: usize = self.num()?;
        if n >= limit {
            return Err(format!("there is no {what} {n}"));
        }
        Ok(n)
    }

    fn var(&mut self) -> Res<usize> {
        self.below(self.vars, "variable")
    }

    fn func_no(&mut self) -> Res<usize> {
        self.below(self.n_funcs, "function")
    }

    fn opt_func(&mut self) -> Res<Option<usize>> {
        self.peek();
        if self.s[self.at..].starts_with('_') {
            self.word()?;
            return Ok(None);
        }
        self.func_no().map(Some)
    }

    fn bits(&mut self) -> Res<f64> {
        let w = self.word()?;
        u64::from_str_radix(w, 16).map(f64::from_bits).map_err(|_| format!("`{w}` is not a decimal number as bits"))
    }

    fn place(&mut self) -> Res<u32> {
        let w = self.word()?;
        let (f, l) = w.split_once(':').unwrap_or(("0", w));
        match (f.parse::<u32>(), l.parse::<u32>()) {
            (Ok(f), Ok(l)) if f < 1 << 12 && l < 1 << 20 => Ok(f << 20 | l),
            _ => Err(format!("`{w}` is not a line")),
        }
    }

    fn text(&mut self) -> Res<String> {
        if self.peek() != Some(b'"') {
            return Err("expected a text in quotes".into());
        }
        self.at += 1;
        let mut out = String::new();
        let s = self.s;
        loop {
            let rest = &s[self.at..];
            let n = rest.find(['"', '\\']).ok_or("a text without its closing quote")?;
            out.push_str(&rest[..n]);
            self.at += n + 1;
            if rest.as_bytes()[n] == b'"' {
                return Ok(out);
            }
            let two = rest.as_bytes().get(n + 1..n + 3);
            let one = two.map(|t| t[0]).or(rest.as_bytes().get(n + 1).copied());
            match one {
                Some(b'"') => out.push('"'),
                Some(b'\\') => out.push('\\'),
                Some(b'n') => out.push('\n'),
                _ => {
                    let c = two.and_then(|t| std::str::from_utf8(t).ok()).and_then(|t| u8::from_str_radix(t, 16).ok()).filter(|c| *c < 128);
                    out.push(c.ok_or("a `\\` that stands for nothing")? as char);
                    self.at += 1;
                }
            }
            self.at += 1;
        }
    }

    fn ty(&mut self) -> Res<Ty> {
        let n = self.below(self.types.len(), "type")?;
        Ok(self.types[n].clone())
    }

    fn tys(&mut self) -> Res<Vec<Ty>> {
        let mut v = Vec::new();
        while self.more() {
            v.push(self.ty()?);
        }
        Ok(v)
    }

    /// `(type N ...)`, behind its first word
    fn type_def(&mut self) -> Res<Ty> {
        if self.peek() != Some(b'(') {
            return Ok(match self.word()? {
                "int" => Ty::Int,
                "float" => Ty::Float,
                "char" => Ty::Char,
                "f32" => Ty::F32,
                "bool" => Ty::Bool,
                "string" => Ty::Str,
                "void" => Ty::Void,
                "never" => Ty::Never,
                w => Ty::Sized(Sk::from_name(w).ok_or_else(|| format!("unknown type `{w}`"))?),
            });
        }
        self.open()?;
        let t = match self.word()? {
            "unit" => {
                let mut v = Vec::new();
                while self.more() {
                    v.push((self.text()?, self.num()?));
                }
                Ty::Unit(v)
            }
            "array" => Ty::Array(Box::new(self.ty()?)),
            "list" => Ty::List(Box::new(self.ty()?)),
            "map" => Ty::Map(Box::new(self.ty()?), Box::new(self.ty()?)),
            "tuple" => Ty::Tuple(self.tys()?),
            "fn" => {
                let r = self.ty()?;
                Ty::Fn(self.tys()?, Box::new(r))
            }
            "named" => Ty::Adt(self.text()?, self.tys()?),
            "nullable" => Ty::Nullable(Box::new(self.ty()?)),
            w => return Err(format!("unknown type `{w}`")),
        };
        self.close()?;
        Ok(t)
    }

    fn program(&mut self) -> Res<Program> {
        if self.word().ok() != Some("firefly-ir") {
            return Err("this is not a program written by `firefly emit-ir`".into());
        }
        let v: u32 = self.num()?;
        if v != VERSION {
            return Err(format!("this file has version {v} of the format, and this Firefly reads version {VERSION}: make it again with `firefly emit-ir`"));
        }
        self.names = firefly_rt::table().iter().map(|f| (f.name, ())).collect();
        let mut p = Program {
            funcs: vec![],
            main: 0,
            adts: HashMap::new(),
            vtables: vec![],
            n_slots: 0,
            slot_single: vec![],
            globals: vec![],
            externs: vec![],
            links: vec![],
            uses_asm: false,
            dbg: DebugInfo::default(),
            vl: Default::default(),
        };
        let mut values = std::collections::HashSet::new();
        // calls can go to functions further down, so their number is needed first
        self.n_funcs = self.s.lines().filter(|l| l.starts_with("(func ")).count();
        let (mut globals, mut externs) = (0, 0);
        while self.peek().is_some() {
            self.open()?;
            match self.word()? {
                "type" => {
                    let n: usize = self.num()?;
                    if n != self.types.len() {
                        return Err(format!("expected type {}, found {n}", self.types.len()));
                    }
                    let t = self.type_def()?;
                    self.types.push(t);
                }
                "file" => {
                    let f = self.text()?;
                    p.dbg.files.push(f);
                }
                "main" => p.main = self.func_no()?,
                "struct" => {
                    let (t, name) = (self.ty()?, self.text()?);
                    let mut fields = Vec::new();
                    while self.more() {
                        self.open()?;
                        fields.push((self.text()?, self.ty()?));
                        self.close()?;
                    }
                    p.adts.insert(t, AdtInfo::Struct { name, fields });
                }
                "enum" => {
                    let (t, name) = (self.ty()?, self.text()?);
                    let mut variants = Vec::new();
                    while self.more() {
                        self.open()?;
                        variants.push((self.text()?, self.tys()?));
                        self.close()?;
                    }
                    p.adts.insert(t, AdtInfo::Enum { name, variants });
                }
                "value" => {
                    values.insert(self.text()?);
                }
                "global" => {
                    p.globals.push(self.ty()?);
                    globals += 1;
                }
                "extern" => {
                    let (sym, ret, variadic, named) = (self.text()?, self.ty()?, self.flag()?, self.num()?);
                    p.externs.push(ExternSig { sym, params: self.tys()?, ret, variadic, named });
                    externs += 1;
                }
                "link" => {
                    let l = self.text()?;
                    p.links.push(l);
                }
                "asm" => p.uses_asm = true,
                "slots" => {
                    p.n_slots = self.num()?;
                    while self.more() {
                        p.slot_single.push(self.opt_func()?);
                    }
                    if p.slot_single.len() != p.n_slots {
                        return Err("the number of slots is wrong".into());
                    }
                }
                "vtable" => {
                    let ty = self.ty()?;
                    self.open()?;
                    let mut ids = Vec::new();
                    while self.more() {
                        ids.push(self.num()?);
                    }
                    self.close()?;
                    let mut slots = Vec::new();
                    while self.more() {
                        slots.push(self.opt_func()?);
                    }
                    if slots.len() != p.n_slots {
                        return Err("the number of slots is wrong".into());
                    }
                    p.vtables.push(VTable { ty, ids, slots });
                }
                "func" => {
                    let i: usize = self.num()?;
                    if i != p.funcs.len() {
                        return Err(format!("expected function {}, found {i}", p.funcs.len()));
                    }
                    let f = self.func(&mut p.dbg, globals, externs, p.n_slots)?;
                    p.funcs.push(f);
                }
                w => return Err(format!("unknown entry `{w}`")),
            }
            self.close()?;
        }
        if p.funcs.is_empty() || p.funcs.len() != self.n_funcs {
            return Err("a function is missing, or does not begin a line".into());
        }
        let _ = p.dbg.portable.set(p.dbg.files.clone());
        p.vl = crate::vlayout::Layout::new(&p.adts, &values);
        Ok(p)
    }

    fn func(&mut self, dbg: &mut DebugInfo, globals: usize, externs: usize, slots: usize) -> Res<TFunc> {
        let (name, shown, at, ret) = (self.text()?, self.text()?, self.place()?, self.ty()?);
        self.open()?;
        let mut params: Vec<usize> = Vec::new();
        while self.more() {
            params.push(self.num()?);
        }
        self.close()?;
        self.open()?;
        let (mut var_tys, mut names) = (Vec::new(), Vec::new());
        while self.more() {
            self.open()?;
            var_tys.push(self.ty()?);
            names.push(self.text()?);
            self.close()?;
        }
        self.close()?;
        self.vars = var_tys.len();
        if params.iter().any(|p| *p >= self.vars) {
            return Err("a parameter that is no variable".into());
        }
        dbg.fn_names.push(shown);
        dbg.fn_lines.push(at);
        dbg.var_names.push(names);
        let mut b = Body { r: self, globals, externs, slots };
        let body = b.stmts()?;
        Ok(TFunc { name, params, ret, body, var_tys })
    }
}

/// Reads the body of a function.
struct Body<'r, 'a> {
    r: &'r mut Reader<'a>,
    globals: usize,
    externs: usize,
    slots: usize,
}

impl Body<'_, '_> {
    fn stmts(&mut self) -> Res<Vec<TStmt>> {
        self.r.open()?;
        let mut v = Vec::new();
        while self.r.more() {
            v.push(self.stmt()?);
        }
        self.r.close()?;
        Ok(v)
    }

    fn maybe(&mut self) -> Res<Option<TExpr>> {
        if self.r.more() { self.expr().map(Some) } else { Ok(None) }
    }

    fn stmt(&mut self) -> Res<TStmt> {
        self.r.open()?;
        let s = match self.r.word()? {
            "let" => TStmt::Let(self.r.var()?, self.maybe()?),
            "set" => TStmt::Set(self.r.var()?, self.expr()?),
            "set_global" => TStmt::SetGlobal(self.r.below(self.globals, "global variable")?, self.expr()?),
            "set_index" => {
                let line = self.r.place()?;
                let op = match self.r.word()? {
                    "_" => None,
                    w => Some(op_named(w).ok_or_else(|| format!("unknown operator `{w}`"))?),
                };
                TStmt::SetIndex { arr: self.expr()?, idx: self.expr()?, op, val: self.expr()?, line }
            }
            "set_field" => {
                let idx = self.r.num()?;
                TStmt::SetField { obj: self.expr()?, idx, val: self.expr()? }
            }
            "do" => TStmt::Expr(self.expr()?),
            "while" => TStmt::While(self.expr()?, self.stmts()?),
            "for" => {
                let (var, inclusive, step) = (self.r.var()?, self.r.flag()?, self.r.num()?);
                TStmt::For { var, inclusive, step, start: self.expr()?, end: self.expr()?, body: self.stmts()? }
            }
            "break" => match self.r.num()? {
                0 => TStmt::Break,
                n => TStmt::BreakN(n),
            },
            "continue" => match self.r.num()? {
                0 => TStmt::Continue,
                n => TStmt::ContinueN(n),
            },
            "return" => TStmt::Return(self.maybe()?),
            w => return Err(format!("unknown statement `{w}`")),
        };
        self.r.close()?;
        Ok(s)
    }

    fn boxed(&mut self) -> Res<Box<TExpr>> {
        self.expr().map(Box::new)
    }

    fn rest(&mut self) -> Res<Vec<TExpr>> {
        let mut v = Vec::new();
        while self.r.more() {
            v.push(self.expr()?);
        }
        Ok(v)
    }

    fn texts(&mut self) -> Res<Vec<String>> {
        self.r.open()?;
        let mut v = Vec::new();
        while self.r.more() {
            v.push(self.r.text()?);
        }
        self.r.close()?;
        Ok(v)
    }

    fn expr(&mut self) -> Res<TExpr> {
        self.r.depth += 1;
        if self.r.depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        self.r.open()?;
        let tag = self.r.word()?;
        let (ty, line) = (self.r.ty()?, self.r.place()?);
        let kind = match tag {
            "int" => TK::Int(self.r.num()?),
            "float" => TK::Float(self.r.bits()?),
            "bool" => TK::Bool(self.r.flag()?),
            "text" => TK::Str(self.r.text()?),
            "nothing" => TK::Unit,
            "var" => TK::Var(self.r.var()?),
            "global" => TK::Global(self.r.below(self.globals, "global variable")?),
            "neg" => TK::Neg(self.boxed()?),
            "not" => TK::Not(self.boxed()?),
            "both" => TK::And(self.boxed()?, self.boxed()?),
            "either" => TK::Or(self.boxed()?, self.boxed()?),
            "arrays" => {
                let (op, shape) = (self.r.word()?, self.r.word()?);
                let op = op_named(op).ok_or_else(|| format!("unknown operator `{op}`"))?;
                let shape = SHAPES.iter().find(|s| s.1 == shape).ok_or("unknown shape")?.0;
                TK::ArrBin(op, shape, self.boxed()?, self.boxed()?)
            }
            "call" => TK::Call(FnRef::Done(self.r.func_no()?), self.rest()?),
            "call_closure" => TK::CallClosure(self.boxed()?, self.rest()?),
            "call_virtual" => TK::CallVirtual { slot: self.r.below(self.slots, "slot")?, args: self.rest()? },
            "alloc" => TK::ClassAlloc,
            "function" => TK::FuncValue(FnRef::Done(self.r.func_no()?)),
            "closure" => TK::MakeClosure { func: self.r.func_no()?, captures: self.rest()? },
            "print" => TK::Intr(Intr::Print { newline: self.r.flag()? }, self.rest()?),
            "rt" => {
                let name = self.r.word()?;
                let known = self.r.names.get_key_value(name).map(|(n, _)| *n);
                let known = known.ok_or_else(|| format!("this Firefly's runtime has no function `{name}`"))?;
                TK::Intr(Intr::Rt(known, self.r.flag()?), self.rest()?)
            }
            "extern" => TK::Intr(Intr::Extern(self.r.below(self.externs, "C function")?), self.rest()?),
            "address" => TK::Intr(Intr::FnAddr(self.r.func_no()?), self.rest()?),
            "captured" => TK::Intr(Intr::EnvLoad(self.r.num()?), self.rest()?),
            "to_text" => TK::Intr(Intr::ToStr(self.r.flag()?), self.rest()?),
            "equal" => TK::Intr(Intr::EqOp(self.r.flag()?), self.rest()?),
            "asm" => {
                let template = self.r.text()?;
                self.r.peek();
                let out = if self.r.s[self.r.at..].starts_with('_') {
                    self.r.word()?;
                    None
                } else {
                    Some(self.r.text()?)
                };
                let spec = AsmSpec { template, out, ins: self.texts()?, clobbers: self.texts()? };
                TK::Intr(Intr::Asm(Box::new(spec)), self.rest()?)
            }
            "index" => TK::Index(self.boxed()?, self.boxed()?),
            "array" => TK::ArrLit(self.rest()?),
            "new" => TK::StructNew(self.rest()?),
            "tuple" => TK::TupleNew(self.rest()?),
            "variant" => TK::EnumNew { variant: self.r.num()?, fields: self.rest()? },
            "field" => {
                let i = self.r.num()?;
                TK::Field(self.boxed()?, i)
            }
            "match" => {
                let scrut = self.boxed()?;
                let mut arms = Vec::new();
                while self.r.more() {
                    self.r.open()?;
                    let pat = self.pat()?;
                    self.r.peek();
                    let guard = if self.r.s[self.r.at..].starts_with('_') {
                        self.r.word()?;
                        None
                    } else {
                        Some(self.expr()?)
                    };
                    arms.push(TArm { pat, guard, body: self.expr()? });
                    self.r.close()?;
                }
                TK::Match { scrut, arms }
            }
            "if" => TK::If(self.boxed()?, self.boxed()?, self.boxed()?),
            "block" => TK::Block(self.stmts()?, self.boxed()?),
            "to_float" => TK::IntToFloat(self.boxed()?),
            "convert" => TK::Conv(self.boxed()?),
            "wrap" => TK::Wrap(self.boxed()?),
            "to_int" => TK::FloatToInt(self.boxed()?),
            "in_bounds" => TK::InBounds(self.boxed()?),
            w => match (op_named(w), PLAIN.iter().find(|p| p.1 == w)) {
                (Some(op), _) => TK::Bin(op, self.boxed()?, self.boxed()?),
                (_, Some((i, _))) => TK::Intr(i.clone(), self.rest()?),
                _ => return Err(format!("unknown operation `{w}`")),
            },
        };
        self.r.close()?;
        self.r.depth -= 1;
        Ok(TExpr { kind, ty, line })
    }

    fn pat(&mut self) -> Res<TPatN> {
        self.r.depth += 1;
        if self.r.depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        self.r.open()?;
        let tag = self.r.word()?;
        let ty = self.r.ty()?;
        let pat = match tag {
            "any" => TPat::Wild,
            "bind" => TPat::Bind(self.r.var()?),
            "int" => TPat::Int(self.r.num()?),
            "float" => TPat::Float(self.r.bits()?),
            "bool" => TPat::Bool(self.r.flag()?),
            "text" => TPat::Str(self.r.text()?),
            "range" => TPat::Range(self.r.num()?, self.r.num()?),
            "variant" => TPat::Variant { idx: self.r.num()?, fields: self.pats()? },
            "tuple" => TPat::Tuple(self.pats()?),
            w => return Err(format!("unknown pattern `{w}`")),
        };
        self.r.close()?;
        self.r.depth -= 1;
        Ok(TPatN { pat, ty })
    }

    fn pats(&mut self) -> Res<Vec<TPatN>> {
        let mut v = Vec::new();
        while self.r.more() {
            v.push(self.pat()?);
        }
        Ok(v)
    }
}

/// `both` and `either` are `TK::And` and `TK::Or`; as operators they only occur in `Bin` before checking.
fn op_named(w: &str) -> Option<BinOp> {
    OPS.iter().find(|o| o.1 == w).map(|o| o.0)
}
