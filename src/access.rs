//! What a program or package can reach: files, the network, other programs and so on.

use crate::error::{FireflyError, Result};
use std::collections::{HashMap, HashSet};

/// `unsafe`, `extern`, `link` and `asm` get around every check of the runtime, so a program that
/// runs with limits (rt/src/allow.rs) may not have them.
pub fn raw_code(line: u32, col: u32, what: &str) -> Result<()> {
    if line >> 20 == 1 || firefly_rt::allow::raw() {
        return Ok(());
    }
    Err(FireflyError::new(line, col, format!("{what} is not allowed in a program that runs with limits, as it could get around them; `--allow-unsafe` allows it, and then the limits protect from mistakes only")))
}

/// What code can reach, as bits.
pub const FILES: u8 = 1;
pub const NETWORK: u8 = 2;
pub const PROGRAMS: u8 = 4;
pub const ENVIRONMENT: u8 = 8;
pub const RAW: u8 = 16;

/// Each kind of access as it is shown to people.
pub const KINDS: [(u8, &str); 5] = [
    (FILES, "files on this computer"),
    (NETWORK, "the network"),
    (PROGRAMS, "other programs"),
    (ENVIRONMENT, "environment variables"),
    (RAW, "raw memory and C code, which no limit stops"),
];

/// One place in a package that names something with access.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub kind: u8,
    pub word: String,
    pub file: String,
    pub line: u32,
}

/// The built-in functions that leave the program. Those that go on with something already open
/// (`__file_read`, `__net_write`) are not among them: somebody had to open it.
const BUILTIN: [(&str, u8); 28] = [
    ("file_exists", FILES),
    ("__read_file", FILES),
    ("__write_file", FILES),
    ("__fs_change", FILES),
    ("__fs_list", FILES),
    ("__fs_info", FILES),
    ("__fs_set_mode", FILES),
    ("__file_open", FILES),
    ("__asset_read", FILES),
    ("__db_open", FILES),
    ("__srv_tls", FILES),
    ("__net_listen", NETWORK),
    ("__net_connect", NETWORK),
    ("__net_lookup", NETWORK),
    ("__net_udp_bind", NETWORK),
    ("__http_fetch", NETWORK),
    ("__http_open", NETWORK),
    ("__fetch_start", NETWORK),
    ("__wsc_open", NETWORK),
    ("__sql_connect", NETWORK),
    ("__proc_start", PROGRAMS),
    ("__proc_run", PROGRAMS),
    ("env", ENVIRONMENT),
    ("__fs_path", FILES),
    ("__gfx_texture_load", FILES),
    ("__gfx_texture_reload", FILES),
    ("__gfx_font_load", FILES),
    ("__audio_load", FILES),
];

/// A function or method of the standard library, or the fields of a class.
#[derive(Default)]
struct Def<'a> {
    name: &'a str,
    /// the class it belongs to
    class: Option<usize>,
    field: bool,
    /// the words before its body
    head: Vec<&'a str>,
    body: Vec<&'a str>,
    /// what it can reach
    kinds: u8,
}

#[derive(Default)]
struct Class<'a> {
    name: &'a str,
    /// everything after the name, up to the body
    parents: Vec<&'a str>,
    members: Vec<usize>,
}

/// The standard library as far as it matters here. Looks at words and not at meaning, so it may
/// see too much, but not too little.
pub struct Library<'a> {
    defs: Vec<Def<'a>>,
    classes: Vec<Class<'a>>,
    functions: HashMap<&'a str, Vec<usize>>,
    by_name: HashMap<&'a str, usize>,
}

