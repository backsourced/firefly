//! `firefly upgrade`, part for 1.0: library functions that returned a `Result` throw now.
//!
//! * `read_file(p).unwrap()` -> `read_file(p)`
//! * `read_file(p).unwrap_or("")` -> `try read_file(p) ?? ""`
//! * `write_file(p, s)` as a statement, its result ignored -> `try write_file(p, s)`
//! * anything else, like `match read_file(p) { Ok(s) => ..., Err(e) => ... }` ->
//!   `attempt(() -> read_file(p))`, which returns the same `Result`
//! * inside `db.transaction(...)`: `return Ok(true)` -> `return`, `return Err(m)` ->
//!   `throw DbError(m)`
//!
//! Only the types say which calls these are (`db.query(...)` may be anybody's method). So the
//! program is checked, with the library as it was, and the checker notes the calls. A program
//! that is fine with the library of today is left alone.

use crate::check::diag::{converted, Old, OldCall};
use crate::driver::{self, DiskSource, Source};
use crate::lexer::{lex, lex_at, InterpTok, Tok, Token};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// The files being upgraded, as they are now; everything else from the disk.
struct Files<'a> {
    texts: &'a HashMap<String, String>,
    disk: DiskSource,
}

impl Source for Files<'_> {
    fn resolve(&self, dir: &str, imp: &str, from: &str) -> Option<(String, String)> {
        let (key, text) = self.disk.resolve(dir, imp, from)?;
        let text = self.texts.get(&key).cloned().unwrap_or(text);
        Some((key, text))
    }
    fn parent(&self, key: &str) -> String {
        self.disk.parent(key)
    }
    fn search_roots(&self) -> Vec<String> {
        self.disk.search_roots()
    }
    fn packages(&self) -> Vec<(String, String)> {
        self.disk.packages()
    }
    fn embed(&self, dir: &str, path: &str) -> Result<Vec<u8>, String> {
        self.disk.embed(dir, path)
    }
}

/// `files`: path, old text, text so far, number of changes.
pub fn upgrade(files: &mut [(PathBuf, String, String, usize)]) {
    let is_code = |p: &PathBuf| p.extension().is_none_or(|e| e != "md");
    let key = |p: &PathBuf| driver::display_path(&p.canonicalize().unwrap_or_else(|_| p.clone()));
    for f in files.iter_mut().filter(|f| is_code(&f.0)) {
        let (text, n) = returns_in_transactions(&f.2);
        if n > 0 {
            f.2 = text;
            f.3 += n;
        }
    }
    let texts: HashMap<String, String> = files.iter().filter(|f| is_code(&f.0)).map(|f| (key(&f.0), f.2.clone())).collect();
    // every file is checked as a program of its own, with the modules it imports
    let mut calls: HashMap<String, HashSet<OldCall>> = HashMap::new();
    for f in files.iter().filter(|f| is_code(&f.0)) {
        let fs = Files { texts: &texts, disk: DiskSource { search: crate::project::search_dirs(&f.0) } };
        for (file, call) in old_calls(&key(&f.0), &f.2, &fs) {
            calls.entry(file).or_default().insert(call);
        }
    }
    for f in files.iter_mut() {
        if let Some(c) = calls.get(&key(&f.0)) {
            let (text, n) = rewrite(&f.2, c);
            f.2 = text;
            f.3 += n;
        }
    }
}

/// A piece of code from a document: only what checks as a program of its own.
pub fn upgrade_text(src: String, n: usize) -> (String, usize) {
    let (src, m) = returns_in_transactions(&src);
    let texts = HashMap::new();
    let fs = Files { texts: &texts, disk: DiskSource { search: vec![] } };
    let calls: HashSet<OldCall> = old_calls("example", &src, &fs).into_iter().filter(|c| c.0 == "example").map(|c| c.1).collect();
    let (out, k) = rewrite(&src, &calls);
    (out, n + m + k)
}

/// The calls to change in this program: (file, call).
fn old_calls(key: &str, text: &str, fs: &dyn Source) -> Vec<(String, OldCall)> {
    let check = || -> Option<(usize, Vec<String>)> {
        let l = driver::load_raw(key, text.to_string(), fs, true).ok()?;
        let names = l.sources.iter().map(|s| s.0.clone()).collect();
        Some((crate::check::check_program_all(l.program).err().map_or(0, |e| e.len()), names))
    };
    let Some((errors, names)) = check() else { return Vec::new() };
    if errors == 0 {
        return Vec::new();
    }
    let (old, calls) = converted(check);
    if old.is_none_or(|(e, _)| e >= errors) {
        return Vec::new();
    }
    let name = |c: &OldCall| names.get((c.line >> 20) as usize).cloned();
    calls.into_iter().filter_map(|c| Some((name(&c)?, c))).collect()
}

