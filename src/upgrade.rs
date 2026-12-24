//! `firefly upgrade [files or folders]`: rewrites source written for older Firefly versions into
//! the current syntax. Works on tokens from the real lexer, so strings and comments are never
//! touched, and only the exact characters of a rewritten construct change (formatting and
//! comments are kept). Each rewrite is idempotent, so running it twice is harmless.
//!
//! Rewrites (0.6):
//! * `new Point(1, 2)` -> `Point(1, 2)` (constructor calls need no `new`)
//! * `struct P { ... }` -> `data class P { ... }`, `value struct` -> `value class`
//!   (`extern struct`, the C layout, stays)
//! * `impl P { ... }` blocks for a class defined in the same file move into the class body:
//!   `T f(self, int a)` -> `T f(int a)`, a method without `self` -> `static T f(...)`
//!
//! Rewrites (0.7, text is counted in characters):
//! * `"Content-Length: {body.len()}"` and `x["Content-Length"] = str(body.len())` ->
//!   `body.byte_len()`: that header counts bytes
//! * `load_int(addr_of(s), 0)`, the old way to read a string's length -> `s.byte_len()`

//!
//! Rewrites (1.0):
//! * `Color::Red`, `Duration::days(2)` -> `Color.Red`, `Duration.days(2)`
//! * `trait` -> `interface`, and `impl Speaker for Dog { ... }` -> `class Dog implements Speaker`
//! * calls of library functions: upgrade_calls.rs

use crate::lexer::{lex, Tok};
use std::path::{Path, PathBuf};

/// One edit: replace the characters [start, end) of a line (0-based char columns).
struct Edit {
    line: usize,
    start: usize,
    end: usize,
    with: String,
}

/// Upgrades one source text; returns the new text and the number of rewrites.
pub fn upgrade_source(src: &str) -> Result<(String, usize), String> {
    let (a, n1) = token_rewrites(src)?;
    let (a, n4) = traits(&a)?;
    let (b, n2) = merge_impls(&a)?;
    let (c, n3) = byte_lengths(&b);
    let (d, n5) = crate::upgrade_calls::paths(&c);
    Ok((d, n1 + n2 + n3 + n4 + n5))
}

/// `trait Speaker { string speak(self) }` -> `interface Speaker { string speak() }`, and
/// `impl Speaker for Dog { ... }` -> `impl Dog { ... }` (which `merge_impls` moves into the class)
/// with `implements Speaker` on the class, when the class (or enum) is in this file.
fn traits(src: &str) -> Result<(String, usize), String> {
    let toks = lex(src, 0).map_err(|e| format!("line {}: {}", e.line & 0xFFFFF, e.msg))?;
    if !toks.iter().any(|t| matches!(t.tok, Tok::KwTrait | Tok::KwImpl)) {
        return Ok((src.to_string(), 0));
    }
    let chars: Vec<char> = src.chars().collect();
    let ls = line_starts(&chars);
    let off = |t: &crate::lexer::Token| ls[(t.line & 0xFFFFF) as usize - 1] + t.col as usize - 1;
    let tok = |i: usize| toks.get(i).map(|t| &t.tok);
    let brace = |mut i: usize| {
        while !matches!(tok(i), None | Some(Tok::LBrace | Tok::Eof)) {
            i += 1;
        }
        i
    };
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut n = 0;
    for (i, t) in toks.iter().enumerate() {
        if t.tok == Tok::KwTrait {
            n += 1;
            edits.push((off(t), off(t) + 5, "interface".into()));
            let (mut k, mut depth) = (brace(i), 0);
            while let Some(x) = tok(k) {
                match x {
                    Tok::LBrace => depth += 1,
                    Tok::RBrace => depth -= 1,
                    Tok::Ident(w) if depth == 1 && w == "self" && tok(k - 1) == Some(&Tok::LParen) => {
                        let end = if tok(k + 1) == Some(&Tok::Comma) { off(&toks[k + 2]) } else { off(&toks[k + 1]) };
                        edits.push((off(&toks[k]), end, String::new()));
                    }
                    _ => {}
                }
                if depth == 0 && k > i + 1 && *x == Tok::RBrace {
                    break;
                }
                k += 1;
            }
        }
        if t.tok == Tok::KwImpl {
            let open = brace(i);
            let Some(f) = (i..open).find(|&k| toks[k].tok == Tok::KwFor) else { continue };
            let Some(Tok::Ident(class)) = tok(f + 1) else { continue };
            let Some(c) = (0..toks.len()).find(|&k| (tok(k) == Some(&Tok::KwEnum) || matches!(tok(k), Some(Tok::Ident(w)) if w == "class")) && tok(k + 1) == Some(&Tok::Ident(class.clone()))) else { continue };
            let Some(first) = (i + 1..f).find(|&k| matches!(tok(k), Some(Tok::Ident(_))) && !(k > i + 1 && tok(i + 1) == Some(&Tok::Lt) && (i + 1..k).filter(|&j| tok(j) == Some(&Tok::Gt)).count() == 0)) else { continue };
            n += 1;
            let name: String = chars[off(&toks[first])..off(&toks[f])].iter().collect();
            edits.push((off(&toks[first]), off(&toks[f + 1]), String::new()));
            let body = brace(c);
            let has = (c..body).any(|k| matches!(tok(k), Some(Tok::Ident(w)) if w == "implements"));
            let at = off(&toks[body]);
            edits.push((at, at, format!("{}{} ", if has { ", " } else { "implements " }, name.trim())));
        }
    }
    edits.sort_by_key(|e| e.0);
    let (mut out, mut at) = (String::new(), 0);
    for (from, to, with) in edits {
        out.extend(&chars[at..from]);
        if with.starts_with(", ") {
            out.truncate(out.trim_end().len());
        }
        out.push_str(&with);
        at = to;
    }
    out.extend(&chars[at..]);
    Ok((out, n))
}

