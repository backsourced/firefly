//! `firefly lsp`: a Language Server Protocol server over stdin/stdout.
//!
//! Features: diagnostics (on open/change/save), hover (signature + doc comment), completion
//! (keywords, types, functions, members, locals, built-ins), go to definition (including into
//! the standard library), document symbols and whole-document formatting.

use crate::driver::{self, DiskSource, Source};
use crate::error::{file_of, line_of, FireflyError};
use crate::minijson::{n, obj, s, J};
use crate::{ast, lexer, macros, parser, project, tools};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

// LSP symbol kinds
const K_FUNCTION: i64 = 12;
const K_CLASS: i64 = 5;
const K_METHOD: i64 = 6;
const K_FIELD: i64 = 8;
const K_CONSTRUCTOR: i64 = 9;
const K_ENUM: i64 = 10;
const K_INTERFACE: i64 = 11;
const K_CONSTANT: i64 = 14;
const K_STRUCT: i64 = 23;
const K_MEMBER: i64 = 22;

const KEYWORDS: &[&str] = &[
    "if", "else", "while", "for", "in", "step", "match", "return", "break", "continue", "var", "const", "fn", "struct",
    "enum", "class", "interface", "import", "new", "extends", "implements", "this", "super", "is",
    "as", "true", "false", "public", "private", "protected", "static", "abstract", "final", "override", "async",
    "await", "unsafe", "extern", "link", "macro", "unit", "try", "catch", "finally", "throw", "throws",
];
/// Words with a meaning in some places only.
const SOFT: &[&str] = &["type", "test", "bench", "before", "after", "measure", "null", "None", "yield", "using", "defer", "select", "case", "default", "data", "value", "get", "set", "let", "do", "switch", "where", "sizeof", "when", "assert"];
const TYPES: &[&str] = &[
    "int", "float", "bool", "string", "void", "char", "byte", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64",
    "f32", "f64", "List", "Map", "Set", "Option", "Result",
];

#[derive(Clone, Debug)]
struct Sym {
    name: String,
    kind: i64,
    sig: String,
    doc: String,
    uri: String,
    line: u32, // 1-based
    col: u32,  // 1-based
    container: Option<String>,
}

struct Server {
    docs: HashMap<String, String>,
    /// sources of the last successful load of each open document: (key, text)
    loaded: HashMap<String, Vec<(String, String)>>,
    std_uri: String,
    std_syms: Vec<Sym>,
    prelude_units: HashSet<String>,
    /// the names of the file last asked about, until a document changes
    names: std::sync::Mutex<Option<(String, std::sync::Arc<Index>)>>,
}

// ---------------------------------------------------------------- transport

fn read_msg(r: &mut impl BufRead) -> Option<J> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let t = line.trim_end();
        if t.is_empty() {
            break;
        }
        if let Some(v) = t.strip_prefix("Content-Length:") {
            len = v.trim().parse().ok();
        }
    }
    let mut buf = vec![0u8; len?];
    r.read_exact(&mut buf).ok()?;
    crate::minijson::parse(&String::from_utf8_lossy(&buf)).ok()
}

fn send(w: &mut impl Write, msg: &J) {
    let body = msg.dump();
    let _ = write!(w, "Content-Length: {}\r\n\r\n{}", body.len(), body);
    let _ = w.flush();
}

fn respond(w: &mut impl Write, id: &J, result: J) {
    send(w, &obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("result", result)]));
}

fn notify(w: &mut impl Write, method: &str, params: J) {
    send(w, &obj(vec![("jsonrpc", s("2.0")), ("method", s(method)), ("params", params)]));
}

// ---------------------------------------------------------------- uris and positions

pub fn uri_to_path(uri: &str) -> PathBuf {
    let p = uri.strip_prefix("file://").unwrap_or(uri);
    let mut out = Vec::new();
    let b = p.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    let mut s = String::from_utf8_lossy(&out).into_owned();
    // file:///C:/x on Windows
    if s.len() > 2 && s.as_bytes()[0] == b'/' && s.as_bytes()[2] == b':' {
        s.remove(0);
    }
    PathBuf::from(s)
}

pub fn path_to_uri(p: &str) -> String {
    let mut out = String::from("file://");
    if !p.starts_with('/') {
        out.push('/');
    }
    for c in p.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            c => out.push(c),
        }
    }
    out
}

fn range(line: u32, col: u32, len: usize) -> J {
    let l = line.saturating_sub(1) as f64;
    let c = col.saturating_sub(1) as f64;
    obj(vec![
        ("start", obj(vec![("line", n(l)), ("character", n(c))])),
        ("end", obj(vec![("line", n(l)), ("character", n(c + len as f64))])),
    ])
}

/// The identifier under (0-based) line/character, and whether it is preceded by `.`.
fn word_at(text: &str, line: usize, ch: usize) -> (String, bool, String) {
    let Some(l) = text.lines().nth(line) else { return (String::new(), false, String::new()) };
    let cs: Vec<char> = l.chars().collect();
    let ch = ch.min(cs.len());
    let is_id = |c: char| c.is_alphanumeric() || c == '_';
    let mut a = ch;
    while a > 0 && is_id(cs[a - 1]) {
        a -= 1;
    }
    let mut b = ch;
    while b < cs.len() && is_id(cs[b]) {
        b += 1;
    }
    let word: String = cs[a..b].iter().collect();
    let prefix: String = cs[a..ch].iter().collect();
    let dot = a > 0 && cs[a - 1] == '.';
    (word, dot, prefix)
}

/// The dotted name before the `.` that precedes the identifier under the cursor
/// (`game.physics` in `game.physics.st|`), or "".
fn qualifier_at(text: &str, line: usize, ch: usize) -> String {
    let Some(l) = text.lines().nth(line) else { return String::new() };
    let cs: Vec<char> = l.chars().collect();
    let mut a = ch.min(cs.len());
    while a > 0 && (cs[a - 1].is_alphanumeric() || cs[a - 1] == '_') {
        a -= 1;
    }
    if a == 0 || cs[a - 1] != '.' {
        return String::new();
    }
    let end = a - 1;
    let mut b = end;
    while b > 0 && (cs[b - 1].is_alphanumeric() || cs[b - 1] == '_' || cs[b - 1] == '.') {
        b -= 1;
    }
    cs[b..end].iter().collect()
}

// ---------------------------------------------------------------- indexing

fn src_line(text: &str, line: u32) -> String {
    line_text(&text.lines().skip(line.saturating_sub(1) as usize).take(1).collect::<Vec<_>>(), 1)
}

fn line_text(lines: &[&str], line: u32) -> String {
    lines.get(line.saturating_sub(1) as usize).copied().unwrap_or("").trim().trim_end_matches('{').trim().to_string()
}

fn doc_above(lines: &[&str], line: u32) -> String {
    let mut docs = Vec::new();
    let mut i = line as i64 - 2;
    while i >= 0 {
        let t = lines.get(i as usize).map(|l| l.trim()).unwrap_or("");
        if let Some(d) = t.strip_prefix("///") {
            docs.push(d.strip_prefix(' ').unwrap_or(d).to_string());
            i -= 1;
        } else {
            break;
        }
    }
    docs.reverse();
    docs.join("\n")
}

