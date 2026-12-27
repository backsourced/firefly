//! What each step of the compiler makes of a file, to compare the steps written in Firefly (selfhost/)
//! with those written in Rust. In the order of the steps:
//!
//! * `emit-tokens FILES`, `emit-syntax FILES`: words and syntax tree of single files, see below
//! * `emit-linked FILE`: the syntax tree of the whole program, every name resolved, one item a line
//! * `emit-checked FILE`: the program with all types, in the format of ir.rs, before anything is simplified
//! * `emit-ir FILE [-o OUT]`: the same when it goes to the back end; `firefly run` and `build` accept it
//! * `emit-messages FILES`: all errors and warnings, as `firefly check` shows them
//!
//! `firefly emit-tokens FILES` / `firefly emit-syntax FILES`: what the first two steps of the compiler
//! make of a file, to compare them with those written in Firefly (selfhost/, tests/selfhost.sh).
//!
//! The syntax tree is Rust's `{:?}` without the names of the fields, which a value of an enum doesn't
//! have in Firefly: `Call { callee: x, args: [] }` is `Call(x, [])`.

use crate::error::FireflyError;
use crate::{driver, lexer, macros, parser};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Mutex;

/// `firefly time-syntax ROUNDS FILES`: how long the two steps take, as `selfhost/main.ffx time` says it.
pub fn time(args: &[String]) -> Result<String, String> {
    let rounds: usize = args.first().and_then(|n| n.parse().ok()).ok_or("use: time-syntax ROUNDS FILES")?;
    let read = |f: &String| std::fs::read_to_string(f).map_err(|e| format!("cannot read '{f}': {e}"));
    let texts = args[1..].iter().map(read).collect::<Result<Vec<_>, _>>()?;
    let mut best = [f64::MAX; 2];
    let mut n = 0;
    for _ in 0..rounds {
        let start = std::time::Instant::now();
        let toks: Vec<_> = texts.iter().map(|t| lexer::lex(t, 0).map_err(|e| e.msg)).collect::<Result<_, _>>()?;
        let middle = std::time::Instant::now();
        n = toks.iter().map(|t| t.len()).sum();
        for t in toks {
            parser::Parser::new(macros::expand(t).map_err(|e| e.msg)?).parse_program().map_err(|e| e.msg)?;
        }
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
        best = [best[0].min(ms(middle - start)), best[1].min(ms(middle.elapsed()))];
    }
    Ok(format!("{n} tokens: {:.2} ms to read them, {:.2} ms for the syntax tree\n", best[0], best[1]))
}

static CHECKED: Mutex<Option<String>> = Mutex::new(None);

/// Called by the checker with its result, for `emit-checked`.
pub fn checked(prog: &crate::hir::Program) {
    if let Some(s) = CHECKED.lock().unwrap().as_mut() {
        *s = crate::ir::write(prog);
    }
}

static WARNINGS: Mutex<Option<String>> = Mutex::new(None);

/// Keeps rendered warnings for `emit-messages`. False: nobody wants them, so they are to be shown.
pub fn warnings(text: &str) -> bool {
    WARNINGS.lock().unwrap().as_mut().map(|w| w.push_str(text)).is_some()
}

/// The commands that need a whole program.
pub fn step(command: &str, args: &[String]) -> Result<String, String> {
    let file = Path::new(args.first().ok_or_else(|| format!("use: {command} FILE"))?);
    match command {
        "emit-linked" => {
            let p = driver::load_file(file)?.program;
            let mut out = String::new();
            let i = &p.items;
            macro_rules! lines {
                ($($part:ident)*) => { $(i.$part.iter().for_each(|x| { let _ = writeln!(out, "{} {}", stringify!($part), plain(&format!("{x:?}"))); });)* };
            }
            lines!(externs links c_structs units fns structs classes interfaces enums impls consts private tests);
            p.main.iter().for_each(|s| {
                let _ = writeln!(out, "main {}", plain(&format!("{s:?}")));
            });
            Ok(out)
        }
        "emit-checked" => {
            *CHECKED.lock().unwrap() = Some(String::new());
            driver::compile_file(file)?;
            Ok(CHECKED.lock().unwrap().take().unwrap_or_default())
        }
        "emit-messages" => {
            let mut out = String::new();
            driver::set_blocks(driver::Blocks::Check);
            for f in args {
                crate::check::diag::want_warnings();
                *WARNINGS.lock().unwrap() = Some(String::new());
                let errors = driver::compile_file(Path::new(f)).err().unwrap_or_default();
                let warnings = WARNINGS.lock().unwrap().take().unwrap_or_default();
                let _ = write!(out, "== {f}\n{warnings}{errors}");
            }
            Ok(out)
        }
        _ => {
            let text = crate::ir::write(&driver::compile_file(file)?);
            match args.get(1).map(|a| (a.as_str(), args.get(2))) {
                None => Ok(text),
                Some(("-o", Some(to))) => std::fs::write(to, text).map(|()| String::new()).map_err(|e| format!("cannot write '{to}': {e}")),
                _ => Err("use: emit-ir FILE [-o OUT.ffir]".into()),
            }
        }
    }
}