/// Lengths that mean bytes (0.7). These are inside strings too (`"...{body.len()}"`), so this
/// works on the text of code lines, not on tokens.
fn byte_lengths(src: &str) -> (String, usize) {
    let mut n = 0;
    let mut out: Vec<String> = Vec::new();
    for line in src.split('\n') {
        let mut l = line.to_string();
        if !l.trim_start().starts_with("//") {
            if let Some(at) = l.to_ascii_lowercase().find("content-length") {
                let (head, tail) = l.split_at(at);
                let k = tail.matches(".len()").count();
                if k > 0 {
                    n += k;
                    l = format!("{head}{}", tail.replace(".len()", ".byte_len()"));
                }
            }
            const OLD: &str = "load_int(addr_of(";
            while let Some(a) = l.find(OLD) {
                let rest = &l[a + OLD.len()..];
                let Some(e) = rest.find(')') else { break };
                let name = rest[..e].trim().to_string();
                let simple = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
                let after = rest[e + 1..].replacen(' ', "", 1);
                let Some(end) = after.strip_prefix(",0)").filter(|_| simple) else { break };
                n += 1;
                l = format!("{}{name}.byte_len(){end}", &l[..a]);
            }
        }
        out.push(l);
    }
    (out.join("\n"), n)
}

/// Char offset of every line start.
fn line_starts(chars: &[char]) -> Vec<usize> {
    let mut v = vec![0];
    for (i, c) in chars.iter().enumerate() {
        if *c == '\n' {
            v.push(i + 1);
        }
    }
    v
}