fn parse_items(text: &str, units: &HashSet<String>) -> Option<ast::Program> {
    let toks = lexer::lex(text, 0).ok()?;
    let toks = macros::expand(toks).ok()?;
    parser::Parser::with_units(toks, units.clone()).parse_program().ok()
}

fn index_text(uri: &str, text: &str, units: &HashSet<String>) -> Vec<Sym> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    // macros are removed by expansion: find them textually
    for (i, l) in text.lines().enumerate() {
        let t = l.trim_start();
        if let Some(rest) = t.strip_prefix("macro ") {
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !name.is_empty() {
                let col = (l.len() - t.len() + 7) as u32;
                out.push(Sym { name, kind: K_FUNCTION, sig: t.to_string(), doc: doc_above(&lines, i as u32 + 1), uri: uri.into(), line: i as u32 + 1, col, container: None });
            }
        }
    }
    let Some(p) = parse_items(text, units) else { return out };
    let it = &p.items;
    let mut add = |name: &str, kind: i64, line: u32, col: u32, container: Option<String>| {
        let ln = line_of(line);
        out.push(Sym {
            name: name.to_string(),
            kind,
            sig: line_text(&lines, ln),
            doc: doc_above(&lines, ln),
            uri: uri.to_string(),
            line: ln,
            col,
            container,
        });
    };
    for f in &it.fns {
        add(&f.name, K_FUNCTION, f.line, f.col, None);
    }
    for c in &it.classes {
        add(&c.name, K_CLASS, c.line, c.col, None);
        for f in &c.fields {
            add(&f.name, K_FIELD, f.line, f.col, Some(c.name.clone()));
        }
        for m in &c.methods {
            add(&m.name, K_METHOD, m.line, m.col, Some(c.name.clone()));
        }
        for k in &c.ctors {
            add(&c.name, K_CONSTRUCTOR, k.line, k.col, Some(c.name.clone()));
        }
    }
    for st in &it.structs {
        add(&st.name, K_STRUCT, st.line, st.col, None);
        for (fname, te) in &st.fields {
            add(fname, K_FIELD, te.line, te.col, Some(st.name.clone()));
        }
    }
    for e in &it.enums {
        add(&e.name, K_ENUM, e.line, e.col, None);
        for v in &e.variants {
            add(&v.name, K_MEMBER, e.line, e.col, Some(e.name.clone()));
        }
    }
    for i in &it.interfaces {
        add(&i.name, K_INTERFACE, i.line, i.col, None);
        for m in &i.methods {
            add(&m.name, K_METHOD, m.line, m.col, Some(i.name.clone()));
        }
    }
    for im in &it.impls {
        let owner = match &im.self_ty.kind {
            ast::TyKind::Named(n, _) => n.clone(),
            ast::TyKind::Unit(_) => "float".into(),
            _ => "?".into(),
        };
        for m in &im.methods {
            add(&m.name, K_METHOD, m.line, m.col, Some(owner.clone()));
        }
    }
    for a in &it.aliases {
        add(&a.name, K_STRUCT, a.line, a.col, None);
    }
    for c in &it.consts {
        add(&c.name, K_CONSTANT, c.line, c.col, None);
    }
    for u in &it.units {
        add(&u.name, K_CONSTANT, u.line, u.col, Some("unit".into()));
    }
    for x in &it.externs {
        add(&x.item.name, K_FUNCTION, x.item.line, x.item.col, None);
    }
    out
}

/// Local variable / parameter declarations: (name, 1-based line, declaration text).
fn locals(text: &str) -> Vec<(String, u32, String)> {
    let mut out = Vec::new();
    let Ok(toks) = lexer::lex(text, 0) else { return out };
    for w in toks.windows(3) {
        let is_ty = matches!(
            &w[0].tok,
            lexer::Tok::KwInt | lexer::Tok::KwFloat | lexer::Tok::KwBool | lexer::Tok::KwVar | lexer::Tok::Ident(_) | lexer::Tok::Gt | lexer::Tok::RBracket
        );
        if let (true, lexer::Tok::Ident(name)) = (is_ty, &w[1].tok) {
            if matches!(w[2].tok, lexer::Tok::Assign | lexer::Tok::Comma | lexer::Tok::RParen) {
                let ln = line_of(w[1].line);
                out.push((name.clone(), ln, src_line(text, ln)));
            }
        }
        if let (lexer::Tok::KwFor, lexer::Tok::Ident(name)) = (&w[0].tok, &w[1].tok) {
            let ln = line_of(w[1].line);
            out.push((name.clone(), ln, src_line(text, ln)));
        }
    }
    out
}

// ---------------------------------------------------------------- diagnostics

/// Open documents shadow the files on disk.
struct Overlay<'a> {
    docs: &'a HashMap<String, String>,
    disk: DiskSource,
}

