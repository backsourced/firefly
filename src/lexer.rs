//! Lexer: source text -> tokens.

use crate::error::{FireflyError, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    // type keywords
    KwInt,
    KwFloat,
    KwBool,
    KwVar,
    KwVoid,
    // control keywords
    KwIf,
    KwElse,
    KwWhile,
    KwFor,
    KwIn,
    KwStep,
    KwReturn,
    KwBreak,
    KwContinue,
    KwTrue,
    KwFalse,
    KwNew,
    // punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Semi,
    DotDot,
    DotDotEq,
    // operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    Assign,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Bang,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    pub col: u32,
    /// True if a newline separates this token from the previous one.
    pub nl_before: bool,
}

pub fn lex(src: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut nl = false;
    let mut out: Vec<Token> = Vec::new();

    macro_rules! adv {
        () => {{
            let c = chars[i];
            i += 1;
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            c
        }};
    }

    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            adv!();
            nl = true;
            continue;
        }
        if c.is_whitespace() {
            adv!();
            continue;
        }
        // comments
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                adv!();
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let (sl, sc) = (line, col);
            adv!();
            adv!();
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    adv!();
                    adv!();
                    closed = true;
                    break;
                }
                if chars[i] == '\n' {
                    nl = true;
                }
                adv!();
            }
            if !closed {
                return Err(FireflyError::new(sl, sc, "unterminated block comment"));
            }
            continue;
        }

        let (tl, tc) = (line, col);
        let push = |out: &mut Vec<Token>, tok: Tok, nl: &mut bool| {
            out.push(Token { tok, line: tl, col: tc, nl_before: *nl });
            *nl = false;
        };

        // numbers
        if c.is_ascii_digit() {
            let mut s = String::new();
            let mut is_float = false;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                if chars[i] != '_' {
                    s.push(chars[i]);
                }
                adv!();
            }
            // fraction: '.' followed by a digit (so `0..n` stays a range)
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                is_float = true;
                s.push('.');
                adv!();
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    if chars[i] != '_' {
                        s.push(chars[i]);
                    }
                    adv!();
                }
            }
            // exponent
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    is_float = true;
                    while i < j {
                        s.push(chars[i]);
                        adv!();
                    }
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        s.push(chars[i]);
                        adv!();
                    }
                }
            }
            if is_float {
                let v: f64 = s
                    .parse()
                    .map_err(|_| FireflyError::new(tl, tc, format!("bad float literal '{s}'")))?;
                push(&mut out, Tok::Float(v), &mut nl);
            } else {
                let v: i64 = s.parse().map_err(|_| {
                    FireflyError::new(tl, tc, format!("integer literal '{s}' is too large for int (64-bit)"))
                })?;
                push(&mut out, Tok::Int(v), &mut nl);
            }
            continue;
        }

        // identifiers / keywords
        if c.is_alphabetic() || c == '_' {
            let mut s = String::new();
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                s.push(chars[i]);
                adv!();
            }
            let tok = match s.as_str() {
                "int" => Tok::KwInt,
                "float" => Tok::KwFloat,
                "bool" => Tok::KwBool,
                "var" => Tok::KwVar,
                "void" => Tok::KwVoid,
                "if" => Tok::KwIf,
                "else" => Tok::KwElse,
                "while" => Tok::KwWhile,
                "for" => Tok::KwFor,
                "in" => Tok::KwIn,
                "step" => Tok::KwStep,
                "return" => Tok::KwReturn,
                "break" => Tok::KwBreak,
                "continue" => Tok::KwContinue,
                "true" => Tok::KwTrue,
                "false" => Tok::KwFalse,
                "new" => Tok::KwNew,
                _ => Tok::Ident(s),
            };
            push(&mut out, tok, &mut nl);
            continue;
        }

        // strings
        if c == '"' {
            adv!();
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch == '"' {
                    adv!();
                    closed = true;
                    break;
                }
                if ch == '\n' {
                    break;
                }
                if ch == '\\' {
                    adv!();
                    if i >= chars.len() {
                        break;
                    }
                    let e = adv!();
                    match e {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        '0' => s.push('\0'),
                        other => {
                            return Err(FireflyError::new(
                                line,
                                col - 1,
                                format!("unknown escape '\\{other}'"),
                            ));
                        }
                    }
                    continue;
                }
                s.push(adv!());
            }
            if !closed {
                return Err(FireflyError::new(tl, tc, "unterminated string literal"));
            }
            push(&mut out, Tok::Str(s), &mut nl);
            continue;
        }

        // operators & punctuation
        let next = if i + 1 < chars.len() { chars[i + 1] } else { '\0' };
        let next2 = if i + 2 < chars.len() { chars[i + 2] } else { '\0' };
        let (tok, len) = match (c, next, next2) {
            ('.', '.', '=') => (Tok::DotDotEq, 3),
            ('.', '.', _) => (Tok::DotDot, 2),
            ('*', '*', _) => (Tok::StarStar, 2),
            ('+', '=', _) => (Tok::PlusEq, 2),
            ('-', '=', _) => (Tok::MinusEq, 2),
            ('*', '=', _) => (Tok::StarEq, 2),
            ('/', '=', _) => (Tok::SlashEq, 2),
            ('%', '=', _) => (Tok::PercentEq, 2),
            ('=', '=', _) => (Tok::EqEq, 2),
            ('!', '=', _) => (Tok::NotEq, 2),
            ('<', '=', _) => (Tok::Le, 2),
            ('>', '=', _) => (Tok::Ge, 2),
            ('&', '&', _) => (Tok::AndAnd, 2),
            ('|', '|', _) => (Tok::OrOr, 2),
            ('(', _, _) => (Tok::LParen, 1),
            (')', _, _) => (Tok::RParen, 1),
            ('{', _, _) => (Tok::LBrace, 1),
            ('}', _, _) => (Tok::RBrace, 1),
            ('[', _, _) => (Tok::LBracket, 1),
            (']', _, _) => (Tok::RBracket, 1),
            (',', _, _) => (Tok::Comma, 1),
            (';', _, _) => (Tok::Semi, 1),
            ('+', _, _) => (Tok::Plus, 1),
            ('-', _, _) => (Tok::Minus, 1),
            ('*', _, _) => (Tok::Star, 1),
            ('/', _, _) => (Tok::Slash, 1),
            ('%', _, _) => (Tok::Percent, 1),
            ('=', _, _) => (Tok::Assign, 1),
            ('<', _, _) => (Tok::Lt, 1),
            ('>', _, _) => (Tok::Gt, 1),
            ('!', _, _) => (Tok::Bang, 1),
            _ => {
                return Err(FireflyError::new(tl, tc, format!("unexpected character '{c}'")));
            }
        };
        for _ in 0..len {
            adv!();
        }
        push(&mut out, tok, &mut nl);
    }
    out.push(Token { tok: Tok::Eof, line, col, nl_before: true });
    Ok(out)
}
