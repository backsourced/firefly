//! Parser: tokens -> AST.
//!
//! Syntax notes (Java-flavoured, boilerplate stripped):
//!  * no class / main wrapper: top-level statements are the program
//!  * semicolons are optional; a line that starts with `.`, `&&`, `||`, `??`, `+`, `/`, `%`,
//!    `==`, `!=`, `<=` or `>=` goes on with the line before; any other start is a new statement
//!  * conditions need no parentheses: `if x < 3 { ... }`
//!  * types come first: `int x = 1`, `List<int> xs`, `float area(Shape s) { }`
//!  * `if`, `match` are expressions; blocks yield their last expression

use crate::ast::*;
use crate::error::{FireflyError, Result};
use crate::lexer::{lex_at, InterpTok, Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    /// names of declared units (they may follow a number: `9.8 m/s**2`)
    units: std::collections::HashSet<String>,
    /// syntax errors recorded while recovering (see `recover_to`); the first one is returned
    pub errors: Vec<FireflyError>,
    /// where the function being parsed has its first `yield`
    yields: Option<(u32, u32)>,
    /// `@json(camel)` before the class or enum that comes next
    json_style: Option<&'static str>,
    /// in a `bench` block: has there been a `measure { }`?
    measure: Option<bool>,
    /// how many levels of the code are open here
    depth: usize,
}

/// Deeper code than this is refused, so that it can't exhaust the stack of the compiler.
const MAX_DEPTH: usize = 256;
/// The same for `a + b + c ...` and `a.b().c() ...`.
const MAX_CHAIN: usize = 2000;

/// The part of a `bench` that is timed: `__n` rounds of `body`.
fn repeated(body: Vec<Stmt>, line: u32, col: u32) -> Stmt {
    let mk = |kind| Stmt { kind, line, col };
    let call = |n: &str| mk(StmtKind::Expr(call_ident(n, vec![], line, col)));
    let end = Expr { kind: ExprKind::Ident("__n".into()), line, col };
    let start = Expr { kind: ExprKind::Int(0), line, col };
    let rounds = mk(StmtKind::For { var: "__i".into(), start, end, inclusive: false, step: 1, body });
    // (a scope that changes nothing)
    mk(StmtKind::Unsafe(vec![call("__bench_start"), rounds, call("__bench_stop")]))
}

fn is_prim_type_kw(t: &Tok) -> bool {
    matches!(t, Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::KwVoid | Tok::KwVar)
}