pub fn run(syntax: bool, files: &[String]) -> Result<String, String> {
    let mut out = String::new();
    for f in files {
        let src = std::fs::read_to_string(f).map_err(|e| format!("cannot read '{f}': {e}"))?;
        macros::set_file_name(f);
        let _ = writeln!(out, "== {f}");
        let r = if syntax { tree(&src) } else { tokens(&src) };
        match r {
            Ok(s) => out.push_str(&s),
            Err(es) => es.iter().for_each(|e| {
                let _ = writeln!(out, "error {}:{} {}", e.line, e.col, e.msg);
            }),
        }
    }
    Ok(out)
}

fn tokens(src: &str) -> Result<String, Vec<FireflyError>> {
    let mut out = String::new();
    for t in lexer::lex(src, 0).map_err(|e| vec![e])? {
        let _ = writeln!(out, "{}:{} {} {}", t.line, t.col, t.nl_before, plain(&format!("{:?}", t.tok)));
    }
    Ok(out)
}

fn tree(src: &str) -> Result<String, Vec<FireflyError>> {
    let toks = macros::expand(lexer::lex(src, 0).map_err(|e| vec![e])?).map_err(|e| vec![e])?;
    let mut p = parser::Parser::new(toks);
    let prog = p.parse_program().map_err(|e| if p.errors.is_empty() { vec![e] } else { std::mem::take(&mut p.errors) })?;
    Ok(plain(&format!("{prog:?}")) + "\n")
}

/// `Name { a: 1, b: "x" }` => `Name(1, "x")`
fn plain(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        match b[i] {
            b'"' => {
                out.push(b'"');
                i += 1;
                while b[i] != b'"' {
                    if b[i] != b'\\' {
                        out.push(b[i]);
                        i += 1;
                        continue;
                    }
                    // Firefly shows only these as escapes, and other characters as they are
                    match b[i + 1] {
                        c @ (b'n' | b't' | b'"' | b'\\') => out.extend([b'\\', c]),
                        b'r' => out.push(b'\r'),
                        b'0' => out.push(0),
                        b'u' => {
                            let end = i + s[i..].find('}').unwrap_or(0);
                            let c = u32::from_str_radix(&s[i + 3..end], 16).ok().and_then(char::from_u32).unwrap_or('?');
                            out.extend(c.to_string().as_bytes());
                            i = end - 1;
                        }
                        c => out.push(c),
                    }
                    i += 2;
                }
                out.push(b'"');
                i += 1;
            }
            b'\'' => {
                // a character: as in Firefly, without quotes
                let len = b[i + 1..].iter().position(|&c| c == b'\'').unwrap_or(1).max(1);
                out.extend(&b[i + 1..i + 1 + len]);
                i += len + 2;
            }
            c if word(c) => {
                let from = i;
                while i < b.len() && word(b[i]) {
                    i += 1;
                }
                if b[i..].starts_with(b": ") {
                    i += 2;
                } else {
                    out.extend(&b[from..i]);
                }
            }
            b' ' if b[i..].starts_with(b" { ") => {
                out.push(b'(');
                i += 3;
            }
            b' ' if b[i..].starts_with(b" }") => {
                out.push(b')');
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
