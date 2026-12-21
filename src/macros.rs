//! Token-level macros.
//!
//!     macro square(x) => x * x                 // expression macro (wrapped in parentheses)
//!     macro swap(a, b) { var t = a; a = b; b = t }   // statement macro (inserted as written)
//!
//! A macro call `name(args)` is replaced by the body with each parameter replaced by the
//! argument's tokens. Macros are not hygienic and are visible only in the file that defines them.

use crate::error::{FireflyError, Result};
use crate::lexer::{Tok, Token};
use std::collections::HashMap;

struct Macro {
    params: Vec<String>,
    body: Vec<Token>,
    is_expr: bool,
}

fn depth_delta(t: &Tok) -> i32 {
    match t {
        Tok::LParen | Tok::LBrace | Tok::LBracket => 1,
        Tok::RParen | Tok::RBrace | Tok::RBracket => -1,
        _ => 0,
    }
}

/// Collect definitions (removing them) and expand every call.
pub fn expand(toks: Vec<Token>) -> Result<Vec<Token>> {
    let mut macros: HashMap<String, Macro> = HashMap::new();
    let mut rest: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let is_def = matches!(&toks[i].tok, Tok::Ident(w) if w == "macro")
            && matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::Ident(_)))
            && matches!(toks.get(i + 2).map(|t| &t.tok), Some(Tok::LParen))
            && (i == 0 || toks[i].nl_before);
        if !is_def {
            rest.push(toks[i].clone());
            i += 1;
            continue;
        }
        let (dl, dc) = (toks[i].line, toks[i].col);
        let Tok::Ident(name) = toks[i + 1].tok.clone() else { unreachable!() };
        i += 3;
        let mut params = Vec::new();
        loop {
            match toks.get(i).map(|t| t.tok.clone()) {
                Some(Tok::Ident(p)) => {
                    params.push(p);
                    i += 1;
                }
                Some(Tok::Comma) => i += 1,
                Some(Tok::RParen) => {
                    i += 1;
                    break;
                }
                _ => return Err(FireflyError::new(dl, dc, format!("bad parameter list in macro '{name}'"))),
            }
        }
        let mut body = Vec::new();
        let is_expr;
        match toks.get(i).map(|t| &t.tok) {
            Some(Tok::FatArrow) => {
                is_expr = true;
                i += 1;
                let mut depth = 0;
                while i < toks.len() {
                    if depth == 0 && !body.is_empty() && toks[i].nl_before {
                        break;
                    }
                    depth += depth_delta(&toks[i].tok);
                    body.push(toks[i].clone());
                    i += 1;
                }
            }
            Some(Tok::LBrace) => {
                is_expr = false;
                i += 1;
                let mut depth = 1;
                while i < toks.len() {
                    depth += depth_delta(&toks[i].tok);
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                    body.push(toks[i].clone());
                    i += 1;
                }
                if depth != 0 {
                    return Err(FireflyError::new(dl, dc, format!("macro '{name}' is missing its closing '}}'")));
                }
            }
            _ => return Err(FireflyError::new(dl, dc, format!("macro '{name}' needs `=> expression` or a `{{ block }}`"))),
        }
        if body.is_empty() {
            return Err(FireflyError::new(dl, dc, format!("macro '{name}' has an empty body")));
        }
        macros.insert(name, Macro { params, body, is_expr });
    }
    if macros.is_empty() {
        return Ok(rest);
    }
    expand_calls(rest, &macros, 0)
}

fn expand_calls(toks: Vec<Token>, macros: &HashMap<String, Macro>, depth: u32) -> Result<Vec<Token>> {
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let call = match &toks[i].tok {
            Tok::Ident(n) if macros.contains_key(n) && matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::LParen)) => Some(n.clone()),
            _ => None,
        };
        let Some(name) = call else {
            out.push(toks[i].clone());
            i += 1;
            continue;
        };
        let at = toks[i].clone();
        if depth > 64 {
            return Err(FireflyError::new(at.line, at.col, format!("macro '{name}' expands recursively without end")));
        }
        let m = &macros[&name];
        // collect arguments
        i += 2;
        let mut args: Vec<Vec<Token>> = vec![vec![]];
        let mut d = 0;
        loop {
            let Some(t) = toks.get(i) else {
                return Err(FireflyError::new(at.line, at.col, format!("unterminated call of macro '{name}'")));
            };
            i += 1;
            match &t.tok {
                Tok::RParen if d == 0 => break,
                Tok::Comma if d == 0 => args.push(vec![]),
                other => {
                    d += depth_delta(other);
                    args.last_mut().unwrap().push(t.clone());
                }
            }
        }
        if m.params.is_empty() && args.len() == 1 && args[0].is_empty() {
            args.clear();
        }
        if args.len() != m.params.len() {
            return Err(FireflyError::new(
                at.line,
                at.col,
                format!("macro '{name}' takes {} argument(s), but {} were given", m.params.len(), args.len()),
            ));
        }
        let mut exp: Vec<Token> = Vec::new();
        let place = |mut t: Token, first: bool| {
            t.line = at.line;
            t.col = at.col;
            if first {
                t.nl_before = at.nl_before;
            } else {
                t.nl_before = t.nl_before && false;
            }
            t
        };
        if m.is_expr {
            exp.push(place(Token { tok: Tok::LParen, line: 0, col: 0, nl_before: false }, true));
        }
        for bt in &m.body {
            match &bt.tok {
                Tok::Ident(p) if m.params.contains(p) => {
                    let k = m.params.iter().position(|x| x == p).unwrap();
                    // multi-token arguments of expression macros are parenthesised to keep precedence
                    let wrap = m.is_expr && args[k].len() > 1;
                    if wrap {
                        exp.push(place(Token { tok: Tok::LParen, line: 0, col: 0, nl_before: false }, false));
                    }
                    for a in &args[k] {
                        let mut a = a.clone();
                        a.nl_before = false;
                        exp.push(a);
                    }
                    if wrap {
                        exp.push(place(Token { tok: Tok::RParen, line: 0, col: 0, nl_before: false }, false));
                    }
                }
                _ => {
                    // statements of a block macro keep their own line breaks
                    let mut t = bt.clone();
                    t.line = at.line;
                    t.col = at.col;
                    exp.push(t);
                }
            }
        }
        if m.is_expr {
            exp.push(place(Token { tok: Tok::RParen, line: 0, col: 0, nl_before: false }, false));
        }
        // expand macros inside the expansion (and inside the arguments it carries)
        let exp = expand_calls(exp, macros, depth + 1)?;
        out.extend(exp);
    }
    Ok(out)
}