impl<'a> Library<'a> {
    pub fn new(parts: &[(&'a str, &'a str)]) -> Self {
        let mut lib = Library { defs: Vec::new(), classes: Vec::new(), functions: HashMap::new(), by_name: HashMap::new() };
        for n in BUILTIN {
            lib.functions.entry(n.0).or_default().push(lib.defs.len());
            lib.defs.push(Def { name: n.0, kinds: n.1, ..Def::default() });
        }
        for (_, text) in parts {
            lib.read(text);
        }
        let calls: Vec<Vec<usize>> = lib.defs.iter().map(|d| lib.calls(d.head.iter().chain(&d.body).copied(), d.class)).collect();
        loop {
            let mut changed = false;
            for (i, to) in calls.iter().enumerate() {
                let now = to.iter().fold(lib.defs[i].kinds, |k, &t| k | lib.defs[t].kinds);
                changed |= now != lib.defs[i].kinds;
                lib.defs[i].kinds = now;
            }
            if !changed {
                return lib;
            }
        }
    }

    /// The library is written in one way: what stands at the start of a line begins a definition,
    /// and what stands four spaces in begins a member.
    fn read(&mut self, text: &'a str) {
        use crate::stdlib::{defined_on, words};
        let mut class = None;
        let mut in_impl = false;
        let mut at: Option<usize> = None;
        for line in text.lines() {
            // (`//` inside a text cuts off nothing but text)
            let code = line.split("//").next().unwrap_or("");
            let start = |c: Option<&u8>| c.is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_');
            let b = code.as_bytes();
            let top = start(b.first());
            let member = (class.is_some() || in_impl) && b.starts_with(b"    ") && start(b.get(4));
            if !top && !member {
                if let Some(d) = at {
                    self.defs[d].body.extend(words(code));
                }
                continue;
            }
            let (head, body) = code.split_once(['{', '=']).unwrap_or((code, ""));
            let kind = words(head).find(|w| !matches!(*w, "data" | "value" | "abstract" | "sealed" | "open" | "final"));
            if top {
                (class, in_impl) = (None, kind == Some("impl"));
                if matches!(kind, Some("class" | "struct" | "interface")) {
                    let Some(name) = defined_on(line).first().copied() else { continue };
                    class = Some(self.classes.len());
                    self.by_name.insert(name, self.classes.len());
                    self.classes.push(Class { name, parents: words(head).filter(|w| *w != name).collect(), members: Vec::new() });
                }
                if in_impl {
                    continue;
                }
            }
            // `Point(int x) {` is the constructor, `int x = 1` a field: both run when one is made
            let field = class.is_some() && !head.contains('(');
            let name = match class {
                Some(c) if field => self.classes[c].name,
                _ => defined_on(code.trim_start()).first().copied().unwrap_or(""),
            };
            let i = self.defs.len();
            self.defs.push(Def { name, class, field, head: words(head).collect(), body: words(body).collect(), kinds: 0 });
            match class {
                Some(c) => self.classes[c].members.push(i),
                None => self.functions.entry(name).or_default().push(i),
            }
            at = Some(i);
        }
    }

