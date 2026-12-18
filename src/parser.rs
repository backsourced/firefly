//! Parser: tokens -> AST.
//!
//! Syntax notes (Java-flavoured, boilerplate stripped):
//!  * no class / main wrapper: top-level statements are the program
//!  * semicolons are optional; a binary operator, `(`, `[` or `?` that starts a
//!    new line begins a new statement (a leading `.` continues a method chain)
//!  * conditions need no parentheses: `if x < 3 { ... }`
//!  * types come first: `int x = 1`, `List<int> xs`, `float area(Shape s) { }`
//!  * `if`, `match` are expressions; blocks yield their last expression

use crate::ast::*;
use crate::error::{FireflyError, Result};
use crate::lexer::{lex_at, InterpTok, Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
}

fn is_prim_type_kw(t: &Tok) -> bool {
    matches!(t, Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::KwVoid | Tok::KwVar)
}

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser { toks, pos: 0 }
    }

    fn peek(&self) -> &Token {
        &self.toks[self.pos]
    }
    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].tok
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
        while !self.at(&Tok::Eof) {
            match self.peek().tok {
                Tok::KwStruct => items.structs.push(self.parse_struct()?),
                Tok::KwEnum => items.enums.push(self.parse_enum()?),
                Tok::KwTrait => items.traits.push(self.parse_trait()?),
                Tok::KwImpl => items.impls.push(self.parse_impl()?),
                Tok::KwConst => items.consts.push(self.parse_const()?),
                Tok::KwImport => {
                    let t = self.next();
                    match self.next().tok {
                        Tok::Str(path) => items.imports.push(ImportItem { path, line: t.line, col: t.col }),
                        _ => return Err(FireflyError::new(t.line, t.col, "expected a file path string after `import`")),
                    }
                    self.eat(&Tok::Semi);
                }
                _ => {
                    if self.is_fn_header() {
                        items.fns.push(self.parse_fn_item()?);
                    } else {
                        main.push(self.parse_stmt()?);
                    }
                }
            }
        }
        Ok(Program { items, main })
    }

    /// Does a function declaration start here: `Type name [<T>] (`?
    fn is_fn_header(&mut self) -> bool {
        let save = self.pos;
        let ok = self.try_fn_header().is_some();
        self.pos = save;
        ok
    }
    fn try_fn_header(&mut self) -> Option<()> {
        self.parse_type().ok()?;
        if !matches!(self.peek().tok, Tok::Ident(_)) {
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
        let t = self.peek().clone();
        let (line, col) = (t.line, t.col);
        let mk = |kind| TypeExpr { kind, line, col };
        let mut ty = match t.tok {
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
                let r = self.parse_type()?;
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
        while self.at(&Tok::LBracket) && matches!(self.peek_at(1), Tok::RBracket) {
            self.next();
            self.next();
            ty = TypeExpr { kind: TyKind::Array(Box::new(ty)), line, col };
        }
        Ok(ty)
    }

    fn parse_generics(&mut self) -> Result<Vec<GenericParam>> {
        self.expect(Tok::Lt, "'<'")?;
        let mut gs = Vec::new();
        loop {
            let (name, _, _) = self.expect_ident("a type parameter name")?;
            let mut bounds = Vec::new();
            if self.eat(&Tok::Colon) {
                loop {
                    let (b, _, _) = self.expect_ident("a trait name")?;
                    bounds.push(b);
                    if !self.eat(&Tok::Plus) {
                        break;
                    }
                }
            }
            gs.push(GenericParam { name, bounds });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::Gt, "'>'")?;
        Ok(gs)
    }

    // ------------------------------------------------------------------ items

    fn parse_fn_item(&mut self) -> Result<FnItem> {
        let ret = self.parse_type()?;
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
                    params.push(ParamItem { name: "self".into(), ty: None, line: pl, col: pc });
                } else {
                    let ty = self.parse_type()?;
                    let (pname, l2, c2) = self.expect_ident("parameter name")?;
                    params.push(ParamItem { name: pname, ty: Some(ty), line: l2, col: c2 });
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen, "')'")?;
        let body = if self.at(&Tok::LBrace) { Some(self.parse_block()?) } else { None };
        Ok(FnItem { name, generics, params, ret, body, line, col })
    }

    fn parse_struct(&mut self) -> Result<StructItem> {
        let t = self.next();
        let (name, _, _) = self.expect_ident("struct name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        self.expect(Tok::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in struct");
            }
            let ty = self.parse_type()?;
            let (fname, _, _) = self.expect_ident("field name")?;
            fields.push((fname, ty));
            if !self.eat(&Tok::Comma) {
                self.eat(&Tok::Semi);
            }
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(StructItem { name, generics, fields, line: t.line, col: t.col })
    }

    fn parse_enum(&mut self) -> Result<EnumItem> {
        let t = self.next();
        let (name, _, _) = self.expect_ident("enum name")?;
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        self.expect(Tok::LBrace, "'{'")?;
        let mut variants = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in enum");
            }
            let (vname, _, _) = self.expect_ident("variant name")?;
            let mut fields = Vec::new();
            if self.eat(&Tok::LParen) {
                if !self.at(&Tok::RParen) {
                    loop {
                        fields.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(Tok::RParen, "')'")?;
            }
            variants.push(VariantItem { name: vname, fields });
            if !self.eat(&Tok::Comma) {
                self.eat(&Tok::Semi);
            }
        }
        self.expect(Tok::RBrace, "'}'")?;
        if variants.is_empty() {
            return Err(FireflyError::new(t.line, t.col, "an enum needs at least one variant"));
        }
        Ok(EnumItem { name, generics, variants, line: t.line, col: t.col })
    }

    fn parse_trait(&mut self) -> Result<TraitItem> {
        let t = self.next();
        let (name, _, _) = self.expect_ident("trait name")?;
        self.expect(Tok::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file in trait");
            }
            methods.push(self.parse_fn_item()?);
            self.eat(&Tok::Semi);
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(TraitItem { name, methods, line: t.line, col: t.col })
    }

    fn parse_impl(&mut self) -> Result<ImplItem> {
        let t = self.next();
        let generics = if self.at(&Tok::Lt) { self.parse_generics()? } else { vec![] };
        let first = self.parse_type()?;
        let (self_ty, trait_name) = if self.eat(&Tok::KwFor) {
            let tn = match &first.kind {
                TyKind::Named(n, a) if a.is_empty() => (n.clone(), first.line, first.col),
                _ => return Err(FireflyError::new(first.line, first.col, "expected a trait name before `for`")),
            };
            (self.parse_type()?, Some(tn))
        } else {
            (first, None)
        };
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
        Ok(ImplItem { generics, self_ty, trait_name, methods, line: t.line, col: t.col })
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

    fn parse_block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(Tok::LBrace, "'{'")?;
        let mut stmts = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file: missing '}'");
            }
            stmts.push(self.parse_stmt()?);
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(stmts)
    }

    fn end_stmt(&mut self) {
        self.eat(&Tok::Semi);
    }

    /// 0 = not a declaration, 1 = variable declaration, 2 = function declaration
    fn decl_kind(&mut self) -> u8 {
        let starts = matches!(
            self.peek().tok,
            Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::KwVar | Tok::KwFn | Tok::Ident(_) | Tok::LParen
        );
        if !starts {
            return 0;
        }
        let save = self.pos;
        let r = if self.parse_type().is_ok() && matches!(self.peek().tok, Tok::Ident(_)) {
            self.next();
            if matches!(self.peek().tok, Tok::LParen | Tok::Lt) { 2 } else { 1 }
        } else {
            0
        };
        self.pos = save;
        r
    }

    fn parse_stmt(&mut self) -> Result<Stmt> {
        let (line, col) = (self.peek().line, self.peek().col);
        let mk = |kind| Stmt { kind, line, col };
        let tok = self.peek().tok.clone();
        match tok {
            Tok::Semi => {
                self.next();
                // empty statement: a harmless literal expression
                Ok(mk(StmtKind::Expr(Expr { kind: ExprKind::Bool(true), line, col })))
            }
            Tok::KwWhile => {
                self.next();
                let cond = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(mk(StmtKind::While { cond, body }))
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
            Tok::KwBreak => {
                self.next();
                self.end_stmt();
                Ok(mk(StmtKind::Break))
            }
            Tok::KwContinue => {
                self.next();
                self.end_stmt();
                Ok(mk(StmtKind::Continue))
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
                        Tok::PlusEq => Some(Some(BinOp::Add)),
                        Tok::MinusEq => Some(Some(BinOp::Sub)),
                        Tok::StarEq => Some(Some(BinOp::Mul)),
                        Tok::SlashEq => Some(Some(BinOp::Div)),
                        Tok::PercentEq => Some(Some(BinOp::Rem)),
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

    fn parse_for(&mut self) -> Result<Stmt> {
        let (line, col) = (self.peek().line, self.peek().col);
        self.next();
        let mut vars = vec![self.expect_ident("loop variable")?.0];
        if self.eat(&Tok::Comma) {
            vars.push(self.expect_ident("second loop variable")?.0);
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
        let body = self.parse_block()?;
        Ok(Stmt { kind: StmtKind::ForEach { vars, iter: start, body }, line, col })
    }

    // --------------------------------------------------------------- patterns

    fn parse_pattern(&mut self) -> Result<Pattern> {
        let t = self.peek().clone();
        let (line, col) = (t.line, t.col);
        let mk = |kind| Pattern { kind, line, col };
        match t.tok {
            Tok::Int(v) => {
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
                if name == "_" && !self.at(&Tok::LParen) && !self.at(&Tok::ColonColon) {
                    return Ok(mk(PatKind::Wild));
                }
                let mut path = vec![name];
                while self.eat(&Tok::ColonColon) {
                    path.push(self.expect_ident_or_new("a name after '::'")?.0);
                }
                if self.eat(&Tok::LParen) {
                    let mut subs = Vec::new();
                    if !self.at(&Tok::RParen) {
                        loop {
                            subs.push(self.parse_pattern()?);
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
            Tok::Plus => (BinOp::Add, 5),
            Tok::Minus => (BinOp::Sub, 5),
            Tok::Star => (BinOp::Mul, 6),
            Tok::Slash => (BinOp::Div, 6),
            Tok::Percent => (BinOp::Rem, 6),
            _ => return None,
        })
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            let t = self.peek();
            if t.nl_before {
                break;
            }
            let Some((op, prec)) = Self::binop_info(&t.tok) else { break };
            if prec < min_prec {
                break;
            }
            let (line, col) = (t.line, t.col);
            self.next();
            let rhs = self.parse_binary(prec + 1)?;
            lhs = Expr { kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), line, col };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        let (line, col) = (self.peek().line, self.peek().col);
        if self.eat(&Tok::Minus) {
            let e = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Neg, Box::new(e)), line, col });
        }
        if self.eat(&Tok::Bang) {
            let e = self.parse_unary()?;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Not, Box::new(e)), line, col });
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
        loop {
            let t = self.peek().clone();
            match t.tok {
                Tok::LParen if !t.nl_before => {
                    let args = self.parse_args()?;
                    e = Expr { kind: ExprKind::Call { callee: Box::new(e), args }, line: t.line, col: t.col };
                }
                Tok::LBracket if !t.nl_before => {
                    self.next();
                    let idx = self.parse_expr()?;
                    self.expect(Tok::RBracket, "']'")?;
                    e = Expr { kind: ExprKind::Index(Box::new(e), Box::new(idx)), line: t.line, col: t.col };
                }
                Tok::Question if !t.nl_before => {
                    self.next();
                    e = Expr { kind: ExprKind::Try(Box::new(e)), line: t.line, col: t.col };
                }
                Tok::Dot => {
                    self.next();
                    let nt = self.next();
                    let name = match nt.tok {
                        Tok::Ident(s) => s,
                        Tok::Int(n) => n.to_string(),
                        Tok::Float(_) => {
                            return Err(FireflyError::new(
                                nt.line,
                                nt.col,
                                "nested tuple access like `t.0.1` is not supported; use `(t.0).1`",
                            ));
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
                        return matches!(self.toks.get(i + 1).map(|t| &t.tok), Some(Tok::Arrow));
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_lambda_body(&mut self) -> Result<LambdaBody> {
        if self.at(&Tok::LBrace) {
            Ok(LambdaBody::Block(self.parse_block()?))
        } else {
            Ok(LambdaBody::Expr(Box::new(self.parse_expr()?)))
        }
    }

    fn parse_if_expr(&mut self) -> Result<Expr> {
        let t = self.next();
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
            let body = if self.at(&Tok::LBrace) {
                self.parse_block()?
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
                    // optional `:.N` precision suffix
                    let mut text = src.as_str();
                    let mut digits = None;
                    if let Some(i) = text.rfind(":.") {
                        let d = &text[i + 2..];
                        if !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()) {
                            digits = d.parse::<i64>().ok();
                            text = &text[..i];
                        }
                    }
                    let file = line >> 20;
                    let toks = lex_at(text, file, line & 0xF_FFFF, col)?;
                    let mut sub = Parser::new(toks);
                    let e = sub.parse_expr()?;
                    if !sub.at(&Tok::Eof) {
                        return sub.err("unexpected tokens in string interpolation");
                    }
                    out.push(InterpPart::Expr(e, digits));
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
            Tok::Int(v) => {
                self.next();
                Ok(mk(ExprKind::Int(v)))
            }
            Tok::Float(v) => {
                self.next();
                Ok(mk(ExprKind::Float(v)))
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
            Tok::Ident(name) => {
                if matches!(self.peek_at(1), Tok::Arrow) {
                    // `x -> body`
                    self.next();
                    self.next();
                    let body = self.parse_lambda_body()?;
                    return Ok(mk(ExprKind::Lambda { params: vec![LParam { name, ty: None }], body }));
                }
                self.next();
                if self.at(&Tok::ColonColon) {
                    let mut path = vec![name];
                    while self.eat(&Tok::ColonColon) {
                        path.push(self.expect_ident_or_new("a name after '::'")?.0);
                    }
                    Ok(mk(ExprKind::Path(path)))
                } else {
                    Ok(mk(ExprKind::Ident(name)))
                }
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
                                let (n, _, _) = self.expect_ident("parameter name")?;
                                params.push(LParam { name: n, ty: None });
                            } else {
                                let ty = self.parse_type()?;
                                let (n, _, _) = self.expect_ident("parameter name")?;
                                params.push(LParam { name: n, ty: Some(ty) });
                            }
                            if !self.eat(&Tok::Comma) {
                                break;
                            }
                        }
                    }
                    self.expect(Tok::RParen, "')'")?;
                    self.expect(Tok::Arrow, "'->'")?;
                    let body = self.parse_lambda_body()?;
                    return Ok(mk(ExprKind::Lambda { params, body }));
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

pub fn describe(t: &Tok) -> String {
    match t {
        Tok::Int(v) => format!("number {v}"),
        Tok::Float(v) => format!("number {v}"),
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
        other => format!("{:?}", other).to_lowercase(),
    }
}