enum JsonNote {
    Name(String),
    Style(&'static str),
}

/// `first_name` or `InProgress` in another style: firstName, FirstName, first-name, first_name.
fn in_style(name: &str, style: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut before = '_';
    for c in name.chars() {
        if c == '_' {
            before = c;
            continue;
        }
        if before == '_' || c.is_uppercase() && !before.is_uppercase() {
            words.push(String::new());
        }
        words.last_mut().unwrap().extend(c.to_lowercase());
        before = c;
    }
    match style {
        "kebab" => words.join("-"),
        "snake" => words.join("_"),
        _ => {
            let big = |w: &String| w[..1].to_uppercase() + &w[1..];
            words.iter().enumerate().map(|(i, w)| if i == 0 && style == "camel" { w.clone() } else if w.is_ascii() { big(w) } else { w.clone() }).collect()
        }
    }
}

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser { toks, pos: 0, units: Default::default(), errors: Vec::new(), yields: None, json_style: None, measure: None, depth: 0 }
    }

    /// A parser that already knows some unit names (those of the prelude).
    pub fn with_units(toks: Vec<Token>, units: std::collections::HashSet<String>) -> Self {
        Parser { toks, pos: 0, units, errors: Vec::new(), yields: None, json_style: None, measure: None, depth: 0 }
    }

    pub fn unit_names(&self) -> &std::collections::HashSet<String> {
        &self.units
    }

    /// One level deeper; whoever calls this takes it back.
    fn deeper(&mut self) -> Result<()> {
        if self.depth >= MAX_DEPTH {
            return self.err("this code is nested too deeply: move a part of it into a function or variable");
        }
        self.depth += 1;
        Ok(())
    }

    fn too_long<T>(&self) -> Result<T> {
        self.err(format!("this expression has more than {MAX_CHAIN} parts: build it in several steps, or with a list and `join`"))
    }

    fn is_unit_decl(&self) -> bool {
        matches!(&self.peek().tok, Tok::Ident(w) if w == "unit")
            && matches!(self.peek_at(1), Tok::Ident(_))
            && (matches!(self.peek_at(2), Tok::Assign | Tok::Comma | Tok::Semi | Tok::Eof) || self.peek_at_nl(2))
    }

    fn parse_unit_decl(&mut self, items: &mut Items) -> Result<()> {
        self.next(); // `unit`
        loop {
            let (name, line, col) = self.expect_ident("unit name")?;
            if self.eat(&Tok::Assign) {
                let def = self.parse_expr()?;
                items.units.push(UnitItem { name, def: Some(def), line, col });
                break;
            }
            items.units.push(UnitItem { name, def: None, line, col });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.eat(&Tok::Semi);
        Ok(())
    }

    /// `m`, `s**2`, `m/s`, `kg*m/s^2` right after a number.
    fn parse_unit_group(&mut self) -> Result<Expr> {
        let mut e = self.parse_unit_atom()?;
        loop {
            let op = match self.peek().tok {
                Tok::Slash => BinOp::Div,
                Tok::Star => BinOp::Mul,
                _ => break,
            };
            if !matches!(self.peek_at(1), Tok::Ident(n) if self.units.contains(n)) || self.peek_at_nl(1) {
                break;
            }
            let (line, col) = (self.peek().line, self.peek().col);
            self.next();
            let rhs = self.parse_unit_atom()?;
            e = Expr { kind: ExprKind::Binary(op, Box::new(e), Box::new(rhs)), line, col };
        }
        Ok(e)
    }

    fn parse_unit_atom(&mut self) -> Result<Expr> {
        self.deeper()?;
        let r = self.parse_unit_atom_in();
        self.depth -= 1;
        r
    }

    fn parse_unit_atom_in(&mut self) -> Result<Expr> {
        let (name, line, col) = self.expect_ident("a unit")?;
        let mut e = Expr { kind: ExprKind::UnitRef(name), line, col };
        if matches!(self.peek().tok, Tok::StarStar | Tok::Caret) && matches!(self.peek_at(1), Tok::Int(_)) {
            self.next();
            let Tok::Int(n) = self.next().tok else { unreachable!() };
            let ex = Expr { kind: ExprKind::Int(n), line, col };
            e = Expr { kind: ExprKind::Binary(BinOp::Pow, Box::new(e), Box::new(ex)), line, col };
        }
        Ok(e)
    }

    /// After a numeric literal: an optional unit (`5 km`, `9.8 m/s**2`).
    fn with_unit(&mut self, lit: Expr) -> Result<Expr> {
        // A name right after a number on the same line is a unit (`5 km`). Known unit names always
        // qualify; other names too (units declared in imported files), except a few words that
        // can legitimately follow a number.
        const NOT_UNITS: &[&str] = &["step", "if", "as", "is", "in", "else", "where", "throws", "catch", "finally", "with", "then", "until", "by", "and", "or", "to"];
        let is_unit = matches!(&self.peek().tok, Tok::Ident(n) if self.units.contains(n) || !NOT_UNITS.contains(&n.as_str()))
            && !self.peek().nl_before
            && !matches!(self.peek_at(1), Tok::LParen | Tok::Assign | Tok::Dot | Tok::LBrace | Tok::Colon);
        if !is_unit {
            return Ok(lit);
        }
        let (line, col) = (lit.line, lit.col);
        let unit = self.parse_unit_group()?;
        Ok(Expr { kind: ExprKind::UnitLit { value: Box::new(lit), unit: Box::new(unit) }, line, col })
    }

    /// `<m/s^2>` after `float`: (unit, exponent) factors.
    fn parse_unit_type(&mut self) -> Result<Vec<(String, i32)>> {
        self.expect(Tok::Lt, "'<'")?;
        let mut out: Vec<(String, i32)> = Vec::new();
        if matches!(self.peek().tok, Tok::Int(1)) {
            self.next();
            if !self.at(&Tok::Slash) {
                self.expect(Tok::Gt, "'>'")?;
                return Ok(out);
            }
        } else {
            out.push(self.parse_unit_factor()?);
        }
        loop {
            match self.peek().tok {
                Tok::Slash => {
                    self.next();
                    let (n, e) = self.parse_unit_factor()?;
                    out.push((n, -e));
                }
                Tok::Star => {
                    self.next();
                    let (n, e) = self.parse_unit_factor()?;
                    out.push((n, e));
                }
                _ => break,
            }
        }
        self.expect(Tok::Gt, "'>' to close the unit")?;
        Ok(out)
    }

    fn parse_unit_factor(&mut self) -> Result<(String, i32)> {
        let (n, _, _) = self.expect_ident("a unit name")?;
        let mut e = 1;
        if matches!(self.peek().tok, Tok::StarStar | Tok::Caret) {
            self.next();
            let neg = self.eat(&Tok::Minus);
            match self.next().tok {
                Tok::Int(k) => e = if neg { -(k as i32) } else { k as i32 },
                _ => return self.err("expected an integer exponent"),
            }
        }
        Ok((n, e))
    }

    fn peek(&self) -> &Token {
        &self.toks[self.pos]
    }
    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].tok
    }
    fn peek_at_nl(&self, n: usize) -> bool {
        let i = (self.pos + n).min(self.toks.len() - 1);
        self.toks[i].nl_before
    }
    fn next(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn at(&self, t: &Tok) -> bool {
        &self.peek().tok == t
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            self.next();
            true
        } else {
            false
        }
    }
    fn err<T>(&self, msg: impl Into<String>) -> Result<T> {
        let t = self.peek();
        Err(FireflyError::new(t.line, t.col, msg))
    }
    fn expect(&mut self, t: Tok, what: &str) -> Result<Token> {
        if self.at(&t) {
            Ok(self.next())
        } else {
            self.err(format!("expected {what}, found {}", describe(&self.peek().tok)))
        }
    }
    fn expect_ident(&mut self, what: &str) -> Result<(String, u32, u32)> {
        match self.peek().tok.clone() {
            Tok::Ident(s) => {
                let t = self.next();
                Ok((s, t.line, t.col))
            }
            other => self.err(format!("expected {what}, found {}", describe(&other))),
        }
    }

    /// Like `expect_ident`, but also accepts `new` (constructor-style function names).
    fn expect_ident_or_new(&mut self, what: &str) -> Result<(String, u32, u32)> {
        if self.at(&Tok::KwNew) {
            let t = self.next();
            return Ok(("new".to_string(), t.line, t.col));
        }
        self.expect_ident(what)
    }

    // ---------------------------------------------------------------- program

    pub fn parse_program(&mut self) -> Result<Program> {
        let mut items = Items::default();
        let mut main = Vec::new();
        // learn this file's unit names up front so `5 km` parses wherever it appears
        for i in 0..self.toks.len().saturating_sub(1) {
            if matches!(&self.toks[i].tok, Tok::Ident(w) if w == "unit") {
                let mut j = i + 1;
                while let Tok::Ident(n) = &self.toks[j].tok {
                    self.units.insert(n.clone());
                    if matches!(self.toks.get(j + 1).map(|t| &t.tok), Some(Tok::Comma)) {
                        j += 2;
                    } else {
                        break;
                    }
                }
            }
        }
        while !self.at(&Tok::Eof) {
            let start = self.pos;
            if let Err(e) = self.parse_top(&mut items, &mut main) {
                // record the error and resume at the next line that starts in column 1
                let eline = e.line;
                self.errors.push(e);
                if self.errors.len() >= 50 || self.at(&Tok::Eof) {
                    break;
                }
                self.recover_to(start, eline, 1);
            }
        }
        if let Some(e) = self.errors.first() {
            return Err(e.clone());
        }
        Ok(Program { items, main })
    }

    /// Error recovery: skip tokens until one that begins a later line (than `err_line`) at a
    /// column <= `col`, outside any braces opened since `start`, or a `}` closing the block.
    fn recover_to(&mut self, start: usize, err_line: u32, col: u32) {
        let mut depth: i64 = 0;
        for t in &self.toks[start..self.pos] {
            match t.tok {
                Tok::LBrace => depth += 1,
                Tok::RBrace => depth -= 1,
                _ => {}
            }
        }
        let mut depth = depth.max(0);
        let mut first = self.pos == start;
        loop {
            let t = self.peek();
            if t.tok == Tok::Eof {
                break;
            }
            if depth == 0 && !first {
                if t.tok == Tok::RBrace && col > 1 {
                    break;
                }
                if (t.line > err_line || self.pos > start) && t.col <= col && t.nl_before && t.tok != Tok::RBrace {
                    break;
                }
            }
            first = false;
            match t.tok {
                Tok::LBrace => depth += 1,
                Tok::RBrace => depth = (depth - 1).max(0),
                _ => {}
            }
            self.next();
        }
    }

    /// One top-level item or statement.
    fn parse_top(&mut self, items: &mut Items, main: &mut Vec<Stmt>) -> Result<()> {
        self.check_habits()?;
        if self.at(&Tok::At) {
            let (l, c) = (self.peek().line, self.peek().col);
            self.json_style = match self.parse_json_note()? {
                Some(JsonNote::Style(s)) => Some(s),
                _ => return Err(FireflyError::new(l, c, "before a class or an enum, say how all its names look in JSON: `@json(camel)`, `pascal`, `kebab` or `snake`")),
            };
            if matches!(&self.peek().tok, Tok::Ident(w) if ["class", "data", "value", "abstract", "final"].contains(&w.as_str())) || self.at(&Tok::KwEnum) {
                return self.parse_top(items, main);
            }
            return Err(FireflyError::new(l, c, "`@json(..)` belongs before a class, an enum or a field"));
        }
        {
            if self.is_unit_decl() {
                self.parse_unit_decl(items)?;
                return Ok(());
            }
            if let Some(kind) = self.test_block_kind() {
                items.tests.push(self.parse_test_block(kind)?);
                return Ok(());
            }
            if matches!(&self.peek().tok, Tok::Ident(w) if w == "link") && matches!(self.peek_at(1), Tok::Str(_)) {
                self.next();
                let Token { tok: Tok::Str(lib), line, col, .. } = self.next() else { unreachable!() };
                crate::access::raw_code(line, col, "`link`")?;
                // (the C compiler would take it for one of its options, and some of them run programs)
                if lib.is_empty() || lib.starts_with(['-', '@']) || lib.contains(|c: char| c.is_control()) {
                    return Err(FireflyError::new(line, col, format!("{lib:?} is not the name of a library or its file")));
                }
                items.links.push(lib);
                self.eat(&Tok::Semi);
                return Ok(());
            }
            if matches!(&self.peek().tok, Tok::Ident(w) if w == "extern") && matches!(self.peek_at(1), Tok::KwStruct) {
                // `extern struct Name { ... }`: a struct with C layout (see check/ffi.rs)
                self.next();
                let st = self.parse_struct()?;
                items.c_structs.push(st.name.clone());
                items.structs.push(st);
                return Ok(());
            }
            if matches!(&self.peek().tok, Tok::Ident(w) if w == "data" || w == "value")
                && matches!(self.peek_at(1), Tok::Ident(c) if c == "class")
                && matches!(self.peek_at(2), Tok::Ident(_))
            {
                // `data class` / `value class`: fields and methods in one body. Lowered to the
                // struct form: a struct (compared by value; `value`: also stored inline) plus an
                // impl with the methods (`self` added to each non-static one).
                let is_value = matches!(&self.next().tok, Tok::Ident(w) if w == "value");
                let c = self.parse_class()?;
                let what = if is_value { "value class" } else { "data class" };
                if c.parent.is_some() || c.is_abstract {
                    return Err(FireflyError::new(c.line, c.col, format!("a {what} cannot extend another class or be abstract (use a plain `class`)")));
                }
                if let Some(k) = c.ctors.first() {
                    return Err(FireflyError::new(k.line, k.col, format!("a {what} gets its constructor automatically: `{}(field1, field2, ...)` in field order; for other ways to create one, write a static method", c.name)));
                }
                let mut fields = Vec::new();
                let mut notes = Vec::new();
                for f in &c.fields {
                    if f.is_static {
                        return Err(FireflyError::new(f.line, f.col, format!("a {what} cannot have static fields yet")));
                    }
                    notes.push(FieldNote { default: f.init.clone(), json: f.json.clone() });
                    fields.push((f.name.clone(), f.ty.clone()));
                }
                let targs: Vec<TypeExpr> = c.generics.iter().map(|g| TypeExpr { kind: TyKind::Named(g.name.clone(), vec![]), line: c.line, col: c.col }).collect();
                let methods: Vec<FnItem> = c
                    .methods
                    .into_iter()
                    .map(|mut m| {
                        if !m.mods.is_static && m.params.first().map(|p| p.name.as_str()) != Some("self") {
                            m.params.insert(0, ParamItem { name: "self".into(), ty: None, default: None, variadic: false, line: m.line, col: m.col });
                        }
                        m
                    })
                    .collect();
                if !methods.is_empty() {
                    items.impls.push(ImplItem { generics: c.generics.clone(), self_ty: TypeExpr { kind: TyKind::Named(c.name.clone(), targs), line: c.line, col: c.col }, methods, line: c.line, col: c.col });
                }
                items.structs.push(StructItem { name: c.name, generics: c.generics, fields, notes, interfaces: c.interfaces, is_value, line: c.line, col: c.col });
                return Ok(());
            }
            if matches!(&self.peek().tok, Tok::Ident(w) if w == "value") && matches!(self.peek_at(1), Tok::KwStruct) {
                // `value struct Name { ... }`: copied on assignment, stored inline (see check/values.rs)
                self.next();
                let mut st = self.parse_struct()?;
                st.is_value = true;
                items.structs.push(st);
                return Ok(());
            }
            if matches!(&self.peek().tok, Tok::Ident(w) if w == "extern")
                && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::LParen | Tok::Comma)
            {
                let at = self.next();
                crate::access::raw_code(at.line, at.col, "`extern`")?;
                let variadic = self.strip_c_variadic();
                let f = self.parse_fn_item()?;
                if f.body.is_some() {
                    return Err(FireflyError::new(f.line, f.col, "an extern function has no body"));
                }
                let symbol = if self.eat(&Tok::Assign) {
                    match self.next() {
                        Token { tok: Tok::Str(s), line, col, .. } => {
                            // (it is written into the C program as it is)
                            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_$.@?".contains(&b)) {
                                return Err(FireflyError::new(line, col, format!("{s:?} is not the name of a C function")));
                            }
                            s
                        }
                        _ => return self.err("expected the C symbol name as a string after `=`"),
                    }
                } else {
                    f.name.clone()
                };
                self.eat(&Tok::Semi);
                items.externs.push(ExternItem { item: f, symbol, variadic });
                return Ok(());
            }
            match self.peek().tok {
                Tok::KwStruct => items.structs.push(self.parse_struct()?),
                Tok::KwEnum => {
                    let (e, methods) = self.parse_enum()?;
                    items.enums.push(e);
                    items.impls.extend(methods);
                }
                Tok::KwTrait => return self.err("`trait` is `interface` now, and its methods take no `self` (`firefly upgrade` converts code from before 1.0)"),
                Tok::KwImpl => items.impls.push(self.parse_impl()?),
                Tok::Ident(ref w) if self.is_class_start(w) => items.classes.push(self.parse_class()?),
                Tok::Ident(ref w) if w == "interface" && matches!(self.peek_at(1), Tok::Ident(_)) => {
                    items.interfaces.push(self.parse_interface()?)
                }
                Tok::KwConst => items.consts.push(self.parse_const()?),
                Tok::Ident(ref w) if w == "type" && matches!(self.peek_at(1), Tok::Ident(_)) && matches!(self.peek_at(2), Tok::Assign | Tok::Lt) => items.aliases.push(self.parse_alias()?),
                Tok::KwImport => {
                    let imp = self.parse_import()?;
                    items.imports.push(imp);
                    self.eat(&Tok::Semi);
                }
                Tok::Ident(ref w)
                    if w == "private"
                        && !self.peek_at_nl(1)
                        && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::LParen | Tok::Comma | Tok::Semi | Tok::ColonColon) =>
                {
                    // `private` top-level item: visible only inside this file (module)
                    let t = self.next();
                    let before = item_names(items);
                    let n_main = main.len();
                    self.parse_top(items, main)?;
                    if main.len() != n_main {
                        return Err(FireflyError::new(t.line, t.col, "`private` applies to top-level definitions (functions, classes, structs, enums, interfaces, constants), not statements"));
                    }
                    for n in item_names(items) {
                        if !before.contains(&n) {
                            items.private.push(n);
                        }
                    }
                }
                _ => {
                    if !self.at_defer() && self.is_fn_header() {
                        items.fns.push(self.parse_fn_item()?);
                    } else if self.at_defer() {
                        // at the top level: when the program ends
                        let (line, col) = (self.peek().line, self.peek().col);
                        let (before, last) = self.parse_defer()?;
                        main.extend(before);
                        let lambda = Expr { kind: ExprKind::Lambda { params: vec![], body: LambdaBody::Block(last) }, line, col };
                        main.push(Stmt { kind: StmtKind::Expr(call_ident("at_exit", vec![lambda], line, col)), line, col });
                    } else {
                        main.push(self.parse_stmt()?);
                    }
                }
            }
        }
        Ok(())
    }

    /// Is this `test "name" {`, `bench "name" {`, `before {` or `after {`?
    fn test_block_kind(&self) -> Option<TestKind> {
        let Tok::Ident(w) = &self.peek().tok else { return None };
        let named = matches!(self.peek_at(1), Tok::Str(_) | Tok::Interp(_)) && matches!(self.peek_at(2), Tok::LBrace);
        let plain = matches!(self.peek_at(1), Tok::LBrace);
        match w.as_str() {
            "test" if named => Some(TestKind::Test),
            "bench" if named => Some(TestKind::Bench),
            "before" if plain => Some(TestKind::Before),
            "after" if plain => Some(TestKind::After),
            _ => None,
        }
    }

    /// The block becomes a function `void __test_LINE_COLUMN() throws`. A `bench` block is
    /// `void __bench_LINE_COLUMN(int __n) throws`, which does its work `__n` times; with a
    /// `measure { }` in it, only that part is repeated and timed.
    fn parse_test_block(&mut self, kind: TestKind) -> Result<TestItem> {
        let t = self.next();
        let (line, col) = (t.line, t.col);
        let what = match kind {
            TestKind::Test => "test",
            TestKind::Bench => "bench",
            TestKind::Before => "before",
            TestKind::After => "after",
        };
        let name = match (kind, self.peek().tok.clone()) {
            (TestKind::Before | TestKind::After, _) => what.to_string(),
            (_, Tok::Str(s)) => {
                self.next();
                s
            }
            _ => return self.err(&format!("the name of a {what} is plain text, without values in it (write `\\{{` for a brace)")),
        };
        if name.trim().is_empty() || name.contains('\n') {
            return Err(FireflyError::new(line, col, format!("a {what} needs a name of one line, like `{what} \"adds two numbers\" {{ ... }}`")));
        }
        let ty = |n: &str, a: Vec<TypeExpr>| TypeExpr { kind: TyKind::Named(n.into(), a), line, col };
        let mut params = Vec::new();
        let body = if kind == TestKind::Bench {
            params.push(ParamItem { name: "__n".into(), ty: Some(ty("int", vec![])), default: None, variadic: false, line, col });
            self.measure = Some(false);
            let body = self.parse_block();
            let found = self.measure.take() == Some(true);
            if found { body? } else { vec![repeated(body?, line, col)] }
        } else {
            self.parse_block()?
        };
        let func = FnItem {
            mods: Mods::default(),
            name: format!("__{what}_{}_{col}", line & 0xFFFFF),
            generics: vec![],
            params,
            ret: ty("__Throws", vec![ty("void", vec![])]),
            body: Some(body),
            line,
            col,
        };
        Ok(TestItem { kind, name, func })
    }

    /// `import "path"`, `import a.b`, `import a.b as c`, `import a.b.{X, Y as Z}`, `import a.b.*`
    fn parse_import(&mut self) -> Result<ImportItem> {
        let t = self.next();
        let (line, col) = (t.line, t.col);
        if let Tok::Str(path) = &self.peek().tok {
            let path = path.clone();
            self.next();
            return Ok(ImportItem { path, line, col, form: ImportForm::File });
        }
        let (first, _, _) = self.expect_ident("a module path (`import game.physics`) or a file path string after `import`")?;
        let mut segs = vec![first];
        let mut form = ImportForm::Module(None);
        while self.at(&Tok::Dot) && !self.peek_at_nl(0) {
            self.next();
            match self.peek().tok.clone() {
                Tok::Ident(n) => {
                    self.next();
                    segs.push(n);
                }
                Tok::Star => {
                    self.next();
                    form = ImportForm::All;
                    break;
                }
                Tok::LBrace => {
                    self.next();
                    let mut names = Vec::new();
                    while !self.at(&Tok::RBrace) {
                        let (n, l, c) = self.expect_ident("a name to import")?;
                        let alias = if matches!(&self.peek().tok, Tok::Ident(w) if w == "as") {
                            self.next();
                            Some(self.expect_ident("a name after `as`")?.0)
                        } else {
                            None
                        };
                        names.push((n, alias, l, c));
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RBrace, "'}'")?;
                    form = ImportForm::Select(names);
                    break;
                }
                _ => return self.err("expected a name, `*` or `{` after `.` in an import"),
            }
        }
        if form == ImportForm::Module(None) && matches!(&self.peek().tok, Tok::Ident(w) if w == "as") && !self.peek().nl_before {
            self.next();
            form = ImportForm::Module(Some(self.expect_ident("a name after `as`")?.0));
        }
        Ok(ImportItem { path: segs.join("."), line, col, form })
    }

    /// Does a function declaration start here: `Type name [<T>] (`?
    fn is_fn_header(&mut self) -> bool {
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "await") && !self.peek_at_nl(1) || self.at_try_expr() {
            return false;
        }
        let save = self.pos;
        let ok = self.try_fn_header().is_some();
        self.pos = save;
        ok
    }
    fn at_try_expr(&self) -> bool {
        matches!(&self.peek().tok, Tok::Ident(w) if w == "try") && !self.peek_at_nl(1) && matches!(self.peek_at(1), Tok::Ident(_) | Tok::LParen | Tok::Str(_) | Tok::Interp(_))
    }
    /// Consume a leading `async` modifier (a contextual keyword: not when used as a plain name).
    fn eat_async(&mut self) -> bool {
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "async")
            && !matches!(self.peek_at(1), Tok::LParen | Tok::Assign | Tok::Dot | Tok::Semi | Tok::Comma | Tok::Colon | Tok::RParen)
        {
            self.next();
            true
        } else {
            false
        }
    }

    /// Consume a `throws` marker after a parameter list.
    fn eat_throws(&mut self) -> bool {
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "throws") {
            self.next();
            true
        } else {
            false
        }
    }

    /// `try { } catch (T e) { } ... finally { }` (the `try` keyword is already consumed)
    fn parse_try(&mut self, line: u32, col: u32) -> Result<Stmt> {
        let body = self.parse_block()?;
        let mut catches = Vec::new();
        let mut finally = None;
        loop {
            let t = self.peek().clone();
            match &t.tok {
                Tok::Ident(w) if w == "catch" => {
                    self.next();
                    let (mut ty, mut name) = (None, "_".to_string());
                    let mut others = Vec::new();
                    if self.eat(&Tok::LParen) {
                        if matches!(self.peek().tok, Tok::Ident(_)) && matches!(self.peek_at(1), Tok::RParen) {
                            name = self.expect_ident("exception variable")?.0;
                        } else {
                            ty = Some(self.parse_type()?);
                            // `catch (ValueError | IOError e)`
                            while self.eat(&Tok::Pipe) {
                                others.push(self.parse_type()?);
                            }
                            name = self.expect_ident("exception variable")?.0;
                        }
                        self.expect(Tok::RParen, "')'")?;
                    } else if let Tok::Ident(n) = &self.peek().tok {
                        name = n.clone();
                        self.next();
                    }
                    let b = self.parse_block()?;
                    for ty in std::iter::once(ty).chain(others.into_iter().map(Some)) {
                        catches.push(CatchClause { ty, name: name.clone(), body: b.clone(), line: t.line, col: t.col });
                    }
                }
                Tok::Ident(w) if w == "finally" && finally.is_none() => {
                    self.next();
                    finally = Some(self.parse_block()?);
                    break;
                }
                _ => break,
            }
        }
        if catches.is_empty() && finally.is_none() {
            return Err(FireflyError::new(line, col, "`try` needs at least one `catch` or a `finally` block"));
        }
        Ok(Stmt { kind: StmtKind::Try { body, catches, finally }, line, col })
    }

    fn try_fn_header(&mut self) -> Option<()> {
        self.eat_async();
        self.parse_type().ok()?;
        // `static Box new()`: a struct constructor written inside a class body
        if !matches!(self.peek().tok, Tok::Ident(_) | Tok::KwNew) {
            return None;
        }
        self.next();
        if self.at(&Tok::Lt) {
            self.parse_generics().ok()?;
        }
        if self.at(&Tok::LParen) {
            Some(())
        } else {
            None
        }
    }

    // ------------------------------------------------------------------ types

    fn parse_type(&mut self) -> Result<TypeExpr> {
        self.deeper()?;
        let r = self.parse_type_in();
        self.depth -= 1;
        r
    }

    fn parse_type_in(&mut self) -> Result<TypeExpr> {
        let t = self.peek().clone();
        let (line, col) = (t.line, t.col);
        let mk = |kind| TypeExpr { kind, line, col };
        let mut ty = match t.tok {
            Tok::KwFloat if matches!(self.peek_at(1), Tok::Lt) => {
                self.next();
                let dims = self.parse_unit_type()?;
                mk(TyKind::Unit(dims))
            }
            Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::KwVoid => {
                self.next();
                let n = match t.tok {
                    Tok::KwInt => "int",
                    Tok::KwFloat => "float",
                    Tok::KwBool => "bool",
                    _ => "void",
                };
                mk(TyKind::Named(n.to_string(), vec![]))
            }
            Tok::KwVar => {
                self.next();
                mk(TyKind::Infer)
            }
            Tok::Ident(name) => {
                self.next();
                let mut name = name;
                // module-qualified type: `physics.Body`, `game.physics.Body`
                while self.at(&Tok::Dot) && !self.peek().nl_before && matches!(self.peek_at(1), Tok::Ident(_)) && !self.peek_at_nl(1) {
                    self.next();
                    if let Tok::Ident(w) = self.next().tok {
                        name = format!("{name}.{w}");
                    }
                }
                let mut args = Vec::new();
                if self.at(&Tok::Lt) {
                    self.next();
                    loop {
                        args.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::Gt, "'>'")?;
                }
                mk(TyKind::Named(name, args))
            }
            Tok::KwFn => {
                self.next();
                self.expect(Tok::LParen, "'('")?;
                let mut ps = Vec::new();
                if !self.at(&Tok::RParen) {
                    loop {
                        ps.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(Tok::RParen, "')'")?;
                self.expect(Tok::Arrow, "'->' in a function type")?;
                let mut r = self.parse_type()?;
                if matches!(&self.peek().tok, Tok::Ident(w) if w == "throws") && !self.peek().nl_before {
                    self.next();
                    r = TypeExpr { kind: TyKind::Named("__Throws".into(), vec![r]), line, col };
                }
                mk(TyKind::Fn(ps, Box::new(r)))
            }
            Tok::LParen => {
                self.next();
                let mut ts = Vec::new();
                loop {
                    ts.push(self.parse_type()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen, "')'")?;
                if ts.len() < 2 {
                    return Err(FireflyError::new(line, col, "a tuple type needs at least two element types"));
                }
                mk(TyKind::Tuple(ts))
            }
            other => return Err(FireflyError::new(line, col, format!("expected a type, found {}", describe(&other)))),
        };
        loop {
            if self.at(&Tok::LBracket) && matches!(self.peek_at(1), Tok::RBracket) {
                self.next();
                self.next();
                ty = TypeExpr { kind: TyKind::Array(Box::new(ty)), line, col };
                continue;
            }
            // `Player?`: may be null (see check/nulls.rs); written as the pseudo type `?<Player>`
            if self.at(&Tok::Question) && !self.peek().nl_before && !matches!(self.peek_at(1), Tok::Question | Tok::Dot) {
                self.next();
                ty = TypeExpr { kind: TyKind::Named("?".into(), vec![ty]), line, col };
                continue;
            }
            break;
        }
        Ok(ty)
    }

    fn parse_generics(&mut self) -> Result<Vec<GenericParam>> {
        self.expect(Tok::Lt, "'<'")?;
        let mut gs = Vec::new();
        loop {
            let (name, line, col) = self.expect_ident("a type parameter name")?;
            let mut bound_types = Vec::new();
            // `T extends A & B` / `T implements A` (Java style) or `T: A + B`
            let java = matches!(&self.peek().tok, Tok::Ident(w) if w == "extends" || w == "implements");
            if java || self.at(&Tok::Colon) {
                self.next();
                loop {
                    bound_types.push(self.parse_type()?);
                    if !(self.eat(&Tok::Amp) || self.eat(&Tok::Plus)) {
                        break;
                    }
                }
            }
            let bounds = bound_types
                .iter()
                .map(|t| match &t.kind {
                    TyKind::Named(n, _) => n.clone(),
                    _ => String::new(),
                })
                .collect();
            gs.push(GenericParam { name, line, col, bounds, bound_types });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::Gt, "'>'")?;
        Ok(gs)
    }

    // ------------------------------------------------------------------ items

    fn parse_param(&mut self) -> Result<ParamItem> {
        let mut ty = self.parse_type()?;
        let mut variadic = false;
        if self.at(&Tok::DotDot) && matches!(self.peek_at(1), Tok::Dot) {
            self.next();
            self.next();
            variadic = true;
            let (l, c) = (ty.line, ty.col);
            ty = TypeExpr { kind: TyKind::Named("List".into(), vec![ty]), line: l, col: c };
        }
        let (name, line, col) = self.expect_ident("parameter name")?;
        let default = if self.eat(&Tok::Assign) { Some(self.parse_expr()?) } else { None };
        Ok(ParamItem { name, ty: Some(ty), default, variadic, line, col })
    }

    /// In an `extern` declaration, remove a trailing `, ...` (C variadic) from the parameter
    /// list ahead and report whether it was there.
    fn strip_c_variadic(&mut self) -> bool {
        let mut i = self.pos;
        while i < self.toks.len() && !matches!(self.toks[i].tok, Tok::LParen | Tok::LBrace | Tok::Eof) {
            i += 1;
        }
        let mut depth = 0i32;
        while i < self.toks.len() {
            match self.toks[i].tok {
                Tok::LParen => depth += 1,
                Tok::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        if i >= 3 && matches!(self.toks[i - 1].tok, Tok::Dot) && matches!(self.toks[i - 2].tok, Tok::DotDot) && matches!(self.toks[i - 3].tok, Tok::Comma) {
            self.toks.drain(i - 3..i);
            return true;
        }
        false
    }

    fn parse_fn_item(&mut self) -> Result<FnItem> {
        let is_async = self.eat_async();
        let mut ret = self.parse_type()?;
        let (name, line, col) = self.expect_ident_or_new("function name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        if !self.at(&Tok::RParen) {
            loop {
                let (pl, pc) = (self.peek().line, self.peek().col);
                if matches!(&self.peek().tok, Tok::Ident(s) if s == "self")
                    && matches!(self.peek_at(1), Tok::Comma | Tok::RParen)
                {
                    self.next();
                    params.push(ParamItem { name: "self".into(), ty: None, default: None, variadic: false, line: pl, col: pc });
                } else {
                    params.push(self.parse_param()?);
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen, "')'")?;
        if self.eat_throws() {
            // `T f(..) throws`: the checker returns a `__Throws<T>` outcome (see check/exc.rs)
            let (rl, rc) = (ret.line, ret.col);
            ret = TypeExpr { kind: TyKind::Named("__Throws".into(), vec![ret]), line: rl, col: rc };
        }
        let outer = self.yields.take();
        let mut body = if self.at(&Tok::LBrace) { Some(self.parse_block()?) } else { None };
        if let Some((yl, yc)) = std::mem::replace(&mut self.yields, outer) {
            // `Iterator<T> f(..) { .. yield x .. }`  ==>
            // `Iterator<T> f(..) { return __generator((__Generator<T> __g) -> { ..; return false }) }`;
            // generators.rs then turns the lambda into one that goes on where it stopped
            let item = match &ret.kind {
                TyKind::Named(n, a) if n == "Iterator" && a.len() == 1 && !is_async => a[0].clone(),
                _ => return Err(FireflyError::new(yl, yc, format!("a function with `yield` returns an `Iterator<T>`: write `Iterator<int> {name}(...)` if it yields ints"))),
            };
            let mut stmts = body.take().unwrap_or_default();
            let no = Expr { kind: ExprKind::Bool(false), line, col };
            stmts.push(Stmt { kind: StmtKind::Return(Some(no)), line, col });
            // the generator's own copies of the parameters, which it may assign
            let own = params.iter().filter(|p| p.name != "self").map(|p| {
                let init = Some(Expr { kind: ExprKind::Ident(p.name.clone()), line, col });
                Stmt { kind: StmtKind::Decl { ty: TypeExpr { kind: TyKind::Infer, line, col }, name: p.name.clone(), init }, line, col }
            });
            stmts.splice(0..0, own.collect::<Vec<_>>());
            let gty = TypeExpr { kind: TyKind::Named("__Generator".into(), vec![item]), line, col };
            let lambda = Expr { kind: ExprKind::Lambda { params: vec![LParam { name: "__g".into(), line, col, ty: Some(gty) }], body: LambdaBody::Block(stmts) }, line, col };
            body = Some(vec![Stmt { kind: StmtKind::Return(Some(call_ident("__generator", vec![lambda], line, col))), line, col }]);
        }
        if is_async {
            // `async T f(..) { body }`  ==>  `Thread<T> f(..) { return spawn(() -> { body }) }`
            let Some(stmts) = body.take() else {
                return Err(FireflyError::new(line, col, "an async function needs a body"));
            };
            let is_void = matches!(&ret.kind, TyKind::Named(n, a) if n == "void" && a.is_empty());
            let (rl, rc) = (ret.line, ret.col);
            let inner = if is_void { TypeExpr { kind: TyKind::Named("bool".into(), vec![]), line: rl, col: rc } } else { ret.clone() };
            ret = TypeExpr { kind: TyKind::Named("Thread".into(), vec![inner]), line: rl, col: rc };
            let lambda = Expr { kind: ExprKind::Lambda { params: vec![], body: LambdaBody::Block(stmts) }, line, col };
            let callee = Expr { kind: ExprKind::Ident(if is_void { "go" } else { "spawn" }.into()), line, col };
            let call = Expr { kind: ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value: lambda }] }, line, col };
            body = Some(vec![Stmt { kind: StmtKind::Return(Some(call)), line, col }]);
        }
        Ok(FnItem { mods: Mods::default(), name, generics, params, ret, body, line, col })
    }

    /// `@json("name")`, `@json(skip)` before a field, or `@json(camel)` before a class.
    fn parse_json_note(&mut self) -> Result<Option<JsonNote>> {
        let mut note = None;
        while self.eat(&Tok::At) {
            let (name, l, c) = self.expect_ident("the name of a note, for example `@json(\"name\")`")?;
            if name != "json" {
                return Err(FireflyError::new(l, c, format!("unknown note '@{name}': the only one is `@json`")));
            }
            self.expect(Tok::LParen, "'('")?;
            let (l, c) = (self.peek().line, self.peek().col);
            note = Some(match self.next().tok {
                Tok::Str(s) if !s.is_empty() => JsonNote::Name(s),
                Tok::Ident(w) => match w.as_str() {
                    "skip" => JsonNote::Name(String::new()),
                    "camel" => JsonNote::Style("camel"),
                    "pascal" => JsonNote::Style("pascal"),
                    "kebab" => JsonNote::Style("kebab"),
                    "snake" => JsonNote::Style("snake"),
                    _ => return Err(FireflyError::new(l, c, "expected a name in quotes, `skip`, or for all names of a class `camel`, `pascal`, `kebab` or `snake`")),
                },
                _ => return Err(FireflyError::new(l, c, "expected a name in quotes, `skip`, or for all names of a class `camel`, `pascal`, `kebab` or `snake`")),
            });
            self.expect(Tok::RParen, "')'")?;
        }
        Ok(note)
    }

    fn json_name(note: Option<JsonNote>, style: Option<&'static str>, name: &str) -> Option<String> {
        match note {
            Some(JsonNote::Name(n)) => Some(n),
            Some(JsonNote::Style(s)) => Some(in_style(name, s)),
            None => style.map(|s| in_style(name, s)),
        }
    }

    fn parse_struct(&mut self) -> Result<StructItem> {
        let t = self.next();
        let (name, _, _) = self.expect_ident("struct name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        self.expect(Tok::LBrace, "'{'")?;
        let mut fields = Vec::new();
        let mut notes = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in struct");
            }
            let ty = self.parse_type()?;
            let (fname, _, _) = self.expect_ident("field name")?;
            fields.push((fname, ty));
            notes.push(FieldNote::default());
            if !self.eat(&Tok::Comma) {
                self.eat(&Tok::Semi);
            }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(StructItem { name, generics, fields, notes, interfaces: vec![], is_value: false, line: t.line, col: t.col })
    }

    fn parse_enum(&mut self) -> Result<(EnumItem, Option<ImplItem>)> {
        let style = self.json_style.take();
        let t = self.next();
        let (name, _, _) = self.expect_ident("enum name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        let mut interfaces = Vec::new();
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "implements") {
            self.next();
            loop {
                interfaces.push(self.parse_type()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::LBrace, "'{'")?;
        let mut variants = Vec::new();
        while !self.at(&Tok::RBrace) {
            // the values come first, then methods as in a class
            let value = match self.peek().tok {
                Tok::Ident(_) => matches!(self.peek_at(1), Tok::Comma | Tok::Semi | Tok::RBrace | Tok::LParen | Tok::Eof) || self.peek_at_nl(1),
                _ => self.at(&Tok::At),
            };
            if !value && !variants.is_empty() {
                break;
            }
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in enum");
            }
            let note = self.parse_json_note()?;
            let (vname, vline, vcol) = self.expect_ident("variant name")?;
            let json = Self::json_name(note, style, &vname);
            let mut fields = Vec::new();
            let mut names: Vec<(String, u32, u32)> = Vec::new();
            if self.eat(&Tok::LParen) {
                if !self.at(&Tok::RParen) {
                    loop {
                        fields.push(self.parse_type()?);
                        if matches!(self.peek().tok, Tok::Ident(_)) {
                            names.push(self.expect_ident("a name")?);
                        }
                        if !names.is_empty() && names.len() != fields.len() {
                            let t = &fields[fields.len() - 1];
                            return Err(FireflyError::new(t.line, t.col, format!("give all values of '{vname}' a name, or none of them")));
                        }
                        if let Some(((n, l, c), before)) = names.split_last() {
                            if before.iter().any(|b| b.0 == *n) {
                                return Err(FireflyError::new(*l, *c, format!("'{vname}' has two values named '{n}'")));
                            }
                        }
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(Tok::RParen, "')'")?;
            }
            variants.push(VariantItem { name: vname, line: vline, col: vcol, json, fields, names });
            if !self.eat(&Tok::Comma) {
                self.eat(&Tok::Semi);
            }
        }
        let (fields, methods, ctors) = self.parse_members(&name, None)?;
        if let Some((l, c)) = fields.first().map(|f| (f.line, f.col)).or(ctors.first().map(|k| (k.line, k.col))) {
            return Err(FireflyError::new(l, c, "an enum holds values and methods; data belongs to a value: `Circle(float)`"));
        }
        if variants.is_empty() {
            return Err(FireflyError::new(t.line, t.col, "an enum needs at least one variant"));
        }
        let methods = (!methods.is_empty()).then(|| {
            let args = generics.iter().map(|g| TypeExpr { kind: TyKind::Named(g.name.clone(), vec![]), line: t.line, col: t.col }).collect();
            let self_ty = TypeExpr { kind: TyKind::Named(name.clone(), args), line: t.line, col: t.col };
            ImplItem { generics: generics.clone(), self_ty, methods, line: t.line, col: t.col }
        });
        Ok((EnumItem { name, generics, variants, interfaces, line: t.line, col: t.col }, methods))
    }

    fn is_class_start(&self, w: &str) -> bool {
        match w {
            "class" => matches!(self.peek_at(1), Tok::Ident(_)),
            "abstract" | "final" => {
                matches!(self.peek_at(1), Tok::Ident(c) if c == "class") && matches!(self.peek_at(2), Tok::Ident(_))
            }
            _ => false,
        }
    }

    fn with_self_param(&self, mut f: FnItem, is_static: bool) -> FnItem {
        if !is_static && f.params.first().map(|p| p.name != "self").unwrap_or(true) {
            f.params.insert(0, ParamItem { name: "self".into(), ty: None, default: None, variadic: false, line: f.line, col: f.col });
        }
        f
    }

    fn parse_class(&mut self) -> Result<ClassItem> {
        let style = self.json_style.take();
        let (mut is_abstract, mut is_final) = (false, false);
        loop {
            match &self.peek().tok {
                Tok::Ident(w) if w == "abstract" => is_abstract = true,
                Tok::Ident(w) if w == "final" => is_final = true,
                _ => break,
            }
            self.next();
        }
        let t = self.next(); // `class`
        let (name, _, _) = self.expect_ident("class name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        let mut parent = None;
        let mut interfaces = Vec::new();
        loop {
            match &self.peek().tok {
                Tok::Ident(w) if w == "extends" => {
                    self.next();
                    if parent.is_some() {
                        return self.err("a class can extend only one class (use `implements` for interfaces)");
                    }
                    parent = Some(self.parse_type()?);
                }
                Tok::Ident(w) if w == "implements" => {
                    self.next();
                    loop {
                        interfaces.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        self.expect(Tok::LBrace, "'{'")?;
        let (fields, methods, ctors) = self.parse_members(&name, style)?;
        Ok(ClassItem { name, generics, parent, interfaces, is_abstract, is_final, fields, methods, ctors, line: t.line, col: t.col })
    }

    /// The fields, methods and constructors of class `name`, up to and with the `}`.
    fn parse_members(&mut self, name: &str, style: Option<&'static str>) -> Result<(Vec<FieldItem>, Vec<FnItem>, Vec<FnItem>)> {
        let mut fields = Vec::new();
        let mut methods = Vec::new();
        let mut ctors = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in class");
            }
            if self.eat(&Tok::Semi) {
                continue;
            }
            let mut note = self.parse_json_note()?;
            let mut mods = Mods::default();
            loop {
                let Tok::Ident(w) = &self.peek().tok else { break };
                if matches!(self.peek_at(1), Tok::LParen | Tok::Assign | Tok::Semi | Tok::Comma | Tok::Dot) {
                    break;
                }
                match w.as_str() {
                    "public" => mods.vis = Vis::Public,
                    "private" => mods.vis = Vis::Private,
                    "protected" => mods.vis = Vis::Protected,
                    "static" => mods.is_static = true,
                    "abstract" => mods.is_abstract = true,
                    "final" => mods.is_final = true,
                    "override" => mods.is_override = true,
                    _ => break,
                }
                self.next();
            }
            let (l, c) = (self.peek().line, self.peek().col);
            if matches!(&self.peek().tok, Tok::Ident(w) if w == name) && matches!(self.peek_at(1), Tok::LParen) {
                self.next();
                self.next();
                let mut params = vec![ParamItem { name: "self".into(), ty: None, default: None, variadic: false, line: l, col: c }];
                if !self.at(&Tok::RParen) {
                    loop {
                        params.push(self.parse_param()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(Tok::RParen, "')'")?;
                let throws = self.eat_throws();
                let body = self.parse_block()?;
                let mut ret = TypeExpr { kind: TyKind::Named("void".into(), vec![]), line: l, col: c };
                if throws {
                    ret = TypeExpr { kind: TyKind::Named("__Throws".into(), vec![ret]), line: l, col: c };
                }
                ctors.push(FnItem { mods, name: "__init".into(), generics: vec![], params, ret, body: Some(body), line: l, col: c });
                continue;
            }
            if self.is_fn_header() {
                let mut f = self.parse_fn_item()?;
                f.mods = mods;
                if mods.is_abstract {
                    if f.body.is_some() {
                        return Err(FireflyError::new(f.line, f.col, format!("abstract method '{}' cannot have a body", f.name)));
                    }
                } else if f.body.is_none() {
                    return Err(FireflyError::new(f.line, f.col, format!("method '{}' needs a body (or mark it `abstract`)", f.name)));
                }
                methods.push(self.with_self_param(f, mods.is_static));
            } else {
                // fields: one per line, or comma-separated (`float x, float y`)
                loop {
                    if note.is_none() {
                        note = self.parse_json_note()?;
                    }
                    let ty = self.parse_type()?;
                    let (fname, fl, fc) = self.expect_ident("field name")?;
                    let json = Self::json_name(note.take(), style, &fname);
                    let init = if self.eat(&Tok::Assign) { Some(self.parse_expr()?) } else { None };
                    fields.push(FieldItem { is_static: mods.is_static, name: fname, ty, vis: mods.vis, init, json, line: fl, col: fc });
                    if !self.eat(&Tok::Comma) || self.at(&Tok::RBrace) {
                        break;
                    }
                }
                self.end_stmt();
            }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok((fields, methods, ctors))
    }

    fn parse_interface(&mut self) -> Result<InterfaceItem> {
        let t = self.next();
        let (name, _, _) = self.expect_ident("interface name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        let mut extends = Vec::new();
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "extends") {
            self.next();
            loop {
                extends.push(self.parse_type()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in interface");
            }
            if self.eat(&Tok::Semi) {
                continue;
            }
            let f = self.parse_fn_item()?;
            methods.push(self.with_self_param(f, false));
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(InterfaceItem { name, generics, extends, methods, line: t.line, col: t.col })
    }

    fn parse_impl(&mut self) -> Result<ImplItem> {
        let t = self.next();
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        let first = self.parse_type()?;
        if self.at(&Tok::KwFor) {
            return Err(FireflyError::new(t.line, t.col, "say what a class implements at the class: `class Dog implements Speaker { ... }` (`firefly upgrade` converts code from before 1.0)"));
        }
        self.expect(Tok::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in impl");
            }
            let m = self.parse_fn_item()?;
            if m.body.is_none() {
                return Err(FireflyError::new(m.line, m.col, format!("method '{}' needs a body", m.name)));
            }
            methods.push(m);
            self.eat(&Tok::Semi);
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(ImplItem { generics, self_ty: first, methods, line: t.line, col: t.col })
    }

    /// `type NodeId = int`, `type Table<T> = Map<string, List<T>>`
    fn parse_alias(&mut self) -> Result<AliasItem> {
        let t = self.next();
        let (name, _, _) = self.expect_ident("a name")?;
        if let Some(k) = (self.pos..self.toks.len()).find(|k| !matches!(self.toks[*k].tok, Tok::Ident(_) | Tok::Lt | Tok::Comma)).filter(|k| self.toks[*k].tok == Tok::Ge) {
            // `type Table<T>= ...`: two signs, not one
            self.toks[k].tok = Tok::Gt;
            let mut eq = self.toks[k].clone();
            eq.tok = Tok::Assign;
            eq.col += 1;
            self.toks.insert(k + 1, eq);
        }
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        if let Some(b) = generics.iter().flat_map(|g| &g.bound_types).next() {
            return Err(FireflyError::new(b.line, b.col, "a short name asks nothing of its types; write `extends` where the class or function is defined"));
        }
        self.expect(Tok::Assign, "'='")?;
        let ty = self.parse_type()?;
        self.eat(&Tok::Semi);
        Ok(AliasItem { name, generics, ty, line: t.line, col: t.col })
    }

    fn parse_const(&mut self) -> Result<ConstItem> {
        let t = self.next();
        let ty = if matches!(self.peek().tok, Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Assign) {
            None
        } else {
            Some(self.parse_type()?)
        };
        let (name, _, _) = self.expect_ident("constant name")?;
        self.expect(Tok::Assign, "'='")?;
        let init = self.parse_expr()?;
        self.eat(&Tok::Semi);
        Ok(ConstItem { name, ty, init, line: t.line, col: t.col })
    }

    // ------------------------------------------------------------- statements

    /// `defer ...` or `using Type name = ...` / `using name = ...`
    fn at_defer(&self) -> bool {
        matches!(&self.peek().tok, Tok::Ident(w) if w == "defer" || w == "using")
            && !self.peek_at_nl(1)
            && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::Comma | Tok::LParen | Tok::RParen | Tok::LBracket | Tok::Semi | Tok::Eof | Tok::RBrace | Tok::Colon | Tok::Arrow)
            && Self::binop_info(self.peek_at(1)).is_none()
    }

    /// Waits for the first of several channels:
    /// ```text
    /// select {
    ///     int n from numbers => print(n)
    ///     string s from names => { ... }
    ///     after 500 => print("nothing for half a second")
    ///     closed => print("all channels are closed")
    /// }
    /// ```
    /// `else => ...` instead of `after` does not wait at all. Becomes calls of `__Selection`
    /// (core.ffx) and a chain of `if`s.
    fn parse_select(&mut self) -> Result<Stmt> {
        let t = self.next();
        let (line, col) = (t.line, t.col);
        self.expect(Tok::LBrace, "'{'")?;
        let ident = |n: &str| Expr { kind: ExprKind::Ident(n.into()), line, col };
        let int = |n: i64| Expr { kind: ExprKind::Int(n), line, col };
        let decl = |name: &str, init: Expr| Stmt {
            kind: StmtKind::Decl { ty: TypeExpr { kind: TyKind::Infer, line, col }, name: name.into(), init: Some(init) },
            line,
            col,
        };
        let mut before = vec![decl("__select", call_ident("__Selection", vec![], line, col))];
        let mut arms: Vec<(i64, Vec<Stmt>)> = Vec::new();
        let (mut channels, mut after, mut closed) = (0i64, None, None);
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in select");
            }
            let (l, c) = (self.peek().line, self.peek().col);
            let word = match &self.peek().tok {
                Tok::Ident(w) => w.clone(),
                Tok::KwElse => "else".into(),
                _ => String::new(),
            };
            let takes = matches!(self.peek_at(1), Tok::Ident(w) if w == "from");
            let known = match word.as_str() {
                "else" => arms.iter().any(|a| a.0 == -2),
                "after" => after.is_some(),
                "closed" => closed.is_some(),
                _ => false,
            };
            if known && !takes {
                return self.err(&format!("a select has at most one `{word}`"));
            }
            if word == "else" || word == "closed" && matches!(self.peek_at(1), Tok::FatArrow) {
                self.next();
                let body = self.select_body()?;
                if word == "else" {
                    arms.push((-2, body));
                } else {
                    closed = Some(body);
                }
                continue;
            }
            if word == "after" && !takes {
                self.next();
                after = Some(self.parse_expr()?);
                let body = self.select_body()?;
                arms.push((-1, body));
                continue;
            }
            let ty = if takes { TypeExpr { kind: TyKind::Infer, line: l, col: c } } else { self.parse_type()? };
            let (name, ..) = self.expect_ident("a name for the value (`int n from numbers => ...`)")?;
            if !matches!(&self.peek().tok, Tok::Ident(w) if w == "from") {
                return self.err("expected `from` and a channel (`int n from numbers => ...`)");
            }
            self.next();
            let channel = self.parse_expr()?;
            let mut body = self.select_body()?;
            let choice = format!("__choice{channels}");
            before.push(decl(&choice, call_ident("__select_on", vec![ident("__select"), channel], l, c)));
            if name != "_" {
                let taken = Expr { kind: ExprKind::Field(Box::new(ident(&choice)), "taken".into()), line: l, col: c };
                let value = Expr { kind: ExprKind::Index(Box::new(taken), Box::new(int(0))), line: l, col: c };
                body.insert(0, Stmt { kind: StmtKind::Decl { ty, name, init: Some(value) }, line: l, col: c });
            }
            arms.push((channels, body));
            channels += 1;
        }
        self.next();
        if channels == 0 {
            return Err(FireflyError::new(line, col, "a select needs at least one channel (`int n from numbers => ...`)"));
        }
        let may_wait = !arms.iter().any(|a| a.0 == -2);
        if after.is_some() && !may_wait {
            return Err(FireflyError::new(line, col, "a select has either `after` or `else`: `else` runs at once when no channel has a value"));
        }
        let args = [after.unwrap_or(int(-1)), Expr { kind: ExprKind::Bool(may_wait), line, col }];
        let args = args.into_iter().map(|value| Arg { name: None, value }).collect();
        before.push(decl("__picked", Expr { kind: ExprKind::MethodCall { recv: Box::new(ident("__select")), name: "pick".into(), args }, line, col }));
        let text = |s: &str| Expr { kind: ExprKind::Str(s.into()), line, col };
        let expr = |e: Expr| Stmt { kind: StmtKind::Expr(e), line, col };
        let mut chain = closed.unwrap_or_else(|| {
            vec![expr(call_ident("panic", vec![text("select: all channels are closed (say what to do with `closed => ...`)")], line, col))]
        });
        for (n, body) in arms.into_iter().rev() {
            let cond = Expr { kind: ExprKind::Binary(BinOp::Eq, Box::new(ident("__picked")), Box::new(int(n))), line, col };
            chain = vec![expr(Expr { kind: ExprKind::If { cond: Box::new(cond), then_b: body, else_b: Some(chain) }, line, col })];
        }
        before.append(&mut chain);
        // a block of its own (the `else` tells the checker that it always runs)
        let never = vec![expr(call_ident("panic", vec![text("")], line, col))];
        let cond = Box::new(Expr { kind: ExprKind::Bool(true), line, col });
        Ok(expr(Expr { kind: ExprKind::If { cond, then_b: before, else_b: Some(never) }, line, col }))
    }

    /// `=> expression` or `=> { ... }` of a select, and an optional comma.
    fn select_body(&mut self) -> Result<Vec<Stmt>> {
        self.expect(Tok::FatArrow, "'=>'")?;
        let body = if self.at(&Tok::LBrace) && !self.is_map_lit() { self.parse_block()? } else { vec![self.parse_stmt()?] };
        if !self.eat(&Tok::Comma) {
            self.eat(&Tok::Semi);
        }
        Ok(body)
    }

    /// After `at_defer`: the statements that come first, and the ones for the end of the block.
    fn parse_defer(&mut self) -> Result<(Vec<Stmt>, Vec<Stmt>)> {
        let t = self.next();
        let (line, col) = (t.line, t.col);
        if matches!(&t.tok, Tok::Ident(w) if w == "defer") {
            let last = if self.at(&Tok::LBrace) { self.parse_block()? } else { vec![self.parse_stmt()?] };
            if let Some(s) = last.iter().find(|s| matches!(s.kind, StmtKind::Decl { .. })) {
                if last.len() == 1 {
                    return Err(FireflyError::new(s.line, s.col, "`defer` needs something to do at the end of the block, like `defer file.close()`"));
                }
            }
            return Ok((vec![], last));
        }
        // `using x = open()` is `using var x = open()`
        let decl = if matches!(self.peek().tok, Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Assign) {
            let (name, l, c) = self.expect_ident("variable name")?;
            self.next();
            let init = self.parse_expr()?;
            self.end_stmt();
            Stmt { kind: StmtKind::Decl { ty: TypeExpr { kind: TyKind::Infer, line: l, col: c }, name, init: Some(init) }, line: l, col: c }
        } else {
            self.parse_stmt()?
        };
        let StmtKind::Decl { name, init: Some(_), .. } = &decl.kind else {
            return Err(FireflyError::new(line, col, "`using` declares a variable that is closed at the end of the block: `using File f = open(path)`"));
        };
        let recv = Expr { kind: ExprKind::Ident(name.clone()), line, col };
        let close = Expr { kind: ExprKind::MethodCall { recv: Box::new(recv), name: "close".into(), args: vec![] }, line, col };
        Ok((vec![decl], vec![Stmt { kind: StmtKind::Expr(close), line, col }]))
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>> {
        if !self.at(&Tok::LBrace) {
            return self.err(format!("expected '{{', found {}; a block always stands in curly brackets", describe(&self.peek().tok)));
        }
        self.next();
        self.parse_rest()
    }

    /// The statements up to the closing brace of a block, and the brace.
    fn parse_rest(&mut self) -> Result<Vec<Stmt>> {
        let mut stmts = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file: missing '}'");
            }
            let (start, col) = (self.pos, self.peek().col);
            if self.at_defer() {
                match self.parse_defer() {
                    // the rest of the block runs in a `try` with the deferred code as `finally`
                    Ok((before, last)) => {
                        let line = self.toks[start].line;
                        stmts.extend(before);
                        let body = self.parse_rest()?;
                        stmts.push(Stmt { kind: StmtKind::Try { body, catches: vec![], finally: Some(last) }, line, col });
                        return Ok(stmts);
                    }
                    Err(e) if !self.at(&Tok::Eof) && self.errors.len() < 50 => {
                        let eline = e.line;
                        self.errors.push(e);
                        self.recover_to(start, eline, col);
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            match self.parse_stmt() {
                Ok(st) => stmts.push(st),
                // recover at the next statement of this block (not at the end of the file)
                Err(e) if !self.at(&Tok::Eof) && self.errors.len() < 50 => {
                    let eline = e.line;
                    self.errors.push(e);
                    self.recover_to(start, eline, col);
                }
                Err(e) => return Err(e),
            }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(stmts)
    }

    fn end_stmt(&mut self) {
        self.eat(&Tok::Semi);
    }

    /// 0 = not a declaration, 1 = variable declaration, 2 = function declaration
    fn decl_kind(&mut self) -> u8 {
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "await") && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::Comma | Tok::Eof) && !self.peek_at_nl(1) {
            return 0;
        }
        let starts = matches!(
            self.peek().tok,
            Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::KwVar | Tok::KwFn | Tok::Ident(_) | Tok::LParen
        );
        if !starts {
            return 0;
        }
        let save = self.pos;
        let ty_ok = match self.parse_type() {
            // `a.b` followed by a name on the next line is two statements, not `Type name`
            Ok(t) => !(matches!(&t.kind, TyKind::Named(n, _) if n.contains('.')) && self.peek().nl_before),
            Err(_) => false,
        };
        let r = if ty_ok && matches!(self.peek().tok, Tok::Ident(_)) {
            self.next();
            if matches!(self.peek().tok, Tok::LParen | Tok::Lt) { 2 } else { 1 }
        } else {
            0
        };
        self.pos = save;
        r
    }

    /// What people know from other languages, said in Firefly.
    fn check_habits(&self) -> Result<()> {
        let Tok::Ident(w) = &self.peek().tok else {
            // for (int i = 0; ...
            if self.at(&Tok::KwFor) && matches!(self.peek_at(1), Tok::LParen) {
                let mut k = 2;
                while !matches!(self.peek_at(k), Tok::Semi | Tok::LBrace | Tok::RBrace | Tok::KwIn | Tok::Eof) && k < 40 {
                    k += 1;
                }
                if matches!(self.peek_at(k), Tok::Semi) {
                    return self.err("a `for` goes over a range: `for i in 0..10 { }` counts from 0 to 9, `for i in 0..10 step 2 { }` in steps; for other loops there is `while`");
                }
            }
            return Ok(());
        };
        let next = self.peek_at(1);
        // the brace after `(...)`
        let block_after_brackets = || {
            let (mut k, mut open) = (1, 0);
            loop {
                match self.peek_at(k) {
                    Tok::LParen => open += 1,
                    Tok::RParen => open -= 1,
                    Tok::Eof => return false,
                    _ => {}
                }
                k += 1;
                if open == 0 {
                    return matches!(self.peek_at(k), Tok::LBrace);
                }
            }
        };
        let name = |k: usize| matches!(self.peek_at(k), Tok::Ident(_) | Tok::KwInt | Tok::KwFloat | Tok::KwBool);
        match w.as_str() {
            "switch" if matches!(next, Tok::LParen) && block_after_brackets() || matches!(next, Tok::Ident(_)) && matches!(self.peek_at(2), Tok::LBrace) => {
                self.err("there is no `switch`: write `match x { 1 => a(), 2 | 3 => b(), _ => c() }`")
            }
            "do" if matches!(next, Tok::LBrace) => self.err("there is no `do`: write `while true { ... if done { break } }`"),
            "final" | "let" | "val" if !matches!(next, Tok::Ident(n) if ["class", "data", "value", "abstract"].contains(&n.as_str())) && name(1) && (matches!(self.peek_at(2), Tok::Assign) || name(2)) => {
                self.err(format!("there is no `{w}` for variables: write `int x = 1`, or `var x = 1` where the value shows the type"))
            }
            "def" | "func" | "function" | "fun" if name(1) && matches!(self.peek_at(2), Tok::LParen) => {
                self.err(format!("a function starts with the type it returns, not with `{w}`: `int add(int a, int b) {{ return a + b }}`"))
            }
            "elif" | "elsif" | "elseif" => self.err(format!("there is no `{w}`: write `else if`")),
            "foreach" if matches!(next, Tok::LParen) && block_after_brackets() => self.err("there is no `foreach`: write `for x in xs { }`"),
            _ => Ok(()),
        }
    }

    fn parse_stmt(&mut self) -> Result<Stmt> {
        self.deeper()?;
        let r = self.parse_stmt_in();
        self.depth -= 1;
        r
    }

    fn parse_stmt_in(&mut self) -> Result<Stmt> {
        self.check_habits()?;
        let (line, col) = (self.peek().line, self.peek().col);
        let mk = |kind| Stmt { kind, line, col };
        if self.measure.is_some() && matches!(&self.peek().tok, Tok::Ident(w) if w == "measure") && matches!(self.peek_at(1), Tok::LBrace) {
            self.next();
            let body = self.parse_block()?;
            self.measure = Some(true);
            return Ok(repeated(body, line, col));
        }
        let tok = self.peek().tok.clone();
        match tok {
            Tok::Semi => {
                self.next();
                // empty statement: a harmless literal expression
                Ok(mk(StmtKind::Expr(Expr { kind: ExprKind::Bool(true), line, col })))
            }
            Tok::KwWhile => {
                self.next();
                if matches!(&self.peek().tok, Tok::Ident(w) if w == "let") && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::LParen) {
                    // `while let PATTERN = expr { body }`  ==>  while true { match expr { PATTERN => body, _ => break } }
                    self.next();
                    let pat = self.parse_pattern()?;
                    self.expect(Tok::Assign, "'=' in `while let`")?;
                    let scrut = self.parse_expr()?;
                    let body = self.parse_block()?;
                    let wild = Pattern { kind: PatKind::Wild, line, col };
                    let brk = Stmt { kind: StmtKind::Break, line, col };
                    let arms = vec![Arm { pat, guard: None, body }, Arm { pat: wild, guard: None, body: vec![brk] }];
                    let m = Expr { kind: ExprKind::Match { scrut: Box::new(scrut), arms }, line, col };
                    let body = vec![Stmt { kind: StmtKind::Expr(m), line, col }];
                    let cond = Expr { kind: ExprKind::Bool(true), line, col };
                    return Ok(mk(StmtKind::While { cond, body }));
                }
                let cond = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(mk(StmtKind::While { cond, body }))
            }
            Tok::Ident(ref lbl) if matches!(self.peek_at(1), Tok::Colon) && matches!(self.peek_at(2), Tok::KwWhile | Tok::KwFor) => {
                let lbl = lbl.clone();
                self.next();
                self.next();
                let inner = self.parse_stmt()?;
                Ok(mk(StmtKind::Labeled(lbl, Box::new(inner))))
            }
            Tok::Ident(ref w) if w == "select" && matches!(self.peek_at(1), Tok::LBrace) => self.parse_select(),
            Tok::Ident(ref w) if w == "unsafe" && matches!(self.peek_at(1), Tok::LBrace) => {
                let at = self.next();
                crate::access::raw_code(at.line, at.col, "`unsafe`")?;
                let body = self.parse_block()?;
                Ok(mk(StmtKind::Unsafe(body)))
            }
            Tok::Ident(_) if self.at_try_expr() => {
                let e = self.parse_expr()?;
                self.end_stmt();
                Ok(mk(StmtKind::Expr(e)))
            }
            Tok::Ident(ref w) if w == "try" && matches!(self.peek_at(1), Tok::LBrace) => {
                self.next();
                self.parse_try(line, col)
            }
            Tok::Ident(ref w)
                if w == "throw"
                    && !self.peek_at_nl(1)
                    && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::Comma | Tok::RParen | Tok::Semi | Tok::Eof | Tok::RBrace | Tok::Colon) =>
            {
                self.next();
                let e = self.parse_expr()?;
                self.end_stmt();
                Ok(mk(StmtKind::Throw(e)))
            }
            Tok::Ident(ref w)
                if w == "yield"
                    && !self.peek_at_nl(1)
                    && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::Comma | Tok::RParen | Tok::Semi | Tok::Eof | Tok::RBrace | Tok::Colon) =>
            {
                self.next();
                let value = self.parse_expr()?;
                self.end_stmt();
                self.yields = Some(self.yields.unwrap_or((line, col)));
                Ok(mk(StmtKind::Expr(call_ident("__yield", vec![value], line, col))))
            }
            Tok::KwFor => self.parse_for(),
            Tok::KwReturn => {
                self.next();
                let value = if self.at(&Tok::RBrace) || self.at(&Tok::Semi) || self.at(&Tok::Eof) || self.peek().nl_before {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                self.end_stmt();
                Ok(mk(StmtKind::Return(value)))
            }
            Tok::KwBreak | Tok::KwContinue => {
                let is_break = matches!(tok, Tok::KwBreak);
                self.next();
                let label = match &self.peek().tok {
                    Tok::Ident(l) if !self.peek().nl_before => Some(l.clone()),
                    _ => None,
                };
                if label.is_some() {
                    self.next();
                }
                self.end_stmt();
                Ok(mk(match (is_break, label) {
                    (true, None) => StmtKind::Break,
                    (false, None) => StmtKind::Continue,
                    (true, Some(l)) => StmtKind::BreakTo(l),
                    (false, Some(l)) => StmtKind::ContinueTo(l),
                }))
            }
            Tok::KwStruct | Tok::KwEnum | Tok::KwTrait | Tok::KwImpl | Tok::KwConst | Tok::KwImport => {
                self.err("this declaration is only allowed at the top level of a file")
            }
            Tok::KwVar if matches!(self.peek_at(1), Tok::LParen) => {
                self.next();
                let pat = self.parse_pattern()?;
                self.expect(Tok::Assign, "'='")?;
                let init = self.parse_expr()?;
                self.end_stmt();
                Ok(mk(StmtKind::DeclPat { pat, init }))
            }
            _ => match self.decl_kind() {
                2 => self.err("functions can only be defined at the top level"),
                1 => {
                    let ty = self.parse_type()?;
                    if let TyKind::Named(n, _) = &ty.kind {
                        if n == "void" {
                            return Err(FireflyError::new(ty.line, ty.col, "variables cannot be void"));
                        }
                    }
                    let (name, _, _) = self.expect_ident("variable name")?;
                    let init = if self.eat(&Tok::Assign) { Some(self.parse_expr()?) } else { None };
                    self.end_stmt();
                    Ok(mk(StmtKind::Decl { ty, name, init }))
                }
                _ => {
                    let e = self.parse_expr()?;
                    let op = match self.peek().tok {
                        Tok::Assign => Some(None),
                        Tok::PlusWrapEq => Some(Some(BinOp::AddW)),
                        Tok::MinusWrapEq => Some(Some(BinOp::SubW)),
                        Tok::StarWrapEq => Some(Some(BinOp::MulW)),
                        Tok::PlusEq => Some(Some(BinOp::Add)),
                        Tok::MinusEq => Some(Some(BinOp::Sub)),
                        Tok::StarEq => Some(Some(BinOp::Mul)),
                        Tok::SlashEq => Some(Some(BinOp::Div)),
                        Tok::PercentEq => Some(Some(BinOp::Rem)),
                        Tok::AmpEq => Some(Some(BinOp::BitAnd)),
                        Tok::PipeEq => Some(Some(BinOp::BitOr)),
                        Tok::CaretEq => Some(Some(BinOp::BitXor)),
                        Tok::ShlEq => Some(Some(BinOp::Shl)),
                        Tok::Gt if matches!(self.peek_at(1), Tok::Ge) && {
                            let a = self.peek();
                            let b = &self.toks[(self.pos + 1).min(self.toks.len() - 1)];
                            a.line == b.line && b.col == a.col + 1
                        } => {
                            self.next();
                            Some(Some(BinOp::Shr))
                        }
                        _ => None,
                    };
                    if let Some(op) = op {
                        if !matches!(e.kind, ExprKind::Ident(_) | ExprKind::Index(..) | ExprKind::Field(..)) {
                            return Err(FireflyError::new(e.line, e.col, "cannot assign to this expression"));
                        }
                        self.next();
                        let value = self.parse_expr()?;
                        self.end_stmt();
                        return Ok(mk(StmtKind::Assign { target: e, op, value }));
                    }
                    self.end_stmt();
                    Ok(mk(StmtKind::Expr(e)))
                }
            },
        }
    }

    /// At a `?`: is this `cond ? a : b` from another language?
    fn is_ternary(&self) -> bool {
        if !matches!(self.peek_at(1), Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Char(_) | Tok::KwTrue | Tok::KwFalse) {
            return false;
        }
        let mut depth = 0;
        for t in self.toks[self.pos + 1..].iter().take(60) {
            match &t.tok {
                _ if t.nl_before => return false,
                Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RParen | Tok::RBracket if depth == 0 => return false,
                Tok::RParen | Tok::RBracket => depth -= 1,
                Tok::Colon if depth == 0 => return true,
                Tok::LBrace | Tok::RBrace | Tok::Semi | Tok::Eof => return false,
                _ => {}
            }
        }
        false
    }

    fn parse_for(&mut self) -> Result<Stmt> {
        let (line, col) = (self.peek().line, self.peek().col);
        self.next();
        let mut vars: Vec<String> = Vec::new();
        let mut destructure: Vec<(String, Pattern)> = Vec::new();
        loop {
            if self.at(&Tok::LParen) {
                if vars.is_empty() && matches!(self.peek_at(1), Tok::Ident(_)) && matches!(self.peek_at(2), Tok::KwIn) {
                    return self.err("a for loop has no parentheses: write `for x in items { ... }`");
                }
                let pat = self.parse_pattern()?;
                let tmp = format!("__for_pat{}", destructure.len());
                vars.push(tmp.clone());
                destructure.push((tmp, pat));
            } else {
                vars.push(self.expect_ident("loop variable")?.0);
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
            if vars.len() >= 2 {
                return self.err("a for loop has at most two variables");
            }
        }
        self.expect(Tok::KwIn, "'in'")?;
        let start = self.parse_expr()?;
        if self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq) {
            if vars.len() != 1 {
                return self.err("a range loop has exactly one variable");
            }
            let inclusive = self.at(&Tok::DotDotEq);
            self.next();
            let end = self.parse_expr()?;
            let mut step = 1i64;
            if matches!(&self.peek().tok, Tok::Ident(s) if s == "step") {
                self.next();
                let neg = self.eat(&Tok::Minus);
                let t = self.next();
                match t.tok {
                    Tok::Int(v) if v != 0 => step = if neg { -v } else { v },
                    _ => return Err(FireflyError::new(t.line, t.col, "step must be a non-zero integer literal")),
                }
            }
            let body = self.parse_block()?;
            return Ok(Stmt {
                kind: StmtKind::For { var: vars.remove(0), start, end, inclusive, step, body },
                line,
                col,
            });
        }
        let mut body = self.parse_block()?;
        for (tmp, pat) in destructure.into_iter().rev() {
            let init = Expr { kind: ExprKind::Ident(tmp), line, col };
            body.insert(0, Stmt { kind: StmtKind::DeclPat { pat, init }, line, col });
        }
        Ok(Stmt { kind: StmtKind::ForEach { vars, iter: start, body }, line, col })
    }

    // --------------------------------------------------------------- patterns

    fn parse_pattern(&mut self) -> Result<Pattern> {
        self.deeper()?;
        let r = self.parse_pattern_in();
        self.depth -= 1;
        r
    }

    fn parse_pattern_in(&mut self) -> Result<Pattern> {
        let (line, col) = (self.peek().line, self.peek().col);
        let first = self.parse_pattern_atom()?;
        if !self.at(&Tok::Pipe) {
            return Ok(first);
        }
        let mut alts = vec![first];
        while self.eat(&Tok::Pipe) {
            alts.push(self.parse_pattern_atom()?);
        }
        Ok(Pattern { kind: PatKind::Or(alts), line, col })
    }

    fn pat_int(&mut self) -> Result<i64> {
        let neg = self.eat(&Tok::Minus);
        let t = self.next();
        match t.tok {
            Tok::Int(v) | Tok::Char(v) => Ok(if neg { -v } else { v }),
            _ => Err(FireflyError::new(t.line, t.col, "expected an integer or char in a range pattern")),
        }
    }

    fn parse_pattern_atom(&mut self) -> Result<Pattern> {
        let t = self.peek().clone();
        if matches!(t.tok, Tok::Int(_) | Tok::Char(_) | Tok::Minus) {
            let save = self.pos;
            if let Ok(lo) = self.pat_int() {
                if self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq) {
                    let incl = self.at(&Tok::DotDotEq);
                    self.next();
                    let hi = self.pat_int()?;
                    let hi = if incl { hi } else { hi - 1 };
                    return Ok(Pattern { kind: PatKind::Range(lo, hi), line: t.line, col: t.col });
                }
            }
            self.pos = save;
        }
        let (line, col) = (t.line, t.col);
        let mk = |kind| Pattern { kind, line, col };
        match t.tok {
            Tok::Int(v) | Tok::Char(v) => {
                self.next();
                Ok(mk(PatKind::Int(v)))
            }
            Tok::Float(v) => {
                self.next();
                Ok(mk(PatKind::Float(v)))
            }
            Tok::Str(s) => {
                self.next();
                Ok(mk(PatKind::Str(s)))
            }
            Tok::KwTrue => {
                self.next();
                Ok(mk(PatKind::Bool(true)))
            }
            Tok::KwFalse => {
                self.next();
                Ok(mk(PatKind::Bool(false)))
            }
            Tok::Minus => {
                self.next();
                match self.next().tok {
                    Tok::Int(v) => Ok(mk(PatKind::Int(-v))),
                    Tok::Float(v) => Ok(mk(PatKind::Float(-v))),
                    _ => Err(FireflyError::new(line, col, "expected a number after '-' in a pattern")),
                }
            }
            Tok::LParen => {
                self.next();
                let mut ps = Vec::new();
                loop {
                    ps.push(self.parse_pattern()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen, "')'")?;
                if ps.len() == 1 {
                    Ok(ps.remove(0))
                } else {
                    Ok(mk(PatKind::Tuple(ps)))
                }
            }
            Tok::Ident(name) => {
                self.next();
                if name == "_" && !self.at(&Tok::LParen) {
                    return Ok(mk(PatKind::Wild));
                }
                let mut path = vec![name];
                while self.eat(&Tok::Dot) {
                    path.push(self.expect_ident_or_new("a name after '.'")?.0);
                }
                if self.eat(&Tok::LParen) {
                    let mut subs = Vec::new();
                    if !self.at(&Tok::RParen) {
                        loop {
                            subs.push(self.parse_value_pattern()?);
                            if !self.eat(&Tok::Comma) {
                                break;
                            }
                        }
                    }
                    self.expect(Tok::RParen, "')'")?;
                    Ok(mk(PatKind::Variant(path, subs)))
                } else if path.len() > 1 {
                    Ok(mk(PatKind::Variant(path, vec![])))
                } else {
                    Ok(mk(PatKind::Ident(path.remove(0))))
                }
            }
            other => Err(FireflyError::new(line, col, format!("expected a pattern, found {}", describe(&other)))),
        }
    }

    /// A pattern in the brackets of an enum value: `w` or `width: w`.
    fn parse_value_pattern(&mut self) -> Result<Pattern> {
        if !matches!((&self.peek().tok, self.peek_at(1)), (Tok::Ident(_), Tok::Colon)) {
            return self.parse_pattern();
        }
        let (name, line, col) = self.expect_ident("a name")?;
        self.next();
        Ok(Pattern { kind: PatKind::Field(name, Box::new(self.parse_pattern()?)), line, col })
    }

    // ------------------------------------------------------------ expressions

    pub fn parse_expr(&mut self) -> Result<Expr> {
        self.parse_binary(1)
    }

    fn binop_info(t: &Tok) -> Option<(BinOp, u8)> {
        Some(match t {
            Tok::OrOr => (BinOp::Or, 1),
            Tok::AndAnd => (BinOp::And, 2),
            Tok::EqEq => (BinOp::Eq, 3),
            Tok::NotEq => (BinOp::Ne, 3),
            Tok::Lt => (BinOp::Lt, 4),
            Tok::Le => (BinOp::Le, 4),
            Tok::Gt => (BinOp::Gt, 4),
            Tok::Ge => (BinOp::Ge, 4),
            Tok::Pipe => (BinOp::BitOr, 5),
            Tok::Caret => (BinOp::BitXor, 6),
            Tok::Amp => (BinOp::BitAnd, 7),
            Tok::Shl => (BinOp::Shl, 8),
            Tok::PlusWrap => (BinOp::AddW, 9),
            Tok::MinusWrap => (BinOp::SubW, 9),
            Tok::StarWrap => (BinOp::MulW, 10),
            Tok::Plus => (BinOp::Add, 9),
            Tok::Minus => (BinOp::Sub, 9),
            Tok::Star => (BinOp::Mul, 10),
            Tok::Slash => (BinOp::Div, 10),
            Tok::Percent => (BinOp::Rem, 10),
            _ => return None,
        })
    }

    fn is_type_start(&self, n: usize) -> bool {
        matches!(
            self.peek_at(n),
            Tok::Ident(_) | Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::LParen | Tok::KwFn
        )
    }

    /// Does this line go on with the expression of the line before? It does when it starts with
    /// an operator that no statement can start with.
    fn goes_on(&self) -> bool {
        match &self.peek().tok {
            Tok::AndAnd | Tok::OrOr | Tok::Plus | Tok::Slash | Tok::Percent | Tok::EqEq | Tok::NotEq | Tok::Le | Tok::Ge => true,
            Tok::Question => matches!(self.peek_at(1), Tok::Question),
            _ => false,
        }
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<Expr> {
        let mut lhs = self.parse_unary()?;
        for n in 0.. {
            if n > MAX_CHAIN {
                return self.too_long();
            }
            let t = self.peek();
            if t.nl_before && !self.goes_on() {
                break;
            }
            if matches!(t.tok, Tok::KwIn) {
                return self.err("there is no `x in xs` as a question: write `xs.contains(x)`, or `m.has(key)` for a map");
            }
            // `i++`
            if matches!((&t.tok, self.peek_at(1)), (Tok::Plus, Tok::Plus) | (Tok::Minus, Tok::Minus)) {
                let after = &self.toks[(self.pos + 2).min(self.toks.len() - 1)];
                if after.nl_before || matches!(after.tok, Tok::Semi | Tok::RParen | Tok::RBrace | Tok::Eof) {
                    let sign = if t.tok == Tok::Plus { "+" } else { "-" };
                    return self.err(format!("there is no `{sign}{sign}`: write `i {sign}= 1`"));
                }
            }
            if let Tok::Ident(w) = &t.tok {
                if (w == "is" || w == "as") && self.is_type_start(1) {
                    let prec = if w == "is" { 4 } else { 11 };
                    if prec < min_prec {
                        break;
                    }
                    let is = w == "is";
                    let (line, col) = (t.line, t.col);
                    self.next();
                    let ty = self.parse_type()?;
                    let kind = if is { ExprKind::Is(Box::new(lhs), ty) } else { ExprKind::As(Box::new(lhs), ty) };
                    lhs = Expr { kind, line, col };
                    continue;
                }
            }
            // `>>` is lexed as two adjacent `>` so that `List<List<int>>` still parses
            let is_shr = matches!(t.tok, Tok::Gt)
                && matches!(&self.toks[(self.pos + 1).min(self.toks.len() - 1)], n if matches!(n.tok, Tok::Gt) && n.line == t.line && n.col == t.col + 1);
            if matches!(t.tok, Tok::Gt)
                && matches!(&self.toks[(self.pos + 1).min(self.toks.len() - 1)], n if matches!(n.tok, Tok::Ge) && n.line == t.line && n.col == t.col + 1)
            {
                break; // `>>=`
            }
            // `a ?? b` (null default; right-associative, loosest) ==> `__coalesce(a, b)`
            if matches!(t.tok, Tok::Question) && matches!(self.peek_at(1), Tok::Question) {
                let (line, col) = (t.line, t.col);
                self.next();
                self.next();
                let rhs = if self.at_leaving() {
                    // `a ?? throw x`: an expression that never has a value
                    let leave = self.parse_stmt()?;
                    let never = Stmt { kind: StmtKind::Expr(call_ident("panic", vec![Expr { kind: ExprKind::Str(String::new()), line, col }], line, col)), line, col };
                    Expr { kind: ExprKind::If { cond: Box::new(Expr { kind: ExprKind::Bool(true), line, col }), then_b: vec![leave], else_b: Some(vec![never]) }, line, col }
                } else {
                    self.deeper()?;
                    let rhs = self.parse_binary(1);
                    self.depth -= 1;
                    rhs?
                };
                let callee = Expr { kind: ExprKind::Ident("__coalesce".into()), line, col };
                let args = vec![Arg { name: None, value: lhs }, Arg { name: None, value: rhs }];
                lhs = Expr { kind: ExprKind::Call { callee: Box::new(callee), args }, line, col };
                continue;
            }
            let Some((op, prec)) = (if is_shr { Some((BinOp::Shr, 8)) } else { Self::binop_info(&t.tok) }) else { break };
            if prec < min_prec {
                break;
            }
            let (line, col) = (t.line, t.col);
            if is_shr {
                self.next();
            }
            self.next();
            let rhs = self.parse_binary(prec + 1)?;
            lhs = Expr { kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), line, col };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        self.deeper()?;
        let r = self.parse_unary_in();
        self.depth -= 1;
        r
    }

    fn parse_unary_in(&mut self) -> Result<Expr> {
        let (line, col) = (self.peek().line, self.peek().col);
        if self.eat(&Tok::Minus) {
            let e = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Neg, Box::new(e)), line, col });
        }
        if self.eat(&Tok::Bang) {
            let e = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Not, Box::new(e)), line, col });
        }
        if self.eat(&Tok::Tilde) {
            let e = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::BitNot, Box::new(e)), line, col });
        }
        // `try read_file(path)`: the value, or null when it throws
        if self.at_try_expr() {
            self.next();
            let e = self.parse_unary()?;
            let lambda = Expr { kind: ExprKind::Lambda { params: vec![], body: LambdaBody::Expr(Box::new(e)) }, line, col };
            return Ok(call_ident("__try", vec![throwing_lambda(lambda)], line, col));
        }
        // `await task`  ==>  `task.await()`
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "await")
            && !matches!(
                self.peek_at(1),
                Tok::Assign | Tok::Dot | Tok::Comma | Tok::RParen | Tok::RBracket | Tok::Semi | Tok::Colon | Tok::Eof | Tok::RBrace
            )
            && !self.peek_at_nl(1)
        {
            self.next();
            let e = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::MethodCall { recv: Box::new(e), name: "await".into(), args: vec![] }, line, col });
        }
        self.parse_pow()
    }

    /// `**` is right-associative and binds tighter than unary minus: -2**2 == -4.
    fn parse_pow(&mut self) -> Result<Expr> {
        let base = self.parse_postfix()?;
        if self.at(&Tok::StarStar) && !self.peek().nl_before {
            let (line, col) = (self.peek().line, self.peek().col);
            self.next();
            let exp = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Binary(BinOp::Pow, Box::new(base), Box::new(exp)), line, col });
        }
        Ok(base)
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let mut e = self.parse_primary()?;
        for n in 0.. {
            if n > MAX_CHAIN {
                return self.too_long();
            }
            let t = self.peek().clone();
            match t.tok {
                Tok::LParen if !t.nl_before => {
                    let args = self.parse_args()?;
                    e = Expr { kind: ExprKind::Call { callee: Box::new(e), args }, line: t.line, col: t.col };
                }
                Tok::LBracket if !t.nl_before => {
                    self.next();
                    let lo = if self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq) { None } else { Some(Box::new(self.parse_expr()?)) };
                    if self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq) {
                        let inclusive = self.at(&Tok::DotDotEq);
                        self.next();
                        let hi = if self.at(&Tok::RBracket) { None } else { Some(Box::new(self.parse_expr()?)) };
                        self.expect(Tok::RBracket, "']'")?;
                        e = Expr { kind: ExprKind::Slice { base: Box::new(e), lo, hi, inclusive }, line: t.line, col: t.col };
                    } else {
                        self.expect(Tok::RBracket, "']'")?;
                        e = Expr { kind: ExprKind::Index(Box::new(e), lo.unwrap()), line: t.line, col: t.col };
                    }
                }
                Tok::Question if !t.nl_before && matches!(self.peek_at(1), Tok::Question) => break,
                Tok::ColonColon => {
                    return self.err("`::` is a dot now: `Color.Red`, `Duration.days(2)` (`firefly upgrade` converts code from before 1.0)");
                }
                Tok::Question if !t.nl_before && self.is_ternary() => {
                    return self.err("there is no `a ? b : c`: write `if a { b } else { c }`, which is also an expression");
                }
                Tok::Question if !t.nl_before => {
                    self.next();
                    e = Expr { kind: ExprKind::Try(Box::new(e)), line: t.line, col: t.col };
                }
                // `x!!` (assert non-null) ==> `__not_null(x)`
                Tok::Bang if !t.nl_before && matches!(self.peek_at(1), Tok::Bang) => {
                    self.next();
                    self.next();
                    let callee = Expr { kind: ExprKind::Ident("__not_null".into()), line: t.line, col: t.col };
                    e = Expr { kind: ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value: e }] }, line: t.line, col: t.col };
                }
                Tok::Dot => {
                    self.next();
                    let nt = self.next();
                    let name = match nt.tok {
                        Tok::Ident(s) => s,
                        Tok::KwNew => "new".to_string(),
                        Tok::Int(n) => n.to_string(),
                        Tok::Float(v) => {
                            // `t.0.1` lexes as `t` `.` `0.1`: split it into two field accesses
                            let txt = format!("{v:?}");
                            let (a, b) = txt.split_once('.').unwrap_or((&txt, "0"));
                            e = Expr { kind: ExprKind::Field(Box::new(e), a.to_string()), line: nt.line, col: nt.col };
                            b.to_string()
                        }
                        other => {
                            return Err(FireflyError::new(
                                nt.line,
                                nt.col,
                                format!("expected a field or method name after '.', found {}", describe(&other)),
                            ));
                        }
                    };
                    if self.at(&Tok::LParen) && !self.peek().nl_before {
                        let args = self.parse_args()?;
                        e = Expr { kind: ExprKind::MethodCall { recv: Box::new(e), name, args }, line: nt.line, col: nt.col };
                    } else {
                        e = Expr { kind: ExprKind::Field(Box::new(e), name), line: nt.line, col: nt.col };
                    }
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_args(&mut self) -> Result<Vec<Arg>> {
        self.expect(Tok::LParen, "'('")?;
        let mut args = Vec::new();
        if !self.at(&Tok::RParen) {
            loop {
                let mut name = None;
                if let Tok::Ident(n) = self.peek().tok.clone() {
                    if matches!(self.peek_at(1), Tok::Colon) {
                        self.next();
                        self.next();
                        name = Some(n);
                    }
                }
                let value = self.parse_expr()?;
                args.push(Arg { name, value });
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen, "')'")?;
        Ok(args)
    }

    /// Is the parenthesis at the current position the start of a lambda `(..) ->`?
    fn paren_is_lambda(&self) -> bool {
        let mut depth = 0usize;
        let mut i = self.pos;
        while i < self.toks.len() {
            match self.toks[i].tok {
                Tok::LParen => depth += 1,
                Tok::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        let throws = matches!(self.toks.get(i + 1).map(|t| &t.tok), Some(Tok::Ident(w)) if w == "throws");
                        return matches!(self.toks.get(i + 1 + throws as usize).map(|t| &t.tok), Some(Tok::Arrow));
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// At a `{` where a block could also start: is it a map, `{"a": 1}`?
    fn is_map_lit(&self) -> bool {
        matches!(self.peek_at(1), Tok::Str(_) | Tok::Interp(_) | Tok::Int(_) | Tok::Char(_) | Tok::Ident(_))
            && matches!(self.peek_at(2), Tok::Colon)
            && !matches!(self.peek_at(3), Tok::KwFor | Tok::KwWhile)
    }

    /// `{"a": 1, "b": 2}` ==> `__map_lit("a", 1, "b", 2)`, `{1, 2}` ==> `__set_lit([1, 2])`
    fn parse_braces(&mut self) -> Result<Expr> {
        let t = self.next();
        let (line, col) = (t.line, t.col);
        let mut parts = Vec::new();
        let mut is_map = None;
        while !self.at(&Tok::RBrace) {
            let k = self.parse_expr()?;
            let pair = self.at(&Tok::Colon);
            if *is_map.get_or_insert(pair) != pair {
                return self.err(if pair { "a set has no `:`: write `{1, 2}` for a set or `{\"a\": 1, \"b\": 2}` for a map" } else { "expected `: value` after the key of a map" });
            }
            parts.push(k);
            if pair {
                self.next();
                parts.push(self.parse_expr()?);
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RBrace, "',' or '}'")?;
        if is_map == Some(false) {
            let list = Expr { kind: ExprKind::ArrayLit(parts), line, col };
            return Ok(call_ident("__set_lit", vec![list], line, col));
        }
        Ok(call_ident("__map_lit", parts, line, col))
    }

    fn parse_lambda_body(&mut self) -> Result<LambdaBody> {
        if self.at(&Tok::LBrace) && !self.is_map_lit() {
            // a `yield` in there does not belong to the function around it
            let outer = self.yields.take();
            let b = self.parse_block();
            if let Some((l, c)) = std::mem::replace(&mut self.yields, outer) {
                return Err(FireflyError::new(l, c, "`yield` can't be used in a lambda: write a function that returns an `Iterator<T>`"));
            }
            return Ok(LambdaBody::Block(b?));
        }
        Ok(LambdaBody::Expr(Box::new(self.parse_expr()?)))
    }

    fn parse_if_expr(&mut self) -> Result<Expr> {
        let t = self.next();
        if matches!(&self.peek().tok, Tok::Ident(w) if w == "let") && !matches!(self.peek_at(1), Tok::Assign | Tok::Dot | Tok::LParen) {
            // `if let PATTERN = expr { .. } else { .. }`  ==>  match
            self.next();
            let pat = self.parse_pattern()?;
            self.expect(Tok::Assign, "'=' in `if let`")?;
            let scrut = self.parse_expr()?;
            let then_b = self.parse_block()?;
            let mut else_b: Vec<Stmt> = Vec::new();
            if self.eat(&Tok::KwElse) {
                if self.at(&Tok::KwIf) {
                    let (l, c) = (self.peek().line, self.peek().col);
                    let inner = self.parse_if_expr()?;
                    else_b = vec![Stmt { kind: StmtKind::Expr(inner), line: l, col: c }];
                } else {
                    else_b = self.parse_block()?;
                }
            }
            let wild = Pattern { kind: PatKind::Wild, line: t.line, col: t.col };
            let arms = vec![Arm { pat, guard: None, body: then_b }, Arm { pat: wild, guard: None, body: else_b }];
            return Ok(Expr { kind: ExprKind::Match { scrut: Box::new(scrut), arms }, line: t.line, col: t.col });
        }
        let cond = self.parse_expr()?;
        let then_b = self.parse_block()?;
        let mut else_b = None;
        if self.eat(&Tok::KwElse) {
            if self.at(&Tok::KwIf) {
                let (l, c) = (self.peek().line, self.peek().col);
                let inner = self.parse_if_expr()?;
                else_b = Some(vec![Stmt { kind: StmtKind::Expr(inner), line: l, col: c }]);
            } else {
                else_b = Some(self.parse_block()?);
            }
        }
        Ok(Expr { kind: ExprKind::If { cond: Box::new(cond), then_b, else_b }, line: t.line, col: t.col })
    }

    /// `throw x`, `return`, `break` or `continue`, which may stand after `=>` and `??`.
    fn at_leaving(&self) -> bool {
        match &self.peek().tok {
            Tok::KwReturn | Tok::KwBreak | Tok::KwContinue => true,
            Tok::Ident(w) => w == "throw" && !self.peek_at_nl(1) && matches!(self.peek_at(1), Tok::Ident(_)),
            _ => false,
        }
    }

    fn parse_match(&mut self) -> Result<Expr> {
        let t = self.next();
        let scrut = self.parse_expr()?;
        self.expect(Tok::LBrace, "'{'")?;
        let mut arms = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in match");
            }
            let pat = self.parse_pattern()?;
            let guard = if self.eat(&Tok::KwIf) { Some(self.parse_expr()?) } else { None };
            self.expect(Tok::FatArrow, "'=>'")?;
            let body = if self.at(&Tok::LBrace) && !self.is_map_lit() {
                self.parse_block()?
            } else if self.at_leaving() {
                vec![self.parse_stmt()?]
            } else {
                let (l, c) = (self.peek().line, self.peek().col);
                let e = self.parse_expr()?;
                vec![Stmt { kind: StmtKind::Expr(e), line: l, col: c }]
            };
            arms.push(Arm { pat, guard, body });
            if !self.eat(&Tok::Comma) {
                self.eat(&Tok::Semi);
            }
        }
        self.expect(Tok::RBrace, "'}'")?;
        if arms.is_empty() {
            return Err(FireflyError::new(t.line, t.col, "a match needs at least one arm"));
        }
        Ok(Expr { kind: ExprKind::Match { scrut: Box::new(scrut), arms }, line: t.line, col: t.col })
    }

    fn parse_interp(&mut self, parts: Vec<InterpTok>) -> Result<Vec<InterpPart>> {
        let mut out = Vec::new();
        for p in parts {
            match p {
                InterpTok::Lit(s) => out.push(InterpPart::Lit(s)),
                InterpTok::Expr { src, line, col } => {
                    // optional `:format` at the end
                    let mut text = src.as_str();
                    let mut format = None;
                    if let Some(i) = text.rfind(':') {
                        // (`::` belongs to a path, except before a colon as the fill character)
                        if !text[..i].ends_with(':') || text[i + 1..].starts_with(['<', '>', '^']) {
                            let at = if text[..i].ends_with(':') { i - 1 } else { i };
                            format = Format::parse(&text[at + 1..]);
                            if format.is_some() {
                                text = &text[..at];
                            }
                        }
                    }
                    let file = line >> 20;
                    let toks = lex_at(text, file, line & 0xF_FFFF, col)?;
                    let mut sub = Parser::new(toks);
                    sub.depth = self.depth;
                    let e = sub.parse_expr()?;
                    // (a mistake in a block, which the parser has gone on after)
                    if !sub.errors.is_empty() {
                        return Err(sub.errors.swap_remove(0));
                    }
                    if !sub.at(&Tok::Eof) {
                        return sub.err("unexpected tokens in string interpolation");
                    }
                    out.push(InterpPart::Expr(e, format));
                }
            }
        }
        Ok(out)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let t = self.peek().clone();
        let (line, col) = (t.line, t.col);
        let mk = |kind| Expr { kind, line, col };
        match t.tok {
            Tok::LBrace => self.parse_braces(),
            Tok::Int(v) => {
                self.next();
                let lit = mk(ExprKind::Int(v));
                self.with_unit(lit)
            }
            Tok::Char(v) => {
                self.next();
                Ok(mk(ExprKind::Char(v)))
            }
            Tok::Float(v) => {
                self.next();
                let lit = mk(ExprKind::Float(v));
                self.with_unit(lit)
            }
            Tok::Str(s) => {
                self.next();
                Ok(mk(ExprKind::Str(s)))
            }
            Tok::Interp(parts) => {
                self.next();
                let ps = self.parse_interp(parts)?;
                Ok(mk(ExprKind::Interp(ps)))
            }
            Tok::KwTrue => {
                self.next();
                Ok(mk(ExprKind::Bool(true)))
            }
            Tok::KwFalse => {
                self.next();
                Ok(mk(ExprKind::Bool(false)))
            }
            Tok::Ident(ref name) if name == "super" && matches!(self.peek_at(1), Tok::LParen | Tok::Dot) => {
                self.next();
                Ok(mk(ExprKind::Super))
            }
            Tok::Ident(name) => {
                let name = if name == "this" { "self".to_string() } else { name };
                if matches!(self.peek_at(1), Tok::Arrow) {
                    // `x -> body`
                    self.next();
                    self.next();
                    let body = self.parse_lambda_body()?;
                    return Ok(mk(ExprKind::Lambda { params: vec![LParam { name, line, col, ty: None }], body }));
                }
                if matches!(self.peek_at(1), Tok::Ident(w) if w == "throws") && matches!(self.peek_at(2), Tok::Arrow) {
                    // `x throws -> body`
                    self.next();
                    self.next();
                    self.next();
                    let body = self.parse_lambda_body()?;
                    let lam = mk(ExprKind::Lambda { params: vec![LParam { name, line, col, ty: None }], body });
                    return Ok(throwing_lambda(lam));
                }
                if matches!(self.peek_at(1), Tok::Lt) && name.trim_start_matches('_').starts_with(|c: char| c.is_ascii_uppercase()) {
                    // `Box<int>.field` / `Box<int>.method()`: static members of an instantiation
                    let save = self.pos;
                    if let Ok(te) = self.parse_type() {
                        if self.at(&Tok::Dot) {
                            return Ok(mk(ExprKind::TypeName(te)));
                        }
                        // `List<int>()`: a constructor call of a generic type, without `new`
                        if self.at(&Tok::LParen) && matches!(te.kind, TyKind::Named(_, ref a) if !a.is_empty()) {
                            let args = self.parse_args()?;
                            return Ok(mk(ExprKind::NewObj { ty: te, args }));
                        }
                    }
                    self.pos = save;
                }
                self.next();
                Ok(mk(ExprKind::Ident(name)))
            }
            // `int.MAX`
            Tok::KwInt | Tok::KwFloat | Tok::KwBool if matches!(self.peek_at(1), Tok::Dot | Tok::ColonColon) => {
                self.next();
                Ok(mk(ExprKind::Ident(match t.tok {
                    Tok::KwInt => "int",
                    Tok::KwFloat => "float",
                    _ => "bool",
                }.to_string())))
            }
            // conversions: int(x), float(x), and the type keywords as callee names
            Tok::KwInt | Tok::KwFloat if matches!(self.peek_at(1), Tok::LParen) => {
                self.next();
                let name = if t.tok == Tok::KwInt { "int" } else { "float" };
                let callee = Expr { kind: ExprKind::Ident(name.to_string()), line, col };
                let args = self.parse_args()?;
                Ok(mk(ExprKind::Call { callee: Box::new(callee), args }))
            }
            Tok::KwNew => {
                self.next();
                let ty = self.parse_type()?;
                if self.at(&Tok::LBracket) {
                    self.next();
                    let len = self.parse_expr()?;
                    self.expect(Tok::RBracket, "']'")?;
                    Ok(mk(ExprKind::NewArray { elem: ty, len: Box::new(len) }))
                } else if self.at(&Tok::LParen) {
                    let args = self.parse_args()?;
                    Ok(mk(ExprKind::NewObj { ty, args }))
                } else {
                    self.err("expected `[n]` or `(...)` after `new Type`")
                }
            }
            Tok::KwIf => self.parse_if_expr(),
            Tok::KwMatch => self.parse_match(),
            Tok::LParen => {
                if self.paren_is_lambda() {
                    self.next();
                    let mut params = Vec::new();
                    if !self.at(&Tok::RParen) {
                        loop {
                            if matches!(self.peek().tok, Tok::Ident(_))
                                && matches!(self.peek_at(1), Tok::Comma | Tok::RParen)
                            {
                                let (n, line, col) = self.expect_ident("parameter name")?;
                                params.push(LParam { name: n, line, col, ty: None });
                            } else {
                                let ty = self.parse_type()?;
                                let (n, line, col) = self.expect_ident("parameter name")?;
                                params.push(LParam { name: n, line, col, ty: Some(ty) });
                            }
                            if !self.eat(&Tok::Comma) {
                                break;
                            }
                        }
                    }
                    self.expect(Tok::RParen, "')'")?;
                    let throws = self.eat_throws();
                    self.expect(Tok::Arrow, "'->'")?;
                    let body = self.parse_lambda_body()?;
                    let lam = mk(ExprKind::Lambda { params, body });
                    return Ok(if throws { throwing_lambda(lam) } else { lam });
                }
                self.next();
                let first = self.parse_expr()?;
                if self.at(&Tok::Comma) {
                    let mut items = vec![first];
                    while self.eat(&Tok::Comma) {
                        items.push(self.parse_expr()?);
                    }
                    self.expect(Tok::RParen, "')'")?;
                    return Ok(mk(ExprKind::TupleLit(items)));
                }
                self.expect(Tok::RParen, "')'")?;
                Ok(first)
            }
            Tok::LBracket => {
                self.next();
                let mut items = Vec::new();
                if !self.at(&Tok::RBracket) {
                    loop {
                        items.push(self.parse_expr()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(Tok::RBracket, "']'")?;
                Ok(mk(ExprKind::ArrayLit(items)))
            }
            other => self.err(format!("expected an expression, found {}", describe(&other))),
        }
    }
}

/// `name(args...)`
fn call_ident(name: &str, args: Vec<Expr>, line: u32, col: u32) -> Expr {
    let callee = Expr { kind: ExprKind::Ident(name.into()), line, col };
    Expr { kind: ExprKind::Call { callee: Box::new(callee), args: args.into_iter().map(|value| Arg { name: None, value }).collect() }, line, col }
}

/// A lambda marked `throws` is passed to the checker as `__throws_lambda(lambda)`.
fn throwing_lambda(lam: Expr) -> Expr {
    let (line, col) = (lam.line, lam.col);
    let callee = Expr { kind: ExprKind::Ident("__throws_lambda".into()), line, col };
    Expr { kind: ExprKind::Call { callee: Box::new(callee), args: vec![Arg { name: None, value: lam }] }, line, col }
}

pub fn describe(t: &Tok) -> String {
    match t {
        Tok::Int(v) => format!("number {v}"),
        Tok::Char(_) => "a char literal".into(),
        Tok::Float(v) => {
            let s = format!("{v:?}");
            format!("number {}", s.strip_suffix(".0").unwrap_or(&s))
        }
        Tok::Str(_) | Tok::Interp(_) => "a string".into(),
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Eof => "end of file".into(),
        Tok::LParen => "'('".into(),
        Tok::RParen => "')'".into(),
        Tok::LBrace => "'{'".into(),
        Tok::RBrace => "'}'".into(),
        Tok::LBracket => "'['".into(),
        Tok::RBracket => "']'".into(),
        Tok::Comma => "','".into(),
        Tok::Semi => "';'".into(),
        Tok::Assign => "'='".into(),
        Tok::Arrow => "'->'".into(),
        Tok::FatArrow => "'=>'".into(),
        Tok::Colon => "':'".into(),
        Tok::Dot => "'.'".into(),
        Tok::ColonColon => "'::'".into(),
        Tok::DotDot => "'..'".into(),
        Tok::DotDotEq => "'..='".into(),
        Tok::Question => "'?'".into(),
        Tok::Plus => "'+'".into(),
        Tok::Minus => "'-'".into(),
        Tok::Star => "'*'".into(),
        Tok::Slash => "'/'".into(),
        Tok::Percent => "'%'".into(),
        Tok::StarStar => "'**'".into(),
        Tok::PlusEq => "'+='".into(),
        Tok::PlusWrap => "'+%'".into(),
        Tok::MinusWrap => "'-%'".into(),
        Tok::StarWrap => "'*%'".into(),
        Tok::PlusWrapEq => "'+%='".into(),
        Tok::MinusWrapEq => "'-%='".into(),
        Tok::StarWrapEq => "'*%='".into(),
        Tok::MinusEq => "'-='".into(),
        Tok::StarEq => "'*='".into(),
        Tok::SlashEq => "'/='".into(),
        Tok::PercentEq => "'%='".into(),
        Tok::EqEq => "'=='".into(),
        Tok::NotEq => "'!='".into(),
        Tok::Lt => "'<'".into(),
        Tok::Le => "'<='".into(),
        Tok::Gt => "'>'".into(),
        Tok::Ge => "'>='".into(),
        Tok::AndAnd => "'&&'".into(),
        Tok::OrOr => "'||'".into(),
        Tok::Bang => "'!'".into(),
        Tok::Amp => "'&'".into(),
        Tok::Pipe => "'|'".into(),
        Tok::Caret => "'^'".into(),
        Tok::Tilde => "'~'".into(),
        Tok::Shl => "'<<'".into(),
        Tok::AmpEq => "'&='".into(),
        Tok::PipeEq => "'|='".into(),
        Tok::CaretEq => "'^='".into(),
        Tok::ShlEq => "'<<='".into(),
        // keywords: KwIn -> 'in'
        other => format!("'{}'", format!("{other:?}").trim_start_matches("Kw").to_lowercase()),
    }
}

/// Names of the items in `items` (used to find what a `private` definition declared).
fn item_names(items: &Items) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    v.extend(items.fns.iter().map(|x| x.name.clone()));
    v.extend(items.structs.iter().map(|x| x.name.clone()));
    v.extend(items.classes.iter().map(|x| x.name.clone()));
    v.extend(items.interfaces.iter().map(|x| x.name.clone()));
    v.extend(items.enums.iter().map(|x| x.name.clone()));
    v.extend(items.consts.iter().map(|x| x.name.clone()));
    v.extend(items.aliases.iter().map(|x| x.name.clone()));
    v.extend(items.externs.iter().map(|x| x.item.name.clone()));
    v
}