    /// The definitions that code with these words may call. A method counts when the code can have
    /// an object of its class: it names the class, or something that has to do with it.
    fn calls<'b>(&self, words: impl Iterator<Item = &'b str>, class: Option<usize>) -> Vec<usize> {
        let words: HashSet<&str> = words.collect();
        let mut out: HashSet<usize> = HashSet::new();
        let mut seen: HashSet<usize> = class.into_iter().collect();
        let mut fresh: Vec<usize> = seen.iter().copied().collect();
        let name = |w: &str, seen: &mut HashSet<usize>, fresh: &mut Vec<usize>| {
            if let Some(&c) = self.by_name.get(w) {
                if seen.insert(c) {
                    fresh.push(c);
                }
            }
        };
        for w in &words {
            name(w, &mut seen, &mut fresh);
            for &f in self.functions.get(w).into_iter().flatten() {
                out.insert(f);
                self.defs[f].head.iter().for_each(|w| name(w, &mut seen, &mut fresh));
            }
        }
        while let Some(c) = fresh.pop() {
            let me = &self.classes[c];
            me.parents.iter().for_each(|w| name(w, &mut seen, &mut fresh));
            for (i, sub) in self.classes.iter().enumerate() {
                if sub.parents.contains(&me.name) && seen.insert(i) {
                    fresh.push(i);
                }
            }
            for &m in &me.members {
                let d = &self.defs[m];
                let named = words.contains(d.name) && {
                    out.insert(m);
                    !d.field
                };
                // (a field runs when an object is made, and leads to another one when it is used)
                if named || d.field && d.head.iter().any(|w| words.contains(w) && !self.by_name.contains_key(w)) {
                    d.head.iter().for_each(|w| name(w, &mut seen, &mut fresh));
                }
            }
        }
        out.into_iter().collect()
    }

    /// What the files of a package reach: the first place of each name.
    pub fn uses(&self, files: &[(String, String)]) -> Vec<Use> {
        let mut found: Vec<(String, String, u32, bool)> = Vec::new(); // word, file, line, raw
        for (file, text) in files {
            read_words(file, text, 0, &mut found);
        }
        let mut out: Vec<Use> = Vec::new();
        let mut add = |kinds: u8, at: &(String, String, u32, bool), word: String| {
            for (kind, _) in KINDS {
                if kinds & kind != 0 && !out.iter().any(|u| u.kind == kind && u.word == word) {
                    out.push(Use { kind, word: word.clone(), file: at.1.clone(), line: at.2 });
                }
            }
        };
        for at in found.iter().filter(|f| f.3) {
            add(RAW, at, at.0.clone());
        }
        for c in self.calls(found.iter().map(|f| f.0.as_str()), None) {
            let d = &self.defs[c];
            if d.kinds != 0 {
                let at = found.iter().find(|f| f.0 == d.name).unwrap();
                let class = d.class.map(|c| self.classes[c].name).filter(|c| *c != d.name);
                add(d.kinds, at, class.map_or(d.name.to_string(), |c| format!("{c}.{}", d.name)));
            }
        }
        out.sort_by(|a, b| (a.kind, &a.file, a.line, &a.word).cmp(&(b.kind, &b.file, b.line, &b.word)));
        out
    }
}