struct Text {
    chars: Vec<char>,
    starts: Vec<usize>,
    /// the tokens of the file, and those of each `{...}` in its strings
    streams: Vec<Vec<Token>>,
}

impl Text {
    fn new(src: &str) -> Option<Text> {
        let chars: Vec<char> = src.chars().collect();
        let mut starts = vec![0];
        starts.extend(chars.iter().enumerate().filter(|c| *c.1 == '\n').map(|c| c.0 + 1));
        let mut streams = vec![lex(src, 0).ok()?];
        let mut i = 0;
        while i < streams.len() {
            let mut more = Vec::new();
            for t in &streams[i] {
                if let Tok::Interp(parts) = &t.tok {
                    for p in parts {
                        if let InterpTok::Expr { src, line, col } = p {
                            more.extend(lex_at(src, 0, line & 0xF_FFFF, *col).ok());
                        }
                    }
                }
            }
            streams.extend(more);
            i += 1;
        }
        Some(Text { chars, starts, streams })
    }
    fn at(&self, t: &Token) -> usize {
        (self.starts.get((t.line & 0xF_FFFF) as usize - 1).copied().unwrap_or(0) + t.col as usize - 1).min(self.chars.len())
    }
}

/// Index of the bracket that closes the one at `i` (or opens it, going backward).
fn matching(toks: &[Token], i: usize, forward: bool) -> Option<usize> {
    let mut depth = 0;
    let mut k = i;
    loop {
        match toks.get(k)?.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(k);
        }
        k = if forward { k + 1 } else { k.checked_sub(1)? };
    }
}

/// First token of the expression `a.b(c)[d].name` that ends with the name at `i`.
fn start_of(toks: &[Token], mut i: usize) -> Option<usize> {
    while i >= 2 && matches!(toks[i - 1].tok, Tok::Dot | Tok::ColonColon) {
        i -= 2;
        while matches!(toks[i].tok, Tok::RParen | Tok::RBracket) {
            i = matching(toks, i, false)?;
            // `(...)`, or the arguments of a call and what is called
            if i > 0 && matches!(toks[i - 1].tok, Tok::Ident(_) | Tok::RParen | Tok::RBracket) && !toks[i].nl_before {
                i -= 1;
            } else {
                return Some(i);
            }
        }
    }
    Some(i)
}

fn rewrite(src: &str, calls: &HashSet<OldCall>) -> (String, usize) {
    let Some(text) = Text::new(src).filter(|_| !calls.is_empty()) else { return (src.to_string(), 0) };
    // (from, to, replacement, length of the whole expression: the longer one is outside)
    let mut edits: Vec<(usize, usize, String, usize)> = Vec::new();
    let mut n = 0;
    let mut seen = HashSet::new();
    for call in calls {
        if let Old::Renamed(new) = call.how {
            let at = text.streams.iter().find_map(|s| s.iter().position(|t| (t.line & 0xF_FFFF, t.col) == (call.line & 0xF_FFFF, call.col)).map(|i| &s[i]));
            if let Some((from, Tok::Ident(old))) = at.map(|t| (text.at(t), &t.tok)) {
                edits.push((from, from + old.len(), new.into(), 0));
                n += 1;
            }
            continue;
        }
        let found = text.streams.iter().find_map(|s| {
            let i = s.iter().position(|t| (t.line & 0xF_FFFF, t.col) == (call.line & 0xF_FFFF, call.col))?;
            Some((s, i))
        });
        let Some((toks, i)) = found else { continue };
        // the position is that of the name or of the bracket after it
        let open = (i..toks.len()).find(|&k| toks[k].tok == Tok::LParen);
        let (Some(open), true) = (open, i > 0 || toks[i].tok != Tok::LParen) else { continue };
        let name = if open == i { i - 1 } else { i };
        let (Some(close), Some(first)) = (matching(toks, open, true), start_of(toks, name)) else { continue };
        if !seen.insert(text.at(&toks[name])) {
            continue;
        }
        let (from, to) = (text.at(&toks[first]), text.at(&toks[close]) + 1);
        let tok = |k: usize| toks.get(k).map(|t| &t.tok);
        let method = match (tok(close + 1), tok(close + 2), tok(close + 3)) {
            (Some(Tok::Dot), Some(Tok::Ident(m)), Some(Tok::LParen)) => m.as_str(),
            _ => "",
        };
        let len = to - from;
        let ends = |k: usize| toks.get(k).is_none_or(|t| t.nl_before || matches!(t.tok, Tok::Eof | Tok::RBrace | Tok::Semi));
        let begins = first == 0 || toks[first].nl_before || matches!(toks[first - 1].tok, Tok::LBrace | Tok::Semi);
        // (inside a string there are no statements)
        let in_code = std::ptr::eq(toks, &text.streams[0]);
        n += 1;
        if call.how == Old::Index {
            edits.push((text.at(&toks[name - 1]), text.at(&toks[open]) + 1, "[".into(), 0));
            edits.push((to - 1, to, "]".into(), 0));
            continue;
        }
        match method {
            _ if call.how == Old::Throws && tok(close + 1) == Some(&Tok::Question) => {
                edits.push((to, to + 1, String::new(), 0));
            }
            "unwrap" | "expect" | "unwrap_or_throw" if call.how != Old::Stuck => {
                let Some(e) = matching(toks, close + 3, true) else { continue };
                edits.push((to, text.at(&toks[e]) + 1, String::new(), 0));
            }
            "unwrap_or" => {
                let Some(e) = matching(toks, close + 3, true) else { continue };
                let last = text.at(&toks[e]);
                let alone = first > 0 && matches!(toks[first - 1].tok, Tok::Assign | Tok::KwReturn | Tok::LParen | Tok::Comma) && (ends(e + 1) || matches!(tok(e + 1), Some(Tok::RParen | Tok::Comma)));
                edits.push((from, from, if alone { "try " } else { "(try " }.into(), len));
                edits.push((to, text.at(&toks[close + 3]) + 1, " ?? ".into(), 0));
                edits.push((last, last + 1, if alone { "" } else { ")" }.into(), 0));
            }
            _ if in_code && begins && ends(close + 1) => edits.push((from, from, "try ".into(), len)),
            _ => {
                edits.push((from, from, "attempt(() -> ".into(), len));
                edits.push((to, to, ")".into(), 0));
                if method == "unwrap_or_throw" {
                    let m = text.at(&toks[close + 2]);
                    edits.push((m, m + method.len(), "or_throw".into(), 0));
                }
            }
        }
    }
    (apply(&text.chars, edits), n)
}

