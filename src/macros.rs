//! Token-level macros.
//!
//!     macro square(x) => x * x                 // expression macro (wrapped in parentheses)
//!     macro swap(a, b) { var t = a; a = b; b = t }   // statement macro (inserted as written)
//!
//! A macro call `name(args)` is replaced by the body with each parameter replaced by the
//! argument's tokens. Macros are visible only in the file that defines them.
//!
//! Hygiene: names *declared* inside a macro body (`var`/typed declarations, loop variables,
//! lambda parameters, pattern bindings, `catch` variables) are renamed per expansion
//! (`tmp` -> `tmp__m7`), so they can neither capture nor clash with the caller's names, and a
//! statement macro can be used twice in one scope. Parameters and every other (free) name keep
//! their meaning at the call site.
//!
//!     macro log(args...) { print("[{$file}:{$line}]", args) }   // variadic: `args` = all the rest
//!
//! `$line` / `$file` expand to the line number / file name of the call.

use crate::error::{FireflyError, Result};
use crate::lexer::{InterpTok, Tok, Token};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};

struct Macro {
    params: Vec<String>,
    body: Vec<Token>,
    is_expr: bool,
    /// the last parameter collects any number of arguments (`args...`)
    variadic: bool,
    /// names declared in the body (renamed per expansion)
    locals: HashSet<String>,
}

static EXPANSIONS: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static FILE_NAME: RefCell<String> = RefCell::new(String::new());
}

/// The file name `$file` expands to in the following `expand` calls.
pub fn set_file_name(name: &str) {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).to_string();
    FILE_NAME.with(|f| *f.borrow_mut() = base);
}

const NOT_BINDERS: &[&str] = &["throw", "await", "is", "as", "in", "step", "return", "go", "spawn", "let", "if", "true", "false", "null", "_"];

fn binder_like(n: &str) -> bool {
    n.chars().next().map_or(false, |c| c.is_lowercase() || c == '_') && !NOT_BINDERS.contains(&n) && !n.starts_with('$')
}