impl Source for Overlay<'_> {
    fn resolve(&self, dir: &str, imp: &str, from: &str) -> Option<(String, String)> {
        let (key, src) = self.disk.resolve(dir, imp, from)?;
        let uri = path_to_uri(&key);
        Some((key, self.docs.get(&uri).cloned().unwrap_or(src)))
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

impl Server {
    fn diagnose(&mut self, uri: &str) -> Vec<(String, J)> {
        let Some(text) = self.docs.get(uri).cloned() else { return vec![] };
        let path = uri_to_path(uri);
        let key = path.canonicalize().map(|p| driver::display_path(&p)).unwrap_or_else(|_| driver::display_path(&path));
        let fs = Overlay { docs: &self.docs, disk: DiskSource { search: project::search_dirs(&path) } };
        let mut errs: Vec<(FireflyError, Vec<(String, String)>)> = Vec::new();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match driver::load_raw(&key, text.clone(), &fs, true) {
            Err((es, srcs)) => (es, srcs, None),
            Ok(l) => {
                let srcs = l.sources.clone();
                crate::check::diag::want_warnings();
                match crate::check::check_program_diagnostics(l.program) {
                    es if es.is_empty() => (vec![], srcs.clone(), Some(srcs)),
                    es => (es, srcs.clone(), Some(srcs)),
                }
            }
        }));
        match res {
            Ok((es, srcs, ok_srcs)) => {
                if let Some(ss) = ok_srcs {
                    self.loaded.insert(uri.to_string(), ss);
                }
                for e in es {
                    errs.push((e, srcs.clone()));
                }
            }
            Err(_) => {
                let e = FireflyError::new(1, 1, "internal compiler error while checking this file");
                errs.push((e, vec![(key.clone(), text.clone())]));
            }
        }
        let mut by_uri: HashMap<String, Vec<J>> = HashMap::new();
        by_uri.insert(uri.to_string(), vec![]);
        let warnings = crate::check::diag::take_warnings();
        let srcs = self.loaded.get(uri).cloned().unwrap_or_default();
        let all = errs.into_iter().map(|(e, s)| (e, s, 1)).chain(warnings.into_iter().map(|e| (e, srcs.clone(), 2)));
        for (e, srcs, severity) in all.collect::<Vec<_>>() {
            let fid = file_of(e.line);
            let (target, line, col) = match srcs.get(fid) {
                Some((k, _)) if k != "<prelude>" && fid != 1 => (if fid == 0 { uri.to_string() } else { path_to_uri(k) }, line_of(e.line), e.col),
                _ => (uri.to_string(), 1, 1),
            };
            let mut fields = vec![("range", range(line, col, 1)), ("severity", n(severity)), ("source", s("firefly")), ("message", s(e.msg.clone()))];
            if let Some(code) = crate::explain::code_for(&e.msg) {
                fields.push(("code", s(code)));
            }
            let d = obj(fields);
            by_uri.entry(target).or_default().push(d);
        }
        let lint = self.lint_diagnostics(uri);
        by_uri.entry(uri.to_string()).or_default().extend(lint);
        by_uri.into_iter().map(|(u, ds)| (u, J::Arr(ds))).collect()
    }

    fn all_syms(&self, uri: &str) -> Vec<Sym> {
        let mut v = Vec::new();
        if let Some(t) = self.docs.get(uri) {
            v.extend(index_text(uri, t, &self.prelude_units));
        }
        if let Some(srcs) = self.loaded.get(uri) {
            for (i, (k, t)) in srcs.iter().enumerate() {
                if i < 2 {
                    continue; // entry (indexed above) and prelude (std_syms)
                }
                let u = path_to_uri(k);
                let text = self.docs.get(&u).cloned().unwrap_or_else(|| t.clone());
                v.extend(index_text(&u, &text, &self.prelude_units));
            }
        }
        v.extend(self.std_syms.iter().cloned());
        v
    }

    /// The file of the module that `qual` (`physics`, `phys`, `game.physics`) names in the
    /// imports of document `uri`.
    fn module_uri(&self, uri: &str, qual: &str) -> Option<String> {
        if qual.is_empty() {
            return None;
        }
        let text = self.docs.get(uri)?;
        let p = parse_items(text, &self.prelude_units)?;
        let imp = p.items.imports.iter().find(|i| match &i.form {
            ast::ImportForm::Module(Some(a)) => a == qual,
            ast::ImportForm::Module(None) => i.path == qual || i.path.rsplit('.').next() == Some(qual),
            _ => false,
        })?;
        let rel = format!("/{}.ffx", imp.path.replace('.', "/"));
        let first = imp.path.split('.').next().unwrap_or("");
        let srcs = self.loaded.get(uri)?;
        let keys: Vec<&String> = srcs.iter().skip(2).map(|(k, _)| k).collect();
        let k = keys
            .iter()
            .find(|k| k.ends_with(&rel))
            .or_else(|| {
                // a package: `import mathx` is mathx/src/lib.ffx, `mathx.v` is mathx/src/v.ffx
                let rest = imp.path.split_once('.').map(|x| x.1.replace('.', "/")).unwrap_or_else(|| "lib".into());
                keys.iter().find(|k| k.contains(&format!("/{first}/")) && k.ends_with(&format!("/{rest}.ffx")))
            })?;
        Some(path_to_uri(k))
    }

    fn lookup(&self, uri: &str, line: usize, ch: usize) -> Option<(Sym, bool)> {
        let text = self.docs.get(uri)?;
        let (word, dot, _) = word_at(text, line, ch);
        if word.is_empty() {
            return None;
        }
        if let Some(found) = self.meant(uri, line, ch) {
            return Some(found);
        }
        if !dot {
            // nearest local declaration above the cursor
            let mut best: Option<(String, u32, String)> = None;
            for l in locals(text) {
                if l.0 == word && l.1 as usize <= line + 1 && best.as_ref().map(|b| l.1 > b.1).unwrap_or(true) {
                    best = Some(l);
                }
            }
            if let Some((name, ln, decl)) = best {
                let col = text.lines().nth(ln as usize - 1).and_then(|l| l.find(&name)).unwrap_or(0) as u32 + 1;
                return Some((Sym { name, kind: 13, sig: decl, doc: String::new(), uri: uri.into(), line: ln, col, container: None }, false));
            }
        }
        let syms = self.all_syms(uri);
        let top = |s: &&Sym| s.container.is_none() || s.container.as_deref() == Some("unit");
        if dot {
            // `module.item`: an item of an imported module
            if let Some(mu) = self.module_uri(uri, &qualifier_at(text, line, ch)) {
                if let Some(p) = syms.iter().filter(|s| s.name == word && s.uri == mu).find(top) {
                    return Some((p.clone(), false));
                }
            }
        }
        let pick = if dot {
            syms.iter().filter(|s| s.name == word && s.container.is_some()).min_by_key(|s| (s.uri != uri) as u8)
        } else {
            syms.iter().filter(|s| s.name == word).filter(top).min_by_key(|s| (s.uri != uri) as u8)
        };
        if let Some(p) = pick {
            return Some((p.clone(), dot));
        }
        if !dot && crate::check::builtin_names().contains(&word.as_str()) {
            return Some((
                Sym { name: word.clone(), kind: K_FUNCTION, sig: format!("{word}(...)"), doc: "Built-in function.".into(), uri: String::new(), line: 0, col: 0, container: None },
                false,
            ));
        }
        None
    }

    /// The declaration the checker found for the name at the cursor.
    fn meant(&self, uri: &str, line: usize, ch: usize) -> Option<(Sym, bool)> {
        let (col, name) = self.name_at(uri, line, ch)?;
        let ix = self.file_index(uri);
        let (u, l, c) = ix.uses.get(&(uri.to_string(), line as u32 + 1, col + 1))?.clone();
        if u == self.std_uri {
            return self.std_syms.iter().find(|y| y.line == l && y.name == name).map(|y| (y.clone(), y.container.is_some()));
        }
        let text = ix.texts.get(&u)?;
        // the item itself, else a variable: its line
        let own = index_text(&u, text, &self.prelude_units).into_iter().find(|y| y.name == name && (y.line == l || y.kind == K_MEMBER) && y.col <= c);
        let mut sym = own.unwrap_or_else(|| Sym { name, kind: 13, sig: src_line(text, l), doc: String::new(), uri: u, line: l, col: c, container: None });
        (sym.line, sym.col) = (l, c);
        let member = sym.container.is_some();
        Some((sym, member))
    }

    fn hover(&self, uri: &str, line: usize, ch: usize) -> J {
        let Some((sym, _)) = self.lookup(uri, line, ch) else { return J::Null };
        let mut md = format!("```firefly\n{}\n```", sym.sig);
        if let Some(c) = &sym.container {
            if c != "unit" {
                md = format!("*{c}*\n{md}");
            } else {
                md.push_str("\nunit of measure");
            }
        }
        if !sym.doc.is_empty() {
            md.push_str("\n\n");
            md.push_str(&sym.doc);
        }
        obj(vec![("contents", obj(vec![("kind", s("markdown")), ("value", s(md))]))])
    }

    fn definition(&self, uri: &str, line: usize, ch: usize) -> J {
        let Some((sym, _)) = self.lookup(uri, line, ch) else { return J::Null };
        if sym.uri.is_empty() {
            return J::Null; // built-in: nothing to jump to
        }
        obj(vec![("uri", s(sym.uri.clone())), ("range", range(sym.line, sym.col, sym.name.len()))])
    }

    fn completion(&self, uri: &str, line: usize, ch: usize) -> J {
        let Some(text) = self.docs.get(uri) else { return J::Arr(vec![]) };
        let (_, dot, prefix) = word_at(text, line, ch);
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        let mut push = |label: &str, kind: i64, detail: String| {
            if label.starts_with(&prefix) && !label.starts_with("__") && seen.insert(label.to_string()) {
                items.push(obj(vec![("label", s(label)), ("kind", n(kind as f64)), ("detail", s(detail))]));
            }
        };
        // LSP CompletionItemKind: 2 method, 3 function, 5 field, 6 variable, 7 class, 14 keyword, 21 constant, 25 type param
        let syms = self.all_syms(uri);
        let module = if dot { self.module_uri(uri, &qualifier_at(text, line, ch)) } else { None };
        if let Some(mu) = module {
            // `module.`: the module's top-level items
            for sy in syms.iter().filter(|s| s.uri == mu && s.container.is_none() && !s.sig.starts_with("private ")) {
                let kind = match sy.kind {
                    K_CLASS | K_STRUCT | K_ENUM | K_INTERFACE => 7,
                    K_CONSTANT => 21,
                    _ => 3,
                };
                push(&sy.name, kind, sy.sig.clone());
            }
        } else if dot {
            for sy in &syms {
                if let Some(c) = &sy.container {
                    let kind = if sy.kind == K_FIELD { 5 } else { 2 };
                    push(&sy.name, kind, format!("{c}: {}", sy.sig));
                }
            }
            for m in ["len", "push", "pop", "get", "set", "contains", "keys", "values", "remove", "insert", "split", "trim", "to_string", "copy", "sort", "map", "filter", "join"] {
                push(m, 2, "built-in method".into());
            }
        } else {
            for (name, _, decl) in locals(text) {
                push(&name, 6, decl);
            }
            for sy in &syms {
                if sy.container.is_none() || sy.container.as_deref() == Some("unit") {
                    let kind = match sy.kind {
                        K_CLASS | K_STRUCT | K_ENUM | K_INTERFACE => 7,
                        K_CONSTANT => 21,
                        _ => 3,
                    };
                    push(&sy.name, kind, sy.sig.clone());
                }
            }
            for b in crate::check::builtin_names() {
                push(b, 3, "built-in".into());
            }
            for k in KEYWORDS {
                push(k, 14, "keyword".into());
            }
            for t in TYPES {
                push(t, 7, "type".into());
            }
        }
        obj(vec![("isIncomplete", J::Bool(false)), ("items", J::Arr(items))])
    }

    fn symbols(&self, uri: &str) -> J {
        let Some(text) = self.docs.get(uri) else { return J::Arr(vec![]) };
        let mut out = Vec::new();
        for sy in index_text(uri, text, &self.prelude_units) {
            let mut fields = vec![
                ("name", s(sy.name.clone())),
                ("kind", n(sy.kind as f64)),
                ("location", obj(vec![("uri", s(uri)), ("range", range(sy.line, sy.col, sy.name.len()))])),
            ];
            if let Some(c) = &sy.container {
                fields.push(("containerName", s(c.clone())));
            }
            out.push(obj(fields));
        }
        J::Arr(out)
    }

    fn format(&self, uri: &str) -> J {
        let Some(text) = self.docs.get(uri) else { return J::Null };
        let f = tools::format_source(text);
        if &f == text {
            return J::Arr(vec![]);
        }
        let lines = text.lines().count() as f64 + 1.0;
        let edit = obj(vec![
            (
                "range",
                obj(vec![
                    ("start", obj(vec![("line", n(0)), ("character", n(0))])),
                    ("end", obj(vec![("line", n(lines)), ("character", n(0))])),
                ]),
            ),
            ("newText", s(f)),
        ]);
        J::Arr(vec![edit])
    }
}