/// Moves `impl Name { ... }` (no trait) into the body of `class Name` / `data class Name` /
/// `value class Name` when both are in this file and the generic parameter names match.
fn merge_impls(src: &str) -> Result<(String, usize), String> {
    let toks = lex(src, 0).map_err(|e| format!("line {}: {}", e.line & 0xFFFFF, e.msg))?;
    let chars: Vec<char> = src.chars().collect();
    let ls = line_starts(&chars);
    let off = |t: &crate::lexer::Token| ls[(t.line & 0xFFFFF) as usize - 1] + t.col as usize - 1;
    // matching close brace index for each `{` token
    let close_of = |open: usize| -> Option<usize> {
        let mut d = 0i32;
        for (k, t) in toks.iter().enumerate().skip(open) {
            match t.tok {
                Tok::LBrace => d += 1,
                Tok::RBrace => {
                    d -= 1;
                    if d == 0 {
                        return Some(k);
                    }
                }
                _ => {}
            }
        }
        None
    };
    let generic_names = |mut j: usize| -> (Vec<String>, usize) {
        let mut names = Vec::new();
        if matches!(toks.get(j).map(|t| &t.tok), Some(Tok::Lt)) {
            let mut d = 0;
            while let Some(t) = toks.get(j) {
                match &t.tok {
                    Tok::Lt => d += 1,
                    Tok::Gt => d -= 1,
                    Tok::Ident(n) if d == 1 && matches!(toks.get(j - 1).map(|t| &t.tok), Some(Tok::Lt | Tok::Comma)) => names.push(n.clone()),
                    _ => {}
                }
                j += 1;
                if d == 0 {
                    break;
                }
            }
        }
        (names, j)
    };
    // classes in this file: name -> (generic names, index of `{`, index of `}`)
    let mut classes: std::collections::HashMap<String, (Vec<String>, usize, usize)> = Default::default();
    for (i, t) in toks.iter().enumerate() {
        if t.tok == Tok::KwEnum || matches!(&t.tok, Tok::Ident(w) if w == "class") {
            if let Some(Tok::Ident(name)) = toks.get(i + 1).map(|t| &t.tok) {
                let (g, mut j) = generic_names(i + 2);
                while j < toks.len() && toks[j].tok != Tok::LBrace {
                    j += 1;
                }
                if let Some(c) = close_of(j) {
                    classes.insert(name.clone(), (g, j, c));
                }
            }
        }
    }
    // (impl start char, impl end char, class close-brace token index, moved text)
    let mut moves: Vec<(usize, usize, usize, String)> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if toks[i].tok != Tok::KwImpl {
            i += 1;
            continue;
        }
        let start_tok = i;
        let (impl_g, j0) = generic_names(i + 1);
        let Some(Tok::Ident(name)) = toks.get(j0).map(|t| t.tok.clone()) else { i += 1; continue };
        let (_, j) = generic_names(j0 + 1);
        if toks.get(j).map(|t| &t.tok) != Some(&Tok::LBrace) {
            i += 1; // `impl Trait for Type`, or something unexpected: leave it
            continue;
        }
        let Some(close) = close_of(j) else { break };
        let Some((cls_g, _copen, cclose)) = classes.get(&name).cloned() else { i = close + 1; continue };
        if cls_g != impl_g {
            i = close + 1;
            continue;
        }
        // rewrite each method of the impl body
        let mut edits: Vec<(usize, usize, String)> = Vec::new(); // char ranges inside the source
        let mut k = j + 1;
        while k < close {
            // a method header starts at the first token at depth 1; find its `(` and body `{`
            let m_start = off(&toks[k]);
            let mut p = k;
            while p < close && toks[p].tok != Tok::LParen {
                p += 1;
            }
            if p >= close {
                break;
            }
            // `self` parameter?
            let has_self = matches!(toks.get(p + 1).map(|t| &t.tok), Some(Tok::Ident(w)) if w == "self");
            if has_self {
                let a = off(&toks[p + 1]);
                let b = if toks.get(p + 2).map(|t| &t.tok) == Some(&Tok::Comma) {
                    // `self, int a` -> `int a`
                    toks.get(p + 3).map(|t| off(t)).unwrap_or(a + 4)
                } else {
                    a + 4
                };
                edits.push((a, b, String::new()));
            } else {
                edits.push((m_start, m_start, "static ".into()));
            }
            // skip to the method's closing brace
            while p < close && toks[p].tok != Tok::LBrace {
                p += 1;
            }
            let Some(mc) = close_of(p) else { break };
            k = mc + 1;
            while k < close && toks[k].tok == Tok::Semi {
                k += 1;
            }
        }
        // body text between the impl's braces, with the edits applied
        let body_a = off(&toks[j]) + 1;
        let body_b = off(&toks[close]);
        let mut body: Vec<char> = chars[body_a..body_b].to_vec();
        edits.sort_by(|x, y| y.0.cmp(&x.0));
        for (a, b, w) in edits {
            body.splice(a - body_a..b - body_a, w.chars());
        }
        let text: String = body.into_iter().collect();
        // the impl's full extent, including a doc comment line block right before? (kept simple:
        // from `impl` to `}` plus one following newline)
        let a = off(&toks[start_tok]);
        let mut b = off(&toks[close]) + 1;
        if chars.get(b) == Some(&'\n') {
            b += 1;
        }
        moves.push((a, b, cclose, text));
        i = close + 1;
    }
    if moves.is_empty() {
        return Ok((src.to_string(), 0));
    }
    let n = moves.len();
    // build: insertions at class closing braces + deletions of impl blocks
    let mut ins: std::collections::BTreeMap<usize, String> = Default::default();
    for (_, _, cclose, text) in &moves {
        let at = off(&toks[*cclose]);
        let e = ins.entry(at).or_default();
        let t = text.trim_matches('\n');
        // from a one-line block: indented like the others
        let t = if t.contains('\n') { t.to_string() } else { format!("    {}", t.trim()) };
        e.push_str("\n");
        e.push_str(t.trim_end());
        e.push('\n');
    }
    let mut out = String::new();
    let mut pos = 0;
    let mut cuts: Vec<(usize, usize)> = moves.iter().map(|m| (m.0, m.1)).collect();
    cuts.sort();
    let mut events: Vec<(usize, u8)> = Vec::new(); // (char pos, 0 = insert, 1 = cut)
    for k in ins.keys() {
        events.push((*k, 0));
    }
    for (a, _) in &cuts {
        events.push((*a, 1));
    }
    events.sort();
    for (at, kind) in events {
        if at < pos {
            continue;
        }
        out.extend(&chars[pos..at]);
        pos = at;
        if kind == 0 {
            let text = &ins[&at];
            // a one-line body `{ int x, int y }`: break it open
            let line_start = out.rfind('\n').map(|x| x + 1).unwrap_or(0);
            let same_line = !out[line_start..].trim().is_empty() && out[line_start..].contains('{');
            if same_line {
                let trimmed = out.trim_end_matches(' ').len();
                out.truncate(trimmed);
                // `value class V { float x, float y` -> fields on their own line
                if let Some(bp) = out[line_start..].find('{') {
                    let fields = out[line_start + bp + 1..].trim().to_string();
                    out.truncate(line_start + bp + 1);
                    if !fields.is_empty() {
                        out.push_str("\n    ");
                        out.push_str(&fields);
                        out.push('\n');
                    }
                }
                out.push_str(text.trim_start_matches('\n'));
            } else {
                out.push_str(text.trim_start_matches('\n'));
            }
        } else {
            let (_, b) = cuts.iter().find(|c| c.0 == at).copied().unwrap();
            pos = b;
            // drop one blank line left behind
            if out.ends_with("\n\n") && chars.get(pos) == Some(&'\n') {
                pos += 1;
            }
        }
    }
    out.extend(&chars[pos.min(chars.len())..]);
    Ok((out, n))
}