fn apply(chars: &[char], mut edits: Vec<(usize, usize, String, usize)>) -> String {
    edits.sort_by_key(|e| (e.0, std::cmp::Reverse(e.3)));
    let (mut out, mut at) = (String::new(), 0);
    for (from, to, with, _) in edits {
        out.extend(&chars[at.min(from)..from]);
        out.push_str(&with);
        at = at.max(to);
    }
    out.extend(&chars[at..]);
    out
}

/// `Color::Red` -> `Color.Red`, also inside strings.
pub fn paths(src: &str) -> (String, usize) {
    let Some(text) = Text::new(src) else { return (src.to_string(), 0) };
    let at = text.streams.iter().flatten().zip(text.streams.iter().flatten().skip(1)).filter(|(t, n)| t.tok == Tok::ColonColon && matches!(n.tok, Tok::Ident(_) | Tok::KwNew)).map(|(t, _)| text.at(t));
    let at: std::collections::BTreeSet<usize> = at.collect();
    (apply(&text.chars, at.iter().map(|&a| (a, a + 2, ".".to_string(), 0)).collect()), at.len())
}

/// The function given to `transaction` returned a `Result`; now it returns nothing or throws.
/// Also the renamed `parse_int_or_throw(s)` and `unwrap_or_throw()`.
fn returns_in_transactions(src: &str) -> (String, usize) {
    let Some(text) = Text::new(src) else { return (src.to_string(), 0) };
    let mut edits = Vec::new();
    let mut done = HashSet::new();
    for toks in &text.streams {
        for i in 0..toks.len() {
            let Tok::Ident(name) = &toks[i].tok else { continue };
            let (from, called) = (text.at(&toks[i]), matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::LParen)));
            if !called || !done.insert(from) {
                continue;
            }
            let Some(close) = matching(toks, i + 1, true) else { continue };
            let after_dot = i > 0 && toks[i - 1].tok == Tok::Dot;
            match name.as_str() {
                "parse_int_or_throw" | "parse_float_or_throw" if !after_dot => {
                    let simple = close == i + 3;
                    let method = if name.contains("int") { "to_int" } else { "to_float" };
                    let (a, b) = (text.at(&toks[i + 1]), text.at(&toks[close]));
                    edits.push((from, a + 1, if simple { "" } else { "(" }.to_string(), 0));
                    edits.push((b, b + 1, format!("{}.{method}()", if simple { "" } else { ")" }), 0));
                }
                "read_file_or_throw" | "write_file_or_throw" if !after_dot => {
                    edits.push((from, from + name.len(), name.trim_end_matches("_or_throw").to_string(), 0));
                }
                "unwrap_or_throw" if after_dot => edits.push((from, from + name.len(), "or_throw".into(), 0)),
                "transaction" if after_dot => {
                    for k in i + 2..close {
                        if toks[k].tok != Tok::KwReturn || toks.get(k + 2).map(|t| &t.tok) != Some(&Tok::LParen) {
                            continue;
                        }
                        let (Tok::Ident(what), Some(e)) = (&toks[k + 1].tok, matching(toks, k + 2, true)) else { continue };
                        let (a, b) = (text.at(&toks[k]), text.at(&toks[e]) + 1);
                        match what.as_str() {
                            "Ok" => edits.push((a, b, "return".into(), 0)),
                            "Err" => edits.push((a, text.at(&toks[k + 2]), "throw DbError".into(), 0)),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let n = edits.len();
    (apply(&text.chars, edits), n)
}

#[cfg(test)]
mod tests {
    use super::upgrade_text;

    fn check(old: &str, new: &str) {
        assert_eq!(upgrade_text(old.into(), 0).0, new);
        assert_eq!(upgrade_text(new.into(), 0), (new.to_string(), 0), "a second time");
    }

    #[test]
    fn results_become_exceptions() {
        check("string s = read_file(\"a\").unwrap()\nprint(s.len())\n", "string s = read_file(\"a\")\nprint(s.len())\n");
        check("string s = read_file(\"a\").unwrap_or(\"\")\nprint(s)\n", "string s = try read_file(\"a\") ?? \"\"\nprint(s)\n");
        check("write_file(\"a\", \"b\")\nprint(read_file(\"a\").is_ok())\n", "try write_file(\"a\", \"b\")\nprint(attempt(() -> read_file(\"a\")).is_ok())\n");
        check(
            "match json_parse(\"1\") {\n    Ok(j) => print(j),\n    Err(e) => print(e)\n}\n",
            "match attempt(() -> parse_json(\"1\")) {\n    Ok(j) => print(j),\n    Err(e) => print(e)\n}\n",
        );
        // where nothing can be thrown it still ends the program
        check("string f() { return read_file(\"a\").unwrap() }\n", "string f() { return attempt(() -> read_file(\"a\")).unwrap() }\n");
        check("print(\"{read_file(\"a\").unwrap_or(\"-\")}!\")\n", "print(\"{(try read_file(\"a\") ?? \"-\")}!\")\n");
    }

    #[test]
    fn new_names() {
        check("print(\"a\".upper(), \"{\"B\".lower()}\")\n", "print(\"a\".to_upper(), \"{\"B\".to_lower()}\")\n");
        check("Json j = Json.from_str(\"x\")\nprint(j.as_str(), j.str_or(\"\"), rand() < 1.0)\n", "Json j = Json.from_string(\"x\")\nprint(j.as_string(), j.string_or(\"\"), random_float() < 1.0)\n");
        check("print(json_parse(\"[1]\").unwrap()[0].as_int())\n", "print(parse_json(\"[1]\")[0].as_int())\n");
        check("float rand() { return 0.5 }\nclass Style { string upper() { return \"x\" } }\nprint(rand(), Style().upper())\nprint(\"a\".upper())\n", "float rand() { return 0.5 }\nclass Style { string upper() { return \"x\" } }\nprint(rand(), Style().upper())\nprint(\"a\".to_upper())\n");
    }

    #[test]
    fn databases() {
        check(
            "Db db = Db.open(\"x\").unwrap()\nfor r in db.query(\"SELECT 1\").unwrap() { print(r) }\ndb.exec(\"A\")\n",
            "Db db = Db.open(\"x\")\nfor r in db.query(\"SELECT 1\") { print(r) }\ntry db.exec(\"A\")\n",
        );
        check(
            "Db db = Db.memory()\ndb.transaction(() -> {\n    db.exec(\"A\")\n    return Ok(true)\n})\n",
            "Db db = Db.memory()\ndb.transaction(() -> {\n    db.exec(\"A\")\n    return\n})\n",
        );
    }

    #[test]
    fn dots_and_interfaces() {
        let up = |old: &str, new: &str| {
            assert_eq!(crate::upgrade::upgrade_source(old).unwrap().0, new);
            assert_eq!(crate::upgrade::upgrade_source(new).unwrap(), (new.to_string(), 0), "a second time");
        };
        up("print(int::MAX, \"{Color::Red} a::b\")\n", "print(int.MAX, \"{Color.Red} a::b\")\n");
        up(
            "trait Speaker { string speak(self) string twice(self, int n) { return self.speak() } }\nclass Dog extends Animal { string n }\nimpl Speaker for Dog { string speak(self) { return self.n } }\n",
            "interface Speaker { string speak() string twice(int n) { return self.speak() } }\nclass Dog extends Animal implements Speaker {\n    string n\n    string speak() { return self.n }\n}\n",
        );
    }

    #[test]
    fn renamed() {
        check("int n = parse_int_or_throw(\"5\")\nint m = parse_int_or_throw(\"5\" + \"1\")\nprint(n + m)\n", "int n = \"5\".to_int()\nint m = (\"5\" + \"1\").to_int()\nprint(n + m)\n");
        check("print(read_file_or_throw(\"a\"))\n", "print(read_file(\"a\"))\n");
    }
}