fn std_file() -> (String, String) {
    // in the user's own folder: anybody can write to the system's temporary one
    let dir = match crate::packages::home() {
        Some(h) => h.join("cache").join("lsp"),
        None => crate::scratch::folder("lsp").unwrap_or_default(),
    };
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join(format!("std-{}.ffx", driver::VERSION));
    let _ = std::fs::write(&p, driver::PRELUDE);
    let ps = driver::display_path(&p);
    (path_to_uri(&ps), ps)
}

pub fn run() {
    let (std_uri, _std_path) = std_file();
    let mut prelude_units = HashSet::new();
    if let Ok(toks) = lexer::lex(driver::PRELUDE, 1) {
        if let Ok(toks) = macros::expand(toks) {
            let mut p = parser::Parser::with_units(toks, HashSet::new());
            if p.parse_program().is_ok() {
                prelude_units = p.unit_names().clone();
            }
        }
    }
    let std_syms = index_text(&std_uri, driver::PRELUDE, &prelude_units);
    let mut sv = Server { docs: HashMap::new(), loaded: HashMap::new(), std_uri, std_syms, prelude_units, names: Default::default() };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut shutdown = false;
    while let Some(msg) = read_msg(&mut input) {
        let method = msg.get("method").str().unwrap_or("").to_string();
        let id = msg.get("id").clone();
        let params = msg.get("params").clone();
        let td = params.get("textDocument");
        let uri = td.get("uri").str().unwrap_or("").to_string();
        let pos = params.get("position");
        let (line, ch) = (pos.get("line").num().unwrap_or(0.0) as usize, pos.get("character").num().unwrap_or(0.0) as usize);
        let publish = |sv: &mut Server, out: &mut std::io::StdoutLock, uri: &str| {
            for (u, ds) in sv.diagnose(uri) {
                notify(out, "textDocument/publishDiagnostics", obj(vec![("uri", s(u)), ("diagnostics", ds)]));
            }
        };
        if method.starts_with("textDocument/did") || method.starts_with("workspace/did") {
            sv.names.lock().unwrap().take();
        }
        match method.as_str() {
            "initialize" => {
                let caps = obj(vec![
                    ("textDocumentSync", n(1)),
                    ("hoverProvider", J::Bool(true)),
                    ("definitionProvider", J::Bool(true)),
                    ("documentSymbolProvider", J::Bool(true)),
                    ("documentFormattingProvider", J::Bool(true)),
                    ("completionProvider", obj(vec![("triggerCharacters", J::Arr(vec![s(".")]))])),
                    ("referencesProvider", J::Bool(true)),
                    ("renameProvider", obj(vec![("prepareProvider", J::Bool(true))])),
                    ("documentHighlightProvider", J::Bool(true)),
                    ("codeActionProvider", J::Bool(true)),
                    ("signatureHelpProvider", obj(vec![("triggerCharacters", J::Arr(vec![s("("), s(",")]))])),
                ]);
                respond(
                    &mut out,
                    &id,
                    obj(vec![("capabilities", caps), ("serverInfo", obj(vec![("name", s("firefly")), ("version", s(driver::VERSION))]))]),
                );
            }
            "initialized" | "$/cancelRequest" | "workspace/didChangeConfiguration" => {}
            "shutdown" => {
                shutdown = true;
                respond(&mut out, &id, J::Null);
            }
            "exit" => std::process::exit(if shutdown { 0 } else { 1 }),
            "textDocument/didOpen" => {
                sv.docs.insert(uri.clone(), td.get("text").str().unwrap_or("").to_string());
                publish(&mut sv, &mut out, &uri);
            }
            "textDocument/didChange" => {
                if let Some(t) = params.get("contentChanges").at(0).get("text").str() {
                    sv.docs.insert(uri.clone(), t.to_string());
                }
                publish(&mut sv, &mut out, &uri);
            }
            "textDocument/didSave" => publish(&mut sv, &mut out, &uri),
            "textDocument/didClose" => {
                sv.docs.remove(&uri);
                sv.loaded.remove(&uri);
                notify(&mut out, "textDocument/publishDiagnostics", obj(vec![("uri", s(uri.clone())), ("diagnostics", J::Arr(vec![]))]));
            }
            "textDocument/hover" => {
                let r = sv.hover(&uri, line, ch);
                respond(&mut out, &id, r)
            }
            "textDocument/definition" => {
                let r = sv.definition(&uri, line, ch);
                respond(&mut out, &id, r)
            }
            "textDocument/completion" => {
                let r = sv.completion(&uri, line, ch);
                respond(&mut out, &id, r)
            }
            "textDocument/documentSymbol" => {
                let r = sv.symbols(&uri);
                respond(&mut out, &id, r)
            }
            "textDocument/formatting" => {
                let r = sv.format(&uri);
                respond(&mut out, &id, r)
            }
            "textDocument/references" => {
                let with_decl = !matches!(params.get("context").get("includeDeclaration"), J::Bool(false));
                let r = sv.references(&uri, line, ch, with_decl);
                respond(&mut out, &id, r)
            }
            "textDocument/documentHighlight" => {
                let r = sv.highlights(&uri, line, ch);
                respond(&mut out, &id, r)
            }
            "textDocument/prepareRename" => {
                let found = sv.name_at(&uri, line, ch).ok_or("no name here".to_string()).and_then(|(col, word)| {
                    let ix = sv.project_index(&uri, &sv.docs, Some(&word));
                    sv.rename_places(&ix, &(uri.clone(), line as u32 + 1, col + 1), &word)?;
                    Ok(obj(vec![("range", range(line as u32 + 1, col + 1, word.chars().count())), ("placeholder", s(word))]))
                });
                match found {
                    Ok(r) => respond(&mut out, &id, r),
                    Err(e) => send(&mut out, &obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("error", obj(vec![("code", n(-32803)), ("message", s(e))]))])),
                }
            }
            "textDocument/rename" => {
                let new_name = params.get("newName").str().unwrap_or("").to_string();
                match sv.rename(&uri, line, ch, &new_name) {
                    Ok(r) => respond(&mut out, &id, r),
                    Err(e) => send(&mut out, &obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("error", obj(vec![("code", n(-32803)), ("message", s(e))]))])),
                }
            }
            "textDocument/codeAction" => {
                let r = sv.code_actions(&uri, &params.get("context").get("diagnostics").clone());
                respond(&mut out, &id, r)
            }
            "textDocument/signatureHelp" => {
                let r = sv.signature_help(&uri, line, ch);
                respond(&mut out, &id, r)
            }
            _ => {
                if !id.is_null() {
                    send(
                        &mut out,
                        &obj(vec![
                            ("jsonrpc", s("2.0")),
                            ("id", id),
                            ("error", obj(vec![("code", n(-32601)), ("message", s(format!("unsupported method {method}")))])),
                        ]),
                    );
                }
            }
        }
        let _ = &sv.std_uri;
    }
}