fn token_rewrites(src: &str) -> Result<(String, usize), String> {
    let toks = lex(src, 0).map_err(|e| format!("line {}: {}", e.line & 0xFFFFF, e.msg))?;
    let lines: Vec<Vec<char>> = src.split('\n').map(|l| l.chars().collect()).collect();
    let mut edits: Vec<Edit> = Vec::new();
    let pos = |t: &crate::lexer::Token| ((t.line & 0xFFFFF) as usize - 1, t.col as usize - 1);
    let is = |i: usize, w: &str| matches!(toks.get(i).map(|t| &t.tok), Some(Tok::Ident(x)) if x == w);
    let own_pg = (0..toks.len()).any(|i| is(i, "class") && is(i + 1, "Pg"));
    for (i, t) in toks.iter().enumerate() {
        // `Pg.connect(url)` -> `Db.open(url)`, and the type `Pg` -> `Db`
        if !own_pg && is(i, "Pg") && !(i > 0 && toks[i - 1].tok == Tok::Dot) {
            let (l, c) = pos(t);
            edits.push(Edit { line: l, start: c, end: c + 2, with: "Db".into() });
            if toks.get(i + 1).is_some_and(|t| t.tok == Tok::Dot) && is(i + 2, "connect") {
                let (l, c) = pos(&toks[i + 2]);
                edits.push(Edit { line: l, start: c, end: c + 7, with: "open".into() });
            }
            continue;
        }
        // `struct Name` -> `data class Name`; `value struct` -> `value class`
        if t.tok == Tok::KwStruct && matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::Ident(_))) {
            let prev = if i > 0 { toks.get(i - 1).map(|p| &p.tok) } else { None };
            let (l, c) = pos(t);
            match prev {
                Some(Tok::Ident(w)) if w == "extern" => {}
                Some(Tok::Ident(w)) if w == "value" => edits.push(Edit { line: l, start: c, end: c + 6, with: "class".into() }),
                _ => edits.push(Edit { line: l, start: c, end: c + 6, with: "data class".into() }),
            }
            continue;
        }
        // `new Name` -> `Name` (also `new Name<T>(...)`, `new mod.Name(...)`)
        if t.tok == Tok::KwNew {
            let Some(next) = toks.get(i + 1) else { continue };
            if !matches!(next.tok, Tok::Ident(_)) || next.line != t.line {
                continue;
            }
            // only constructor calls: `Name(`, `a.b.Name(`, `Name<...>(` (not `new Name[n]`)
            let mut j = i + 2;
            while matches!(toks.get(j).map(|t| &t.tok), Some(Tok::Dot)) && matches!(toks.get(j + 1).map(|t| &t.tok), Some(Tok::Ident(_))) {
                j += 2;
            }
            if matches!(toks.get(j).map(|t| &t.tok), Some(Tok::Lt)) {
                let mut depth = 0i32;
                while let Some(tk) = toks.get(j) {
                    match tk.tok {
                        Tok::Lt => depth += 1,
                        Tok::Gt => depth -= 1,
                        Tok::LParen | Tok::LBrace | Tok::Semi => break,
                        _ => {}
                    }
                    j += 1;
                    if depth <= 0 {
                        break;
                    }
                }
            }
            if !matches!(toks.get(j).map(|t| &t.tok), Some(Tok::LParen)) {
                continue;
            }
            let (l, c) = ((t.line & 0xFFFFF) as usize - 1, t.col as usize - 1);
            let n = next.col as usize - 1;
            if l < lines.len() && n <= lines[l].len() && n > c {
                edits.push(Edit { line: l, start: c, end: n, with: String::new() });
            }
        }
    }
    let count = edits.len();
    let mut out: Vec<Vec<char>> = lines;
    // apply right-to-left so columns stay valid
    edits.sort_by(|a, b| (b.line, b.start).cmp(&(a.line, a.start)));
    for e in edits {
        let l = &mut out[e.line];
        l.splice(e.start..e.end, e.with.chars());
    }
    let text = out.iter().map(|l| l.iter().collect::<String>()).collect::<Vec<_>>().join("\n");
    Ok((text, count))
}

