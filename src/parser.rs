//! Parser: tokens -> AST.
//!
//! Notable syntax choices (Java-flavoured, boilerplate stripped):
//!  * no class / main wrapper: top-level statements are the program
//!  * semicolons are optional; a binary operator, `(` or `[` that starts a
//!    new line ends the previous statement
//!  * conditions need no parentheses: `if x < 3 { ... }`
//!  * range loops: `for i in 0..n { }`, `0..=n`, `step 2`
//!  * `**` is power

use crate::ast::*;
use crate::error::{FireflyError, Result};
use crate::lexer::{Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
}

fn is_type_kw(t: &Tok) -> bool {
    matches!(t, Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::KwVar | Tok::KwVoid)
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

    // ---------------------------------------------------------------- program

    pub fn parse_program(&mut self) -> Result<Program> {
        let mut funcs = Vec::new();
        let mut main = Vec::new();
        while !self.at(&Tok::Eof) {
            if is_type_kw(&self.peek().tok)
                && !matches!(self.peek().tok, Tok::KwVar)
                && self.is_func_header()
            {
                funcs.push(self.parse_func()?);
            } else {
                main.push(self.parse_stmt()?);
            }
        }
        Ok(Program { funcs, main })
    }

    /// `type [ [] ] name (` ?
    fn is_func_header(&self) -> bool {
        let mut n = 1;
        if matches!(self.peek_at(n), Tok::LBracket) && matches!(self.peek_at(n + 1), Tok::RBracket) {
            n += 2;
        }
        matches!(self.peek_at(n), Tok::Ident(_)) && matches!(self.peek_at(n + 1), Tok::LParen)
    }

    fn parse_type(&mut self) -> Result<TypeName> {
        let t = self.next();
        let base = match t.tok {
            Tok::KwInt => TypeName::Int,
            Tok::KwFloat => TypeName::Float,
            Tok::KwBool => TypeName::Bool,
            Tok::KwVoid => TypeName::Void,
            Tok::KwVar => TypeName::Infer,
            other => {
                return Err(FireflyError::new(
                    t.line,
                    t.col,
                    format!("expected a type, found {}", describe(&other)),
                ));
            }
        };
        if self.at(&Tok::LBracket) && matches!(self.peek_at(1), Tok::RBracket) {
            let (l, c) = (self.peek().line, self.peek().col);
            self.next();
            self.next();
            return match base {
                TypeName::Int => Ok(TypeName::IntArr),
                TypeName::Float => Ok(TypeName::FloatArr),
                _ => Err(FireflyError::new(l, c, "only int[] and float[] arrays exist so far")),
            };
        }
        Ok(base)
    }

    fn parse_func(&mut self) -> Result<Func> {
        let ret = self.parse_type()?;
        let (name, line, col) = self.expect_ident("function name")?;
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        if !self.at(&Tok::RParen) {
            loop {
                if !is_type_kw(&self.peek().tok) || matches!(self.peek().tok, Tok::KwVar | Tok::KwVoid) {
                    return self.err("expected a parameter type (int, float, bool, int[], float[])");
                }
                let ty = self.parse_type()?;
                let (pname, pl, pc) = self.expect_ident("parameter name")?;
                params.push(Param { ty, name: pname, line: pl, col: pc });
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen, "')'")?;
        let body = self.parse_block()?;
        Ok(Func { name, params, ret, body, line, col })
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

    fn parse_stmt(&mut self) -> Result<Stmt> {
        let (line, col) = (self.peek().line, self.peek().col);
        let mk = |kind| Stmt { kind, line, col };
        let tok = self.peek().tok.clone();
        match tok {
            Tok::Semi => {
                self.next();
                // empty statement: represent as an empty block via If-less no-op
                Ok(mk(StmtKind::Expr(Expr { kind: ExprKind::Bool(true), line, col })))
            }
            Tok::KwIf => self.parse_if(),
            Tok::KwWhile => {
                self.next();
                let cond = self.parse_expr()?;
                let body = self.parse_block()?;
                Ok(mk(StmtKind::While { cond, body }))
            }
            Tok::KwFor => {
                self.next();
                let (var, _, _) = self.expect_ident("loop variable")?;
                self.expect(Tok::KwIn, "'in'")?;
                let start = self.parse_expr()?;
                let inclusive = if self.eat(&Tok::DotDotEq) {
                    true
                } else {
                    self.expect(Tok::DotDot, "'..' or '..='")?;
                    false
                };
                let end = self.parse_expr()?;
                let mut step = 1i64;
                if self.eat(&Tok::KwStep) {
                    let neg = self.eat(&Tok::Minus);
                    let t = self.next();
                    match t.tok {
                        Tok::Int(v) if v != 0 => step = if neg { -v } else { v },
                        _ => {
                            return Err(FireflyError::new(
                                t.line,
                                t.col,
                                "step must be a non-zero integer literal",
                            ));
                        }
                    }
                }
                let body = self.parse_block()?;
                Ok(mk(StmtKind::For { var, start, end, inclusive, step, body }))
            }
            Tok::KwReturn => {
                self.next();
                // `return` followed by a new line / `}` / `;` returns nothing
                let value = if self.at(&Tok::RBrace)
                    || self.at(&Tok::Semi)
                    || self.at(&Tok::Eof)
                    || self.peek().nl_before
                {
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
            ref t if is_type_kw(t) && self.looks_like_decl() => {
                if !matches!(t, Tok::KwVar) && self.is_func_header() {
                    return self.err("functions can only be defined at the top level");
                }
                let ty = self.parse_type()?;
                if ty == TypeName::Void {
                    return self.err("variables cannot be void");
                }
                let (name, _, _) = self.expect_ident("variable name")?;
                let init = if self.eat(&Tok::Assign) { Some(self.parse_expr()?) } else { None };
                self.end_stmt();
                Ok(mk(StmtKind::Decl { ty, name, init }))
            }
            Tok::LBrace => self.err("bare blocks are not supported; use if/while/for"),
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
                    if !matches!(e.kind, ExprKind::Ident(_) | ExprKind::Index(..)) {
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
        }
    }

    /// After a type keyword: is this a declaration (`int x`, `int[] a`) rather
    /// than an expression like `int(x)`?
    fn looks_like_decl(&self) -> bool {
        match self.peek_at(1) {
            Tok::Ident(_) => true,
            Tok::LBracket => matches!(self.peek_at(2), Tok::RBracket),
            _ => false,
        }
    }

    fn parse_if(&mut self) -> Result<Stmt> {
        let (line, col) = (self.peek().line, self.peek().col);
        self.expect(Tok::KwIf, "'if'")?;
        let cond = self.parse_expr()?;
        let then_body = self.parse_block()?;
        let mut else_body = Vec::new();
        if self.eat(&Tok::KwElse) {
            if self.at(&Tok::KwIf) {
                else_body.push(self.parse_if()?);
            } else {
                else_body = self.parse_block()?;
            }
        }
        Ok(Stmt { kind: StmtKind::If { cond, then_body, else_body }, line, col })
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
            // an operator that starts a new line begins a new statement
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
            if self.peek().nl_before {
                break;
            }
            if self.at(&Tok::LBracket) {
                let (line, col) = (self.peek().line, self.peek().col);
                self.next();
                let idx = self.parse_expr()?;
                self.expect(Tok::RBracket, "']'")?;
                e = Expr { kind: ExprKind::Index(Box::new(e), Box::new(idx)), line, col };
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn parse_args(&mut self) -> Result<Vec<Expr>> {
        self.expect(Tok::LParen, "'('")?;
        let mut args = Vec::new();
        if !self.at(&Tok::RParen) {
            loop {
                args.push(self.parse_expr()?);
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
        }
        self.expect(Tok::RParen, "')'")?;
        Ok(args)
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
            Tok::KwTrue => {
                self.next();
                Ok(mk(ExprKind::Bool(true)))
            }
            Tok::KwFalse => {
                self.next();
                Ok(mk(ExprKind::Bool(false)))
            }
            Tok::Ident(name) => {
                self.next();
                if self.at(&Tok::LParen) && !self.peek().nl_before {
                    let args = self.parse_args()?;
                    Ok(mk(ExprKind::Call(name, args)))
                } else {
                    Ok(mk(ExprKind::Ident(name)))
                }
            }
            // conversions: int(x), float(x)
            Tok::KwInt | Tok::KwFloat if matches!(self.peek_at(1), Tok::LParen) => {
                self.next();
                let name = if t.tok == Tok::KwInt { "int" } else { "float" };
                let args = self.parse_args()?;
                Ok(mk(ExprKind::Call(name.to_string(), args)))
            }
            Tok::KwNew => {
                self.next();
                let elem = match self.next().tok {
                    Tok::KwInt => TypeName::Int,
                    Tok::KwFloat => TypeName::Float,
                    _ => {
                        return Err(FireflyError::new(line, col, "expected `new int[n]` or `new float[n]`"));
                    }
                };
                self.expect(Tok::LBracket, "'['")?;
                let len = self.parse_expr()?;
                self.expect(Tok::RBracket, "']'")?;
                Ok(mk(ExprKind::New(elem, Box::new(len))))
            }
            Tok::LParen => {
                self.next();
                let e = self.parse_expr()?;
                self.expect(Tok::RParen, "')'")?;
                Ok(e)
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
        Tok::Str(_) => "a string".into(),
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
        other => format!("{:?}", other).to_lowercase(),
    }
}