#[allow(dead_code)]
fn _unused(_: &Path) {}

// ---------------------------------------------------------------- references, rename, quick fixes, signature help

/// `.ffx` files of the project that contains `path` (the folder with `firefly.toml`, else the
/// file's own folder), skipping build output.
fn project_files(path: &Path) -> (PathBuf, Vec<PathBuf>) {
    let mut root = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let mut d = root.clone();
    loop {
        if d.join("firefly.toml").is_file() {
            root = d.clone();
            break;
        }
        if !d.pop() {
            break;
        }
    }
    fn walk(p: &Path, out: &mut Vec<PathBuf>, depth: u32) {
        if depth > 8 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let q = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || matches!(name.as_str(), "target" | "build" | "dist" | "node_modules") {
                continue;
            }
            if q.is_dir() {
                walk(&q, out, depth + 1);
            } else if q.extension().is_some_and(|x| x == "ffx") {
                out.push(q);
            }
        }
    }
    let mut files = Vec::new();
    walk(&root, &mut files, 0);
    files.sort();
    (root, files)
}

/// Dotted module name of `file` in a project rooted at `root` (relative to `src/` if present).
fn module_of(root: &Path, file: &Path) -> String {
    let base = if root.join("src").is_dir() && file.starts_with(root.join("src")) { root.join("src") } else { root.to_path_buf() };
    let rel = file.strip_prefix(&base).unwrap_or(file).with_extension("");
    rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join(".")
}

fn lsp_range(l: u32, c: u32, len: usize) -> J {
    range(l + 1, c + 1, len)
}

fn text_edit(l: u32, c: u32, len: usize, new_text: &str) -> J {
    obj(vec![("range", lsp_range(l, c, len)), ("newText", s(new_text.to_string()))])
}

/// A name in a file: address, line and column, both counted from 1.
type Place = (String, u32, u32);

/// What the names of a project mean (see index.rs).
#[derive(Default)]
struct Index {
    uses: HashMap<Place, Place>,
    /// declarations that share one name, as a union-find forest
    up: HashMap<Place, Place>,
    texts: HashMap<String, String>,
    /// the project's own files
    own: HashSet<String>,
    errors: Vec<(String, u32, String)>,
}

/// What checking one program found out.
struct Checked {
    uris: Vec<String>,
    texts: Vec<String>,
    errors: Vec<(String, u32, String)>,
    /// None: it could not be parsed or linked
    found: Option<crate::index::Found>,
}

impl Index {
    /// Add one checked program; the files whose names are known now.
    fn add(&mut self, c: Checked) -> Vec<String> {
        for e in c.errors {
            if !self.errors.contains(&e) {
                self.errors.push(e);
            }
        }
        let Some(found) = c.found else { return vec![] };
        let place = |p: &crate::index::Pos| -> Place { (c.uris[file_of(p.0)].clone(), line_of(p.0), p.1) };
        for (u, d) in &found.uses {
            self.uses.insert(place(u), place(d));
        }
        for (a, b) in &found.same {
            self.join(place(a), place(b));
        }
        for (i, t) in c.texts.into_iter().enumerate().filter(|(i, _)| *i != 1) {
            self.texts.entry(c.uris[i].clone()).or_insert(t);
        }
        c.uris
    }

    fn root(&self, p: &Place) -> Place {
        let mut p = p;
        while let Some(q) = self.up.get(p) {
            p = q;
        }
        p.clone()
    }

    fn join(&mut self, a: Place, b: Place) {
        let (a, b) = (self.root(&a), self.root(&b));
        if a != b {
            self.up.insert(a, b);
        }
    }

    fn group(&self, at: &Place) -> Option<Place> {
        self.uses.get(at).map(|d| self.root(d))
    }

    fn places(&self, group: &Place, with_decl: bool) -> Vec<Place> {
        let mut v: Vec<Place> = self.uses.iter().filter(|(u, d)| (with_decl || u != d) && self.root(d) == *group).map(|(u, _)| u.clone()).collect();
        v.sort();
        v
    }