/// Markdown: upgrade the code of every fenced Firefly block (```firefly / ```ffx); a block
/// that does not lex as Firefly (a fragment, another language) is left as written.
pub fn upgrade_markdown(src: &str) -> Result<(String, usize), String> {
    let mut out = String::new();
    let mut total = 0;
    let mut lines = src.split_inclusive('\n').peekable();
    while let Some(l) = lines.next() {
        out.push_str(l);
        let t = l.trim();
        if t == "```firefly" || t == "```ffx" {
            let mut code = String::new();
            let mut close = None;
            for c in lines.by_ref() {
                if c.trim() == "```" {
                    close = Some(c);
                    break;
                }
                code.push_str(c);
            }
            match upgrade_source(&code).map(|(u, n)| crate::upgrade_calls::upgrade_text(u, n)) {
                Ok((u, n)) if n > 0 => {
                    out.push_str(&u);
                    total += n;
                }
                _ => out.push_str(&code),
            }
            if let Some(c) = close {
                out.push_str(c);
            }
        }
    }
    Ok((out, total))
}

fn collect(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for e in entries {
            let name = e.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') || name == "target" || name == "build" || name == "node_modules" {
                continue;
            }
            collect(&e, out);
        }
    } else if p.extension().is_some_and(|e| e == "ffx" || e == "firefly" || e == "md") {
        out.push(p.to_path_buf());
    }
}