/// Names a macro body declares: `var x`, `T x = ..`, `for x in`, lambda parameters, pattern
/// bindings in match arms / `if let` / `while let`, and `catch` variables.
fn collect_binders(body: &[Token], params: &[String]) -> HashSet<String> {
    let mut out: HashSet<String> = HashSet::new();
    let tok = |i: usize| body.get(i).map(|t| &t.tok);
    let ident = |i: usize| match body.get(i).map(|t| &t.tok) {
        Some(Tok::Ident(n)) => Some(n.clone()),
        _ => None,
    };
    // identifiers in body[a..b] that look like pattern bindings
    let pattern_names = |a: usize, b: usize, out: &mut HashSet<String>| {
        for k in a..b {
            if let Some(n) = ident(k) {
                let after = tok(k + 1);
                let before = if k > 0 { tok(k - 1) } else { None };
                if binder_like(&n)
                    && !matches!(after, Some(Tok::LParen | Tok::ColonColon | Tok::Dot))
                    && !matches!(before, Some(Tok::Dot | Tok::ColonColon))
                {
                    out.insert(n);
                }
            }
        }
    };
    for i in 0..body.len() {
        match &body[i].tok {
            Tok::KwVar | Tok::KwConst => match tok(i + 1) {
                Some(Tok::Ident(n)) => {
                    out.insert(n.clone());
                }
                Some(Tok::LParen) => {
                    let end = matching(body, i + 1);
                    pattern_names(i + 2, end, &mut out);
                }
                _ => {}
            },
            Tok::KwFor => {
                let mut k = i + 1;
                while k < body.len() && !matches!(body[k].tok, Tok::KwIn) {
                    k += 1;
                }
                pattern_names(i + 1, k, &mut out);
            }
            Tok::Ident(w) if (w == "let" || w == "catch") => {
                // `if let PAT = e`, `catch (T e)`, `catch e`
                let mut k = i + 1;
                let mut depth = 0;
                while k < body.len() {
                    match &body[k].tok {
                        Tok::Assign | Tok::LBrace if depth == 0 => break,
                        t => depth += depth_delta(t),
                    }
                    if depth < 0 {
                        break;
                    }
                    k += 1;
                }
                if w == "catch" {
                    // only the last name is the variable (the first may be the class)
                    if let Some(j) = (i + 1..k).rev().find(|&j| ident(j).is_some()) {
                        out.insert(ident(j).unwrap());
                    }
                } else {
                    pattern_names(i + 1, k, &mut out);
                }
            }
            Tok::Ident(n) => {
                // a typed declaration `Type name = ...` / `Type name` at the start of a statement
                if let Some(next) = ident(i + 1) {
                    let start = i == 0
                        || body[i].nl_before
                        || matches!(tok(i - 1), Some(Tok::Semi | Tok::LBrace | Tok::RBrace));
                    let ends = match body.get(i + 2) {
                        None => true,
                        Some(t) => t.nl_before || matches!(t.tok, Tok::Assign | Tok::Semi | Tok::RBrace),
                    };
                    if start && ends && !body[i + 1].nl_before && !NOT_BINDERS.contains(&n.as_str()) && binder_like(&next) {
                        out.insert(next);
                    }
                }
                // `x -> body`
                if matches!(tok(i + 1), Some(Tok::Arrow)) && binder_like(n) && !matches!(i.checked_sub(1).and_then(tok), Some(Tok::RParen)) {
                    out.insert(n.clone());
                }
            }
            Tok::KwInt | Tok::KwFloat | Tok::KwBool | Tok::Gt | Tok::RBracket => {
                if let Some(next) = ident(i + 1) {
                    let ends = match body.get(i + 2) {
                        None => true,
                        Some(t) => t.nl_before || matches!(t.tok, Tok::Assign | Tok::Semi | Tok::RBrace),
                    };
                    let plain_ty = matches!(body[i].tok, Tok::KwInt | Tok::KwFloat | Tok::KwBool);
                    if ends && !body[i + 1].nl_before && binder_like(&next) && (plain_ty || matches!(tok(i + 2), Some(Tok::Assign))) {
                        out.insert(next);
                    }
                }
            }
            Tok::RParen => {
                // `(a, int b) -> body` / `(a) throws -> body`, but not the function type `fn(int) -> int`
                let arrow = matches!(tok(i + 1), Some(Tok::Arrow))
                    || (matches!(tok(i + 1), Some(Tok::Ident(w)) if w == "throws") && matches!(tok(i + 2), Some(Tok::Arrow)));
                if arrow {
                    if let Some(open) = opening(body, i) {
                        if !matches!(open.checked_sub(1).and_then(tok), Some(Tok::KwFn)) {
                            for k in open + 1..i {
                                if let Some(n) = ident(k) {
                                    if matches!(tok(k + 1), Some(Tok::Comma | Tok::RParen)) && binder_like(&n) {
                                        out.insert(n);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Tok::FatArrow => {
                // a match arm `PAT => ...`: back to the start of the arm
                let mut k = i;
                let mut depth = 0;
                while k > 0 {
                    let t = &body[k - 1];
                    match &t.tok {
                        Tok::LBrace | Tok::Comma if depth == 0 => break,
                        Tok::RParen | Tok::RBracket | Tok::RBrace => depth += 1,
                        Tok::LParen | Tok::LBracket | Tok::LBrace => depth -= 1,
                        _ => {}
                    }
                    k -= 1;
                    if depth == 0 && t.nl_before {
                        break;
                    }
                    if depth < 0 {
                        k += 1;
                        break;
                    }
                }
                // a guard `PAT if cond =>` binds nothing
                let end = (k..i).find(|&j| matches!(body[j].tok, Tok::KwIf)).unwrap_or(i);
                pattern_names(k, end, &mut out);
            }
            _ => {}
        }
    }
    for p in params {
        out.remove(p);
    }
    out
}

/// index of the bracket closing the one at `open`
fn matching(body: &[Token], open: usize) -> usize {
    let mut depth = 0;
    for (k, t) in body.iter().enumerate().skip(open) {
        depth += depth_delta(&t.tok);
        if depth == 0 {
            return k;
        }
    }
    body.len()
}

/// index of the bracket opening the one closed at `close`
fn opening(body: &[Token], close: usize) -> Option<usize> {
    let mut depth = 0;
    for k in (0..=close).rev() {
        depth += depth_delta(&body[k].tok);
        if depth == 0 {
            return Some(k);
        }
    }
    None
}

/// Rename identifiers inside the source text of an interpolation `{...}`.
fn rename_text(src: &str, map: &HashMap<String, String>) -> String {
    let cs: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut in_str = false;
    while i < cs.len() {
        let c = cs[i];
        if c == '"' {
            in_str = !in_str;
        }
        if !in_str && (c.is_alphabetic() || c == '_') && (i == 0 || !(cs[i - 1].is_alphanumeric() || cs[i - 1] == '_')) {
            let mut j = i;
            while j < cs.len() && (cs[j].is_alphanumeric() || cs[j] == '_') {
                j += 1;
            }
            let w: String = cs[i..j].iter().collect();
            let after_dot = cs[..i].iter().rev().find(|c| !c.is_whitespace()) == Some(&'.');
            match map.get(&w) {
                Some(r) if !after_dot => out.push_str(r),
                _ => out.push_str(&w),
            }
            i = j;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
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
    if !toks.iter().any(|t| matches!(&t.tok, Tok::Ident(w) if w == "macro")) {
        return Ok(toks);
    }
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
        let mut variadic = false;
        loop {
            match toks.get(i).map(|t| t.tok.clone()) {
                Some(Tok::Ident(p)) if !variadic => {
                    params.push(p);
                    i += 1;
                    if matches!(toks.get(i).map(|t| &t.tok), Some(Tok::DotDot)) && matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::Dot)) {
                        variadic = true;
                        i += 2;
                    }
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
                    if toks[i].tok == Tok::Eof {
                        let why = if body.is_empty() { "has an empty body" } else { "has an opening bracket that is never closed" };
                        return Err(FireflyError::new(dl, dc, format!("macro '{name}' {why}")));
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
        let locals = collect_binders(&body, &params);
        macros.insert(name, Macro { params, body, is_expr, variadic, locals });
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
        if out.len() > 2_000_000 {
            return Err(FireflyError::new(at.line, at.col, format!("macro '{name}' makes the program too large")));
        }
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
        if m.variadic && args.len() == 1 && args[0].is_empty() {
            args.clear();
        }
        if m.variadic && args.len() >= m.params.len() - 1 {
            // join the trailing arguments (with their commas) into the last parameter
            let fixed = m.params.len() - 1;
            let rest: Vec<Vec<Token>> = args.drain(fixed..).collect();
            let mut joined: Vec<Token> = Vec::new();
            for (k, a) in rest.into_iter().enumerate() {
                if k > 0 {
                    joined.push(Token { tok: Tok::Comma, line: at.line, col: at.col, nl_before: false });
                }
                joined.extend(a);
            }
            args.push(joined);
        } else if args.len() != m.params.len() {
            let want = if m.variadic { format!("at least {}", m.params.len() - 1) } else { m.params.len().to_string() };
            return Err(FireflyError::new(at.line, at.col, format!("macro '{name}' takes {want} argument(s), but {} were given", args.len())));
        }
        let n = EXPANSIONS.fetch_add(1, Ordering::Relaxed) + 1;
        let renames: HashMap<String, String> = m.locals.iter().map(|l| (l.clone(), format!("{l}__m{n}"))).collect();
        let file_name = FILE_NAME.with(|f| f.borrow().clone());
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
        let mut skip_comma = false;
        for (bi, bt) in m.body.iter().enumerate() {
            if std::mem::take(&mut skip_comma) && matches!(bt.tok, Tok::Comma) {
                continue;
            }
            let after_dot = bi > 0 && matches!(m.body[bi - 1].tok, Tok::Dot);
            match &bt.tok {
                Tok::Ident(p) if m.params.contains(p) && !after_dot => {
                    let k = m.params.iter().position(|x| x == p).unwrap();
                    let is_rest = m.variadic && k == m.params.len() - 1;
                    if is_rest && args[k].is_empty() {
                        // no variadic arguments: drop a comma before the (empty) list
                        if matches!(exp.last().map(|t| &t.tok), Some(Tok::Comma)) {
                            exp.pop();
                        } else if matches!(m.body.get(bi + 1).map(|t| &t.tok), Some(Tok::Comma)) {
                            skip_comma = true;
                        }
                        continue;
                    }
                    // multi-token arguments of expression macros are parenthesised to keep precedence
                    let wrap = m.is_expr && args[k].len() > 1 && !is_rest;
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
                Tok::Ident(l) if renames.contains_key(l) && !after_dot => {
                    let named_arg = matches!(m.body.get(bi + 1).map(|t| &t.tok), Some(Tok::Colon))
                        && bi > 0
                        && matches!(m.body[bi - 1].tok, Tok::LParen | Tok::Comma);
                    let mut t = bt.clone();
                    if !named_arg {
                        t.tok = Tok::Ident(renames[l].clone());
                    }
                    t.line = at.line;
                    t.col = at.col;
                    exp.push(t);
                }
                Tok::Ident(b) if b == "$line" || b == "$file" => {
                    let mut t = bt.clone();
                    t.tok = if b == "$line" { Tok::Int((at.line & 0xF_FFFF) as i64) } else { Tok::Str(file_name.clone()) };
                    t.line = at.line;
                    t.col = at.col;
                    exp.push(t);
                }
                Tok::Interp(parts) => {
                    let mut t = bt.clone();
                    let parts = parts
                        .iter()
                        .map(|p| match p {
                            InterpTok::Expr { src, .. } => {
                                let mut src = rename_text(src, &renames);
                                src = src.replace("$line", &(at.line & 0xF_FFFF).to_string());
                                src = src.replace("$file", &format!("{file_name:?}"));
                                InterpTok::Expr { src, line: at.line, col: at.col }
                            }
                            other => other.clone(),
                        })
                        .collect();
                    t.tok = Tok::Interp(parts);
                    t.line = at.line;
                    t.col = at.col;
                    exp.push(t);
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