    /// The file of a declaration in the group that is not one of the project's.
    fn decls_outside(&self, group: &Place) -> Option<String> {
        let all = self.uses.values().chain(self.up.keys()).chain(std::iter::once(group));
        all.filter(|d| !self.own.contains(&d.0) && self.root(d) == *group).map(|d| d.0.clone()).next()
    }

    /// Macros and units of measure have no declaration here: their name wherever nothing else has it.
    fn unresolved(&self, word: &str, units: &HashSet<String>) -> Vec<Place> {
        let named = |t: &String| index_text("", t, units).iter().any(|x| x.name == word && x.container.as_deref().map_or(x.sig.starts_with("macro "), |c| c == "unit"));
        if !self.texts.iter().any(|(u, t)| self.own.contains(u) && named(t)) {
            return vec![];
        }
        let mut v = Vec::new();
        for (u, t) in self.texts.iter().filter(|(u, _)| self.own.contains(*u)) {
            v.extend(crate::index::names(t, 0).into_iter().filter(|(_, w, _)| w == word).map(|(p, _, _)| (u.clone(), p.0, p.1)).filter(|p| !self.uses.contains_key(p)));
        }
        v.sort();
        v
    }
}

fn file_name(uri: &str) -> String {
    uri_to_path(uri).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| uri.to_string())
}

impl Server {
    /// Text of every project file (open editor buffers win over the disk).
    fn project_texts(&self, uri: &str) -> Vec<(String, String)> {
        let (_, files) = project_files(&uri_to_path(uri));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for f in files {
            let u = self.open_uri(&f.canonicalize().map(|p| driver::display_path(&p)).unwrap_or_else(|_| driver::display_path(&f)));
            let t = self.docs.get(&u).cloned().or_else(|| std::fs::read_to_string(&f).ok());
            if let Some(t) = t {
                seen.insert(u.clone());
                out.push((u, t));
            }
        }
        for (u, t) in &self.docs {
            if !seen.contains(u) {
                out.push((u.clone(), t.clone()));
            }
        }
        out
    }

    /// The name at a cursor: its start (0-based column) and spelling.
    fn name_at(&self, uri: &str, line: usize, ch: usize) -> Option<(u32, String)> {
        let (word, _, prefix) = word_at(self.docs.get(uri)?, line, ch);
        (!word.is_empty()).then(|| ((ch.saturating_sub(prefix.chars().count())) as u32, word))
    }

    fn references(&self, uri: &str, line: usize, ch: usize, with_decl: bool) -> J {
        let Some((col, word)) = self.name_at(uri, line, ch) else { return J::Arr(vec![]) };
        let ix = self.project_index(uri, &self.docs, Some(&word));
        let at = (uri.to_string(), line as u32 + 1, col + 1);
        let places = match ix.group(&at) {
            Some(g) => ix.places(&g, with_decl),
            None => ix.unresolved(&word, &self.prelude_units),
        };
        J::Arr(places.iter().map(|(u, l, c)| obj(vec![("uri", s(u.clone())), ("range", range(*l, *c, word.chars().count()))])).collect())
    }

    /// The other places in this file that mean the same.
    fn highlights(&self, uri: &str, line: usize, ch: usize) -> J {
        let Some((col, word)) = self.name_at(uri, line, ch) else { return J::Arr(vec![]) };
        let ix = self.file_index(uri);
        let Some(g) = ix.group(&(uri.to_string(), line as u32 + 1, col + 1)) else { return J::Arr(vec![]) };
        J::Arr(ix.places(&g, true).iter().filter(|p| p.0 == uri).map(|(_, l, c)| obj(vec![("range", range(*l, *c, word.chars().count()))])).collect())
    }

    /// Rename what the name at the cursor means, everywhere in the project. The project is
    /// checked again with the new name first, so a rename never breaks it.
    fn rename(&self, uri: &str, line: usize, ch: usize, new_name: &str) -> Result<J, String> {
        self.docs.get(uri).ok_or("document not open")?;
        let (col, word) = self.name_at(uri, line, ch).ok_or("no name here")?;
        let ok_name = new_name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && new_name.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !ok_name || KEYWORDS.contains(&new_name) || TYPES.contains(&new_name) {
            return Err(format!("'{new_name}' is not a valid name"));
        }
        let at: Place = (uri.to_string(), line as u32 + 1, col + 1);
        let ix = self.project_index(uri, &self.docs, Some(&word));
        let places = self.rename_places(&ix, &at, &word)?;
        let texts: HashMap<String, String> = ix.texts.clone();
        let mut changes: Vec<(String, Vec<J>)> = Vec::new();
        let mut docs = self.docs.clone();
        let len = word.chars().count();
        // where each renamed place ends up (names before it on its line move it)
        let mut moved: HashSet<Place> = HashSet::new();
        let mut now = at.clone();
        for (u, text) in &texts {
            let mut mine: Vec<(u32, u32)> = places.iter().filter(|p| p.0 == *u).map(|p| (p.1, p.2)).collect();
            if mine.is_empty() {
                continue;
            }
            mine.sort();
            let mut lines: Vec<Vec<char>> = text.split('\n').map(|l| l.chars().collect()).collect();
            let shift = new_name.chars().count() as i64 - len as i64;
            for (i, (l, c)) in mine.iter().enumerate() {
                let earlier = mine[..i].iter().filter(|m| m.0 == *l).count() as i64;
                let place = (u.clone(), *l, (*c as i64 + shift * earlier) as u32);
                if at == (u.clone(), *l, *c) {
                    now = place.clone();
                }
                moved.insert(place);
            }
            for (l, c) in mine.iter().rev() {
                let row = &mut lines[*l as usize - 1];
                row.splice(*c as usize - 1..*c as usize - 1 + len, new_name.chars());
            }
            docs.insert(u.clone(), lines.iter().map(|l| l.iter().collect::<String>()).collect::<Vec<_>>().join("\n"));
            changes.push((u.clone(), mine.iter().map(|(l, c)| obj(vec![("range", range(*l, *c, len)), ("newText", s(new_name.to_string()))])).collect()));
        }
        let after = self.project_index(uri, &docs, None);
        let key = |e: &(String, u32, String)| (e.0.clone(), e.1);
        let old: HashSet<(String, u32)> = ix.errors.iter().map(key).collect();
        let in_changed = |e: &&(String, u32, String)| !old.contains(&key(e)) && (places.iter().any(|p| p.0 == e.0) || e.2.contains(&word) || e.2.contains(new_name));
        if let Some((u, l, msg)) = after.errors.iter().find(in_changed) {
            return Err(format!("renaming to '{new_name}' would break {}:{l}: {msg}", file_name(u)));
        }
        if let Some(g) = after.group(&now) {
            let got: HashSet<Place> = after.places(&g, true).into_iter().collect();
            if let Some((u, l, _)) = got.symmetric_difference(&moved).min() {
                return Err(format!("'{new_name}' already means something else at {}:{l}", file_name(u)));
            }
        }
        changes.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(obj(vec![("changes", obj(changes.iter().map(|(u, e)| (u.as_str(), J::Arr(e.clone()))).collect()))]))
    }