/// `firefly upgrade [--check] [paths...]`: with paths, convert the code there; without, update
/// Firefly itself.
pub fn run(args: &[String]) -> Result<bool, String> {
    let check = args.iter().any(|a| a == "--check");
    if let Some(a) = args.iter().find(|a| a.starts_with('-') && *a != "--check") {
        return Err(format!("unknown option '{a}' (firefly upgrade [--check] [paths])"));
    }
    let paths: Vec<PathBuf> = args.iter().filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
    if paths.is_empty() {
        return crate::selfupdate::run(check);
    }
    if let Some(p) = paths.iter().find(|p| !p.exists()) {
        return Err(format!("{}: no such file or folder", p.display()));
    }
    let mut files = Vec::new();
    for p in &paths {
        collect(p, &mut files);
    }
    let (mut changed, mut total) = (0, 0);
    let mut upgraded: Vec<(PathBuf, String, String, usize)> = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
        let is_md = f.extension().is_some_and(|e| e == "md");
        let (new_src, n) = match if is_md { upgrade_markdown(&src) } else { upgrade_source(&src) } {
            Ok(x) => x,
            Err(e) => {
                eprintln!("skipped {}: {e}", f.display());
                continue;
            }
        };
        upgraded.push((f.clone(), src, new_src, n));
    }
    crate::upgrade_calls::upgrade(&mut upgraded);
    for (f, src, new_src, n) in upgraded {
        if n == 0 || new_src == src {
            continue;
        }
        changed += 1;
        total += n;
        if check {
            println!("{}: {n} change(s) needed", f.display());
        } else {
            std::fs::write(&f, new_src).map_err(|e| format!("{}: {e}", f.display()))?;
            println!("upgraded {} ({n} change(s))", f.display());
        }
    }
    println!("{} file(s) checked, {changed} {} ({total} change(s))", files.len(), if check { "need upgrading" } else { "upgraded" });
    Ok(!(check && changed > 0))
}

#[cfg(test)]
mod tests {
    use super::upgrade_source;

    #[test]
    fn byte_lengths() {
        let src = "h[\"Content-Length\"] = str(body.len())\nwrite(\"Content-Length: {body.len()}\\r\\n\")\nunsafe { print(load_int(addr_of(s), 0), load_int(addr_of(s), 8)) }\nint n = body.len()\n";
        let want = "h[\"Content-Length\"] = str(body.byte_len())\nwrite(\"Content-Length: {body.byte_len()}\\r\\n\")\nunsafe { print(s.byte_len(), load_int(addr_of(s), 8)) }\nint n = body.len()\n";
        let (out, n) = upgrade_source(src).unwrap();
        assert_eq!((out.as_str(), n), (want, 3));
        assert_eq!(upgrade_source(&out).unwrap().1, 0);
    }

    #[test]
    fn postgres_class() {
        let src = "Pg pg = Pg.connect(url, 5) // Pg\nvoid f(Pg tx) { print(\"Pg\") }\n";
        assert_eq!(upgrade_source(src).unwrap().0, "Db pg = Db.open(url, 5) // Pg\nvoid f(Db tx) { print(\"Pg\") }\n");
        let own = "class Pg { }\nPg p = Pg()\n";
        assert_eq!(upgrade_source(own).unwrap().0, own);
    }

    #[test]
    fn removes_new_but_not_in_strings_or_comments() {
        let (o2, n2) = upgrade_source("struct P { int x }\nvalue struct V { float x }\nextern struct C { int x }\n").unwrap();
        assert_eq!((o2.as_str(), n2), ("data class P { int x }\nvalue class V { float x }\nextern struct C { int x }\n", 2));
        let (o3, n3) = upgrade_source("value class V { float x, float y }\n\nimpl V {\n    /// length\n    float len(self) { return sqrt(self.x * self.x) }\n    V zero() { return V(0.0, 0.0) }\n    V add(self, V o) { return V(self.x + o.x, self.y + o.y) }\n}\n\nprint(1)\n").unwrap();
        assert_eq!(n3, 1, "{o3}");
        assert_eq!(o3, "value class V {\n    float x, float y\n    /// length\n    float len() { return sqrt(self.x * self.x) }\n    static V zero() { return V(0.0, 0.0) }\n    V add(V o) { return V(self.x + o.x, self.y + o.y) }\n}\n\nprint(1)\n");
        let src = "Point p = new Point(1, 2) // new Point\nstring s = \"new Point\"\nList<int> l = new List<int>()\nP[] ps = new P[3]\n";
        let (out, n) = upgrade_source(src).unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "Point p = Point(1, 2) // new Point\nstring s = \"new Point\"\nList<int> l = List<int>()\nP[] ps = new P[3]\n");
        let (again, n2) = upgrade_source(&out).unwrap();
        assert_eq!((again, n2), (out, 0));
    }
}
