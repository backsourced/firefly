//! Lexer: source text -> tokens.
//!
//! Line numbers carry the source-file id in their high bits:
//! `line = (file << 20) | line_in_file`.

use crate::error::{FireflyError, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum InterpTok {
    Lit(String),
    Expr { src: String, line: u32, col: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Char(i64),
    Float(f64),
    Str(String),
    Interp(Vec<InterpTok>),
    Ident(String),
    // type keywords
    KwInt,
    KwFloat,
    KwBool,
    KwVar,
    KwVoid,
    // other keywords
    KwIf,
    KwElse,
    KwWhile,
    KwFor,
    KwIn,
    KwReturn,
    KwBreak,
    KwContinue,
    KwTrue,
    KwFalse,
    KwNew,
    KwStruct,
    KwEnum,
    KwImpl,
    KwTrait,
    KwFn,
    KwMatch,
    KwConst,
    KwImport,
    // punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Colon,
    ColonColon,
    At,
    Dot,
    DotDot,
    DotDotEq,
    Question,
    Arrow,
    FatArrow,
    // operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    Assign,
    PlusWrap,
    MinusWrap,
    StarWrap,
    PlusWrapEq,
    MinusWrapEq,
    StarWrapEq,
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
    Amp,
    Pipe,
    Caret,
    Tilde,
    Shl,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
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

/// The rest of `\u{1f600}` after the `u`: the character, and how many characters to skip.
fn code_escape(rest: &[char]) -> std::result::Result<(char, usize), String> {
    let end = rest.iter().take(8).position(|&c| c == '}').filter(|_| rest.first() == Some(&'{'));
    let digits: Option<String> = end.map(|e| rest[1..e].iter().collect());
    let c = digits.as_ref().and_then(|d| u32::from_str_radix(d, 16).ok()).and_then(char::from_u32);
    match (c, end) {
        (Some(c), Some(e)) => Ok((c, e + 1)),
        _ => Err("write a character by its number as `\\u{e9}` (hexadecimal, up to 10ffff)".into()),
    }
}

pub fn lex(src: &str, file: u32) -> Result<Vec<Token>> {
    lex_at(src, file, 1, 1)
}

/// Lex `src`, reporting positions as if it started at (`line0`, `col0`).
pub fn lex_at(src: &str, file: u32, line0: u32, col0: u32) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut line = line0;
    let mut col = col0;
    let mut nl = false;
    let mut out: Vec<Token> = Vec::new();
    let fbits = file << 20;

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
                return Err(FireflyError::new(fbits | sl, sc, "unterminated block comment"));
            }
            continue;
        }

        let (tl, tc) = (line, col);
        let tline = fbits | tl;
        let push = |out: &mut Vec<Token>, tok: Tok, nl: &mut bool| {
            out.push(Token { tok, line: tline, col: tc, nl_before: *nl });
            *nl = false;
        };

        // 0x / 0b / 0o integer literals
        if c == '0' && i + 2 < chars.len() && matches!(chars[i + 1], 'x' | 'X' | 'b' | 'B' | 'o' | 'O') && chars[i + 2].is_digit(16) {
            let radix = match chars[i + 1] {
                'x' | 'X' => 16,
                'b' | 'B' => 2,
                _ => 8,
            };
            adv!();
            adv!();
            let mut digits = String::new();
            while i < chars.len() && (chars[i].is_digit(radix) || chars[i] == '_') {
                if chars[i] != '_' {
                    digits.push(chars[i]);
                }
                adv!();
            }
            match u64::from_str_radix(&digits, radix) {
                Ok(v) => push(&mut out, Tok::Int(v as i64), &mut nl),
                Err(_) => return Err(FireflyError::new(tline, tc, "integer literal is too large")),
            }
            continue;
        }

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
                let v: f64 = s.parse().map_err(|_| FireflyError::new(tline, tc, format!("bad float literal '{s}'")))?;
                push(&mut out, Tok::Float(v), &mut nl);
            } else {
                // the least int has no positive counterpart
                let least = s == "9223372036854775808" && matches!(out.last().map(|t: &Token| &t.tok), Some(Tok::Minus));
                let v: i64 = if least { Ok(i64::MIN) } else { s.parse::<i64>() }.map_err(|_| {
                    FireflyError::new(tline, tc, format!("integer literal '{s}' is too large for int (64-bit)"))
                })?;
                push(&mut out, Tok::Int(v), &mut nl);
            }
            continue;
        }

        // raw strings: r"C:\path\{x}" (no escapes, no interpolation); r#"may contain "quotes"
        // and newlines"#
        if c == 'r' && i + 1 < chars.len() && (chars[i + 1] == '"' || (chars[i + 1] == '#' && i + 2 < chars.len() && chars[i + 2] == '"')) {
            let hashed = chars[i + 1] == '#';
            adv!();
            if hashed {
                adv!();
            }
            adv!(); // the opening quote
            let mut cur = String::new();
            let mut closed = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch == '"' && (!hashed || (i + 1 < chars.len() && chars[i + 1] == '#')) {
                    adv!();
                    if hashed {
                        adv!();
                    }
                    closed = true;
                    break;
                }
                if ch == '\n' && !hashed {
                    break;
                }
                cur.push(ch);
                adv!();
            }
            if !closed {
                return Err(FireflyError::new(tline, tc, if hashed { "unterminated raw string: it ends with \"#" } else { "unterminated raw string (use r#\"...\"# for one spanning lines)" }));
            }
            push(&mut out, Tok::Str(cur), &mut nl);
            continue;
        }

        // identifiers / keywords (`$line`, `$file`: macro built-ins, see macros.rs)
        if c.is_alphabetic() || c == '_' || (c == '$' && i + 1 < chars.len() && chars[i + 1].is_alphabetic()) {
            let mut s = String::new();
            if c == '$' {
                s.push('$');
                adv!();
            }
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
                "return" => Tok::KwReturn,
                "break" => Tok::KwBreak,
                "continue" => Tok::KwContinue,
                "true" => Tok::KwTrue,
                "false" => Tok::KwFalse,
                "new" => Tok::KwNew,
                "struct" => Tok::KwStruct,
                "enum" => Tok::KwEnum,
                "impl" => Tok::KwImpl,
                "trait" => Tok::KwTrait,
                "fn" => Tok::KwFn,
                "match" => Tok::KwMatch,
                "const" => Tok::KwConst,
                "import" => Tok::KwImport,
                _ => Tok::Ident(s),
            };
            push(&mut out, tok, &mut nl);
            continue;
        }

        // char literals
        if c == '\'' {
            let (el, ec) = (line, col);
            adv!();
            if i >= chars.len() {
                return Err(FireflyError::new(fbits | el, ec, "unterminated char literal"));
            }
            let mut ch = adv!();
            if ch == '\\' {
                if i >= chars.len() {
                    return Err(FireflyError::new(fbits | el, ec, "unterminated char literal"));
                }
                let e = adv!();
                ch = match e {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '\\' => '\\',
                    '\'' => '\'',
                    '"' => '"',
                    '0' => '\0',
                    'u' => {
                        let (c, n) = code_escape(&chars[i..]).map_err(|m| FireflyError::new(fbits | el, ec, m))?;
                        for _ in 0..n {
                            adv!();
                        }
                        c
                    }
                    other => return Err(FireflyError::new(fbits | el, ec, format!("unknown escape '\\{other}'"))),
                };
            }
            if i >= chars.len() || chars[i] != '\'' {
                return Err(FireflyError::new(fbits | el, ec, "a char literal holds exactly one character, like 'a'; text stands in double quotes"));
            }
            adv!();
            push(&mut out, Tok::Char(ch as i64), &mut nl);
            continue;
        }

        // strings (with {expr} interpolation)
        if c == '"' {
            adv!();
            let mut cur = String::new();
            let mut parts: Vec<InterpTok> = Vec::new();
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
                    let (el, ec) = (line, col);
                    let e = adv!();
                    match e {
                        'n' => cur.push('\n'),
                        't' => cur.push('\t'),
                        'r' => cur.push('\r'),
                        '\\' => cur.push('\\'),
                        '"' => cur.push('"'),
                        '0' => cur.push('\0'),
                        '{' => cur.push('{'),
                        '}' => cur.push('}'),
                        'u' => {
                            let (c, n) = code_escape(&chars[i..]).map_err(|m| FireflyError::new(fbits | el, ec - 1, m))?;
                            for _ in 0..n {
                                adv!();
                            }
                            cur.push(c);
                        }
                        other => {
                            return Err(FireflyError::new(fbits | el, ec - 1, format!("unknown escape '\\{other}'")));
                        }
                    }
                    continue;
                }
                if ch == '{' {
                    adv!();
                    let (el, ec) = (line, col);
                    let mut depth = 1;
                    let mut src = String::new();
                    let mut ok = false;
                    while i < chars.len() {
                        let c2 = chars[i];
                        if c2 == '\n' {
                            break;
                        }
                        if c2 == '"' {
                            // nested string literal inside the expression
                            src.push(adv!());
                            while i < chars.len() && chars[i] != '"' && chars[i] != '\n' {
                                if chars[i] == '\\' && i + 1 < chars.len() {
                                    src.push(adv!());
                                }
                                src.push(adv!());
                            }
                            if i < chars.len() && chars[i] == '"' {
                                src.push(adv!());
                            }
                            continue;
                        }
                        if c2 == '{' {
                            depth += 1;
                        }
                        if c2 == '}' {
                            depth -= 1;
                            if depth == 0 {
                                adv!();
                                ok = true;
                                break;
                            }
                        }
                        src.push(adv!());
                    }
                    if !ok {
                        return Err(FireflyError::new(fbits | el, ec, "unterminated `{` in string interpolation"));
                    }
                    if src.trim().is_empty() {
                        return Err(FireflyError::new(fbits | el, ec, "empty `{}` in string; write `\\{` for a literal brace"));
                    }
                    if !cur.is_empty() {
                        parts.push(InterpTok::Lit(std::mem::take(&mut cur)));
                    }
                    parts.push(InterpTok::Expr { src, line: fbits | el, col: ec });
                    continue;
                }
                cur.push(adv!());
            }
            if !closed {
                return Err(FireflyError::new(tline, tc, "unterminated string literal"));
            }
            if parts.is_empty() {
                push(&mut out, Tok::Str(cur), &mut nl);
            } else {
                if !cur.is_empty() {
                    parts.push(InterpTok::Lit(cur));
                }
                push(&mut out, Tok::Interp(parts), &mut nl);
            }
            continue;
        }

        // operators & punctuation
        let next = if i + 1 < chars.len() { chars[i + 1] } else { '\0' };
        let next2 = if i + 2 < chars.len() { chars[i + 2] } else { '\0' };
        let (tok, len) = match (c, next, next2) {
            ('.', '.', '=') => (Tok::DotDotEq, 3),
            ('.', '.', _) => (Tok::DotDot, 2),
            ('*', '*', _) => (Tok::StarStar, 2),
            ('+', '%', '=') => (Tok::PlusWrapEq, 3),
            ('-', '%', '=') => (Tok::MinusWrapEq, 3),
            ('*', '%', '=') => (Tok::StarWrapEq, 3),
            ('+', '%', _) => (Tok::PlusWrap, 2),
            ('-', '%', _) => (Tok::MinusWrap, 2),
            ('*', '%', _) => (Tok::StarWrap, 2),
            ('+', '=', _) => (Tok::PlusEq, 2),
            ('-', '=', _) => (Tok::MinusEq, 2),
            ('-', '>', _) => (Tok::Arrow, 2),
            ('*', '=', _) => (Tok::StarEq, 2),
            ('/', '=', _) => (Tok::SlashEq, 2),
            ('%', '=', _) => (Tok::PercentEq, 2),
            ('=', '=', _) => (Tok::EqEq, 2),
            ('=', '>', _) => (Tok::FatArrow, 2),
            ('!', '=', _) => (Tok::NotEq, 2),
            ('<', '=', _) => (Tok::Le, 2),
            ('>', '=', _) => (Tok::Ge, 2),
            ('&', '&', _) => (Tok::AndAnd, 2),
            ('|', '|', _) => (Tok::OrOr, 2),
            ('<', '<', '=') => (Tok::ShlEq, 3),
            ('<', '<', _) => (Tok::Shl, 2),
            ('&', '=', _) => (Tok::AmpEq, 2),
            ('|', '=', _) => (Tok::PipeEq, 2),
            ('^', '=', _) => (Tok::CaretEq, 2),
            (':', ':', _) => (Tok::ColonColon, 2),
            ('(', _, _) => (Tok::LParen, 1),
            (')', _, _) => (Tok::RParen, 1),
            ('{', _, _) => (Tok::LBrace, 1),
            ('}', _, _) => (Tok::RBrace, 1),
            ('[', _, _) => (Tok::LBracket, 1),
            (']', _, _) => (Tok::RBracket, 1),
            (',', _, _) => (Tok::Comma, 1),
            (';', _, _) => (Tok::Semi, 1),
            (':', _, _) => (Tok::Colon, 1),
            ('.', _, _) => (Tok::Dot, 1),
            ('?', _, _) => (Tok::Question, 1),
            ('+', _, _) => (Tok::Plus, 1),
            ('-', _, _) => (Tok::Minus, 1),
            ('*', _, _) => (Tok::Star, 1),
            ('/', _, _) => (Tok::Slash, 1),
            ('%', _, _) => (Tok::Percent, 1),
            ('=', _, _) => (Tok::Assign, 1),
            ('<', _, _) => (Tok::Lt, 1),
            ('>', _, _) => (Tok::Gt, 1),
            ('!', _, _) => (Tok::Bang, 1),
            ('&', _, _) => (Tok::Amp, 1),
            ('|', _, _) => (Tok::Pipe, 1),
            ('^', _, _) => (Tok::Caret, 1),
            ('~', _, _) => (Tok::Tilde, 1),
            ('@', _, _) => (Tok::At, 1),
            _ => {
                return Err(FireflyError::new(tline, tc, format!("unexpected character '{c}'")));
            }
        };
        for _ in 0..len {
            adv!();
        }
        push(&mut out, tok, &mut nl);
    }
    out.push(Token { tok: Tok::Eof, line: fbits | line, col, nl_before: true });
    Ok(out)
}