    /// The places a rename of `word` at `at` has to change, or why it can't be renamed.
    fn rename_places(&self, ix: &Index, at: &Place, word: &str) -> Result<Vec<Place>, String> {
        let foreign = || format!("'{word}' is not defined in this project (built-in or standard library names cannot be renamed)");
        let Some(g) = ix.group(at) else {
            let places = ix.unresolved(word, &self.prelude_units);
            if !places.is_empty() {
                return Ok(places);
            }
            if KEYWORDS.contains(&word) || SOFT.contains(&word) {
                return Err(format!("'{word}' is part of the language"));
            }
            return Err(match ix.errors.iter().find(|e| e.0 == at.0) {
                Some((_, l, msg)) => format!("fix the errors in this file first (line {l}: {msg})"),
                None if TYPES.contains(&word) || self.std_syms.iter().any(|x| x.name == word) || crate::check::builtin_names().contains(&word) => foreign(),
                None if ix.texts.get(&at.0).is_some_and(|t| t.lines().any(|l| l.trim_start().starts_with("import ") && l.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == word))) => {
                    format!("'{word}' is a module: rename its file and the imports of it")
                }
                None => format!("Firefly can't tell what '{word}' refers to here"),
            });
        };
        if let Some(d) = ix.decls_outside(&g) {
            return Err(if d == self.std_uri {
                format!("'{word}' comes from the standard library (or replaces a method of it) and cannot be renamed")
            } else {
                format!("'{word}' comes from {}, which is outside this project", file_name(&d))
            });
        }
        let places = ix.places(&g, true);
        // a file with errors may use the name in a way nobody can see yet
        for (u, text) in &ix.texts {
            let Some((_, l, msg)) = ix.errors.iter().find(|e| e.0 == *u) else { continue };
            let hidden = crate::index::names(text, 0).into_iter().any(|(p, w, _)| w == word && !ix.uses.contains_key(&(u.clone(), p.0, p.1)));
            if hidden {
                return Err(format!("{}:{l} has an error, so some uses of '{word}' there can't be told apart; fix it first: {msg}", file_name(u)));
            }
        }
        Ok(places)
    }

    /// Check one file (with `docs` in place of what is on disk) and learn its names.
    fn check_names(&self, uri: &str, text: &str, docs: &HashMap<String, String>) -> Option<Checked> {
        let path = uri_to_path(uri);
        let key = path.canonicalize().map(|p| driver::display_path(&p)).unwrap_or_else(|_| driver::display_path(&path));
        let fs = Overlay { docs, disk: DiskSource { search: project::search_dirs(&path) } };
        let run = || -> (Vec<FireflyError>, Vec<(String, String)>, Option<crate::index::Found>) {
            crate::index::record(|| match driver::load_raw(&key, text.to_string(), &fs, false) {
                Err((es, srcs)) => (es, srcs, None),
                Ok(l) => {
                    let es = crate::check::check_program_diagnostics(l.program);
                    let found = crate::index::finish(&l.sources);
                    (es, l.sources, Some(found))
                }
            })
        };
        let (errs, srcs, found) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).ok()?;
        let uris: Vec<String> = srcs.iter().enumerate().map(|(i, (k, _))| if i == 0 { uri.to_string() } else if i == 1 { self.std_uri.clone() } else { self.open_uri(k) }).collect();
        let errors = errs.into_iter().map(|e| (uris.get(file_of(e.line)).cloned().unwrap_or_else(|| uri.to_string()), line_of(e.line), e.msg)).collect();
        Some(Checked { uris, texts: srcs.into_iter().map(|x| x.1).collect(), errors, found })
    }

    /// The address the editor knows a file by.
    fn open_uri(&self, key: &str) -> String {
        let u = path_to_uri(key);
        if self.docs.contains_key(&u) {
            return u;
        }
        let same = |d: &&String| uri_to_path(d).canonicalize().is_ok_and(|p| driver::display_path(&p) == key);
        self.docs.keys().find(same).cloned().unwrap_or(u)
    }

    /// The names of one file and what it imports.
    fn file_index(&self, uri: &str) -> std::sync::Arc<Index> {
        if let Some((_, ix)) = self.names.lock().unwrap().as_ref().filter(|x| x.0 == uri) {
            return ix.clone();
        }
        let mut ix = Index::default();
        if let Some(t) = self.docs.get(uri) {
            if let Some(c) = self.check_names(uri, t, &self.docs) {
                ix.add(c);
            }
        }
        let ix = std::sync::Arc::new(ix);
        *self.names.lock().unwrap() = Some((uri.to_string(), ix.clone()));
        ix
    }

    /// The names of the project of `uri`. With `word`, only files that contain it are looked at.
    fn project_index(&self, uri: &str, docs: &HashMap<String, String>, word: Option<&str>) -> Index {
        let mut ix = Index::default();
        let mut texts = self.project_texts(uri);
        ix.own = texts.iter().map(|t| t.0.clone()).collect();
        for (u, t) in texts.iter_mut() {
            if let Some(d) = docs.get(u) {
                *t = d.clone();
            }
            ix.texts.insert(u.clone(), t.clone());
        }
        // programs first: checking one covers the files it imports
        let imports: Vec<String> = texts.iter().flat_map(|(_, t)| t.lines()).filter(|l| l.trim_start().starts_with("import ")).map(|l| l.to_string()).collect();
        let imported = |u: &str| {
            let stem = file_name(u);
            let stem = stem.trim_end_matches(".ffx");
            imports.iter().any(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == stem))
        };
        let mut todo: Vec<(bool, String, String)> = texts.into_iter().filter(|(u, t)| u == uri || word.map_or(true, |w| t.contains(w))).map(|(u, t)| (u != uri && imported(&u), u, t)).collect();
        todo.sort_by_key(|x| (x.0, x.1 != uri));
        let mut seen: HashSet<String> = HashSet::new();
        let at_once = std::thread::available_parallelism().map_or(2, |n| n.get());
        while !todo.is_empty() {
            let now: Vec<_> = todo.drain(..at_once.min(todo.len())).filter(|x| !seen.contains(&x.1)).collect();
            let done: Vec<Option<Checked>> = std::thread::scope(|sc| {
                let runs: Vec<_> = now.iter().map(|(_, u, t)| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(sc, move || self.check_names(u, t, docs))).collect();
                runs.into_iter().map(|h| h.ok().and_then(|h| h.join().ok()).flatten()).collect()
            });
            for c in done.into_iter().flatten() {
                seen.extend(ix.add(c));
            }
        }
        ix.errors.retain(|e| ix.own.contains(&e.0));
        ix
    }

    /// Lint warnings for an open document, as LSP diagnostics (severity 2).
    fn lint_diagnostics(&self, uri: &str) -> Vec<J> {
        let Some(text) = self.docs.get(uri) else { return vec![] };
        let Ok(ws) = crate::lint::lint_source(text) else { return vec![] };
        ws.into_iter()
            .map(|w| {
                obj(vec![
                    ("range", range(w.line, w.col, 1)),
                    ("severity", n(2)),
                    ("code", s(w.code)),
                    ("source", s("firefly lint")),
                    ("message", s(w.msg)),
                ])
            })
            .collect()
    }

    /// Quick fixes for the diagnostics at a position.
    fn code_actions(&self, uri: &str, diags: &J) -> J {
        let Some(text) = self.docs.get(uri) else { return J::Arr(vec![]) };
        let mut actions: Vec<J> = Vec::new();
        let action = |title: String, edits: Vec<J>, d: &J| {
            obj(vec![
                ("title", s(title)),
                ("kind", s("quickfix")),
                ("diagnostics", J::Arr(vec![d.clone()])),
                ("edit", obj(vec![("changes", obj(vec![(uri, J::Arr(edits))]))])),
            ])
        };
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while !diags.at(i).is_null() {
            let d = diags.at(i).clone();
            i += 1;
            let msg = d.get("message").str().unwrap_or("").to_string();
            let start = d.get("range").get("start");
            let (l, c) = (start.get("line").num().unwrap_or(0.0) as usize, start.get("character").num().unwrap_or(0.0) as usize);
            let (word, _, _) = word_at(text, l, c + 1);
            // "(did you mean `x`?)"
            if let Some(p) = msg.find("(did you mean `") {
                let rest = &msg[p + 15..];
                if let Some(e) = rest.find('`') {
                    let sug = &rest[..e];
                    let lt = lines.get(l).copied().unwrap_or("");
                    let cs: Vec<char> = lt.chars().collect();
                    let mut a = c.min(cs.len());
                    while a > 0 && (cs[a - 1].is_alphanumeric() || cs[a - 1] == '_') {
                        a -= 1;
                    }
                    actions.push(action(format!("Change to `{sug}`"), vec![text_edit(l as u32, a as u32, word.chars().count(), sug)], &d));
                }
            }
            // unknown name defined in another module of the project: add an import
            let undefined = ["undefined variable '", "undefined function '", "unknown type '"].iter().find_map(|k| msg.find(k).map(|p| p + k.len()));
            if let Some(p) = undefined {
                let name: String = msg[p..].chars().take_while(|ch| *ch != '\'').collect();
                let here = uri_to_path(uri);
                let (root, files) = project_files(&here);
                for f in files {
                    if f == here {
                        continue;
                    }
                    let Ok(t) = std::fs::read_to_string(&f) else { continue };
                    let defines = index_text("", &t, &self.prelude_units).iter().any(|sy| sy.name == name && sy.container.is_none());
                    if defines {
                        let m = module_of(&root, &f);
                        // after the last import line, else at the top
                        let at = lines.iter().rposition(|x| x.trim_start().starts_with("import ")).map(|k| k + 1).unwrap_or(0);
                        actions.push(action(format!("Import `{name}` from {m}"), vec![text_edit(at as u32, 0, 0, &format!("import {m}.{{{name}}}\n"))], &d));
                    }
                }
            }
            // linter fixes
            match d.get("code").str() {
                Some("L001") => {
                    let lt = lines.get(l).copied().unwrap_or("");
                    let cs: Vec<char> = lt.chars().collect();
                    let mut e = c + 3;
                    while e < cs.len() && cs[e] == ' ' {
                        e += 1;
                    }
                    actions.push(action("Remove `new`".into(), vec![text_edit(l as u32, c as u32, e - c, "")], &d));
                }
                Some("L002") => {
                    // "variable `x` is never used": rename the declaration to `_x`
                    let var: String = msg.split('`').nth(1).unwrap_or("").to_string();
                    if let Some(lt) = lines.get(l) {
                        let cs: Vec<char> = lt.chars().collect();
                        let vc: Vec<char> = var.chars().collect();
                        let at = (c..cs.len()).find(|&k| {
                            cs[k..].starts_with(&vc) && (k == 0 || !(cs[k - 1].is_alphanumeric() || cs[k - 1] == '_')) && cs.get(k + vc.len()).map_or(true, |x| !(x.is_alphanumeric() || *x == '_'))
                        });
                        if let (Some(at), false) = (at, var.is_empty()) {
                            actions.push(action(format!("Rename to `_{var}` (mark as intentionally unused)"), vec![text_edit(l as u32, at as u32, 0, "_")], &d));
                        }
                    }
                }
                Some("L007") => {
                    if let Ok((new_text, k)) = crate::upgrade::upgrade_source(text) {
                        if k > 0 {
                            let whole = obj(vec![("range", obj(vec![("start", obj(vec![("line", n(0)), ("character", n(0))])), ("end", obj(vec![("line", n(lines.len() as f64 + 1.0)), ("character", n(0))]))])), ("newText", s(new_text))]);
                            actions.push(action("Upgrade this file to the current syntax".into(), vec![whole], &d));
                        }
                    }
                }
                _ => {}
            }
        }
        J::Arr(actions)
    }

    /// Parameter hints inside a call: `name(` ... cursor.
    fn signature_help(&self, uri: &str, line: usize, ch: usize) -> J {
        let Some(text) = self.docs.get(uri) else { return J::Null };
        let Some(lt) = text.lines().nth(line) else { return J::Null };
        let cs: Vec<char> = lt.chars().collect();
        let mut k = ch.min(cs.len());
        let (mut depth, mut commas) = (0i32, 0);
        while k > 0 {
            k -= 1;
            match cs[k] {
                ')' | ']' => depth += 1,
                '(' | '[' if depth > 0 => depth -= 1,
                '(' => break,
                ',' if depth == 0 => commas += 1,
                _ => {}
            }
            if k == 0 {
                return J::Null;
            }
        }
        if cs.get(k) != Some(&'(') {
            return J::Null;
        }
        let mut b = k;
        while b > 0 && cs[b - 1] == ' ' {
            b -= 1;
        }
        let mut a = b;
        while a > 0 && (cs[a - 1].is_alphanumeric() || cs[a - 1] == '_') {
            a -= 1;
        }
        let name: String = cs[a..b].iter().collect();
        if name.is_empty() {
            return J::Null;
        }
        let mut all = self.all_syms(uri);
        // also the project's files directly (this one may not parse while a call is being typed)
        for (u, t) in self.project_texts(uri) {
            if u != uri {
                all.extend(index_text(&u, &t, &self.prelude_units));
            }
        }
        let mut cands: Vec<Sym> = all.into_iter().filter(|sy| sy.name == name && matches!(sy.kind, 6 | 9 | 12) && sy.sig.contains('(')).collect();
        cands.dedup_by(|a, b| a.sig == b.sig);
        // the project's own definitions first, then the standard library's
        cands.sort_by_key(|sy| (sy.uri == self.std_uri) as u8);
        let sigs: Vec<J> = cands
            .into_iter()
            .take(6)
            .map(|sy| {
                // the signature up to the `)` closing the parameter list (no body)
                let mut depth = 0;
                let mut end = sy.sig.len();
                for (k, ch) in sy.sig.char_indices() {
                    match ch {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                end = k + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let label = sy.sig[..end].trim().to_string();
                let inside = label.split_once('(').map(|x| x.1).unwrap_or("").rsplit_once(')').map(|x| x.0).unwrap_or("");
                let params: Vec<J> = if inside.trim().is_empty() { vec![] } else { inside.split(',').map(|p| obj(vec![("label", s(p.trim().to_string()))])).collect() };
                obj(vec![("label", s(label.clone())), ("documentation", s(sy.doc.clone())), ("parameters", J::Arr(params))])
            })
            .collect();
        if sigs.is_empty() {
            return J::Null;
        }
        obj(vec![("signatures", J::Arr(sigs)), ("activeSignature", n(0)), ("activeParameter", n(commas as f64))])
    }
}