/// The names in a source text, with their places, and whether they begin raw code.
fn read_words(file: &str, text: &str, first: u32, out: &mut Vec<(String, String, u32, bool)>) {
    use crate::lexer::{InterpTok, Tok};
    let Ok(toks) = crate::lexer::lex(text, 0) else {
        // it will not compile either, unless this Firefly is older than the package
        for (i, l) in text.lines().enumerate() {
            out.extend(crate::stdlib::words(l).map(|w| (w.to_string(), file.to_string(), first + i as u32 + 1, matches!(w, "unsafe" | "extern"))));
        }
        return;
    };
    for (i, t) in toks.iter().enumerate() {
        let line = first + t.line;
        match &t.tok {
            Tok::Ident(w) => {
                let next = toks.get(i + 1).map(|t| &t.tok);
                let raw = match w.as_str() {
                    "unsafe" => matches!(next, Some(Tok::LBrace)),
                    "extern" => !matches!(next, Some(Tok::Assign | Tok::Dot | Tok::LParen | Tok::Comma | Tok::KwStruct)),
                    "link" => matches!(next, Some(Tok::Str(_))),
                    "asm" | "asm_int" | "asm_float" => matches!(next, Some(Tok::LParen)),
                    _ => false,
                };
                out.push((w.clone(), file.to_string(), line, raw));
            }
            Tok::Interp(parts) => {
                for p in parts {
                    if let InterpTok::Expr { src, .. } = p {
                        read_words(file, src, line - 1, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// What the files of a package reach. Its tests and examples do not run in the programs that use it.
pub fn of_package<'a>(files: impl Iterator<Item = (&'a String, &'a Vec<u8>)>) -> Vec<Use> {
    let code: Vec<(String, String)> = files
        .filter(|(n, _)| n.ends_with(".ffx") && !["tests/", "benches/", "examples/"].iter().any(|d| n.starts_with(d)))
        .map(|(n, t)| (n.clone(), String::from_utf8_lossy(t).into_owned()))
        .collect();
    if code.is_empty() {
        return Vec::new();
    }
    Library::new(&crate::driver::std_parts()).uses(&code)
}

pub fn kinds(uses: &[Use]) -> u8 {
    uses.iter().fold(0, |k, u| k | u.kind)
}

/// One line for each kind of access in `only`, with the names behind it.
pub fn show(uses: &[Use], only: u8, all: bool) -> String {
    const SHOWN: usize = 4;
    let mut out = String::new();
    for (kind, title) in KINDS.iter().filter(|k| only & k.0 != 0) {
        let of: Vec<&Use> = uses.iter().filter(|u| u.kind == *kind).collect();
        if of.is_empty() {
            continue;
        }
        let n = if all { of.len() } else { SHOWN.min(of.len()) };
        let mut names: Vec<String> = of[..n].iter().map(|u| if all { format!("{} ({}:{})", u.word, u.file, u.line) } else { u.word.clone() }).collect();
        if of.len() > n {
            names.push(format!("{} more", of.len() - n));
        }
        out.push_str(&format!("  {title}: {}\n", names.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uses(text: &str) -> Vec<(u8, String)> {
        let f = ("src/lib.ffx".to_string(), text.as_bytes().to_vec());
        of_package([(&f.0, &f.1)].into_iter()).into_iter().map(|u| (u.kind, u.word)).collect()
    }

    #[test]
    fn every_way_out_is_known() {
        for (n, _) in BUILTIN {
            assert!(crate::check::is_builtin(n), "{n} is no built-in function any more");
        }
    }

    #[test]
    fn packages() {
        for (text, want) in [
            ("int add(int a, int b) { return a + b }", vec![]),
            ("string f() throws { return read_file(\"x\") }", vec![(FILES, "read_file")]),
            // a word in a text or comment is no call, but one in the braces of a text is
            ("// read_file\nstring f() { return \"read_file env\" }", vec![]),
            ("string f() { return \"{env(\"X\")}\" }", vec![(ENVIRONMENT, "env")]),
            ("void f() { Command(\"rm\").run() }", vec![(PROGRAMS, "Command.run")]),
            // the object comes from a function of the library, and its class is not named
            ("void f() { HttpClient.new().download(\"a\", \"b\") }", vec![(FILES, "HttpClient.download"), (ENVIRONMENT, "HttpClient.download")]),
            ("class C { void run() {} }\nvoid f(C c) { c.run() }", vec![]),
            ("string s(Response r) { return r.body }", vec![]),
            ("unsafe { }", vec![(RAW, "unsafe")]),
            ("extern int abs(int x)", vec![(RAW, "extern")]),
            ("extern struct P { int x }", vec![]),
            ("link \"m\"", vec![(RAW, "link")]),
            ("int link = 1\nint f() { return link }", vec![]),
        ] {
            let want: Vec<(u8, String)> = want.into_iter().map(|(k, w)| (k, w.to_string())).collect();
            let got = uses(text);
            assert!(want.iter().all(|w| got.contains(w)) && want.is_empty() == got.is_empty(), "{text}: {got:?}");
        }
    }

    #[test]
    fn library_names() {
        let parts = crate::driver::std_parts();
        let l = Library::new(&parts);
        let of = |class: &str, name: &str| {
            let d = l.defs.iter().filter(|d| d.name == name && d.class.map_or("", |c| l.classes[c].name) == class);
            d.fold(0, |k, d| k | d.kinds)
        };
        for (class, name, kinds) in [
            ("", "read_file", FILES), ("", "write_file", FILES), ("File", "open", FILES), ("", "list_dir", FILES), ("", "asset_text", FILES), ("Db", "open", FILES | NETWORK),
            ("", "http_get", NETWORK), ("Server", "listen", NETWORK), ("TcpConnection", "connect", NETWORK), ("UdpSocket", "bind", NETWORK), ("", "ws_connect", NETWORK), ("", "fetch", NETWORK),
            ("", "run_program", PROGRAMS), ("Command", "start", PROGRAMS), ("Command", "show", PROGRAMS),
        ] {
            assert_eq!(of(class, name) & kinds, kinds, "{class}.{name}");
        }
        for (class, name) in [("", "print"), ("", "parse_json"), ("", "sleep_ms"), ("Response", "json"), ("Channel", "send"), ("", "sha256")] {
            assert_eq!(of(class, name), 0, "{class}.{name}");
        }
    }
}
