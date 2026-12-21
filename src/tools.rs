//! Developer tools: formatter, documentation generator, REPL.

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Command, Stdio};

// ------------------------------------------------------------------ fmt

/// Net bracket change of a line, ignoring strings, char literals and comments, plus whether
/// the line starts with a closing bracket.
fn scan_line(line: &str, in_block: &mut bool) -> (i32, bool) {
    let cs: Vec<char> = line.chars().collect();
    let (mut i, mut delta, mut leading_close) = (0, 0i32, false);
    let mut seen_code = false;
    while i < cs.len() {
        let c = cs[i];
        if *in_block {
            if c == '*' && cs.get(i + 1) == Some(&'/') {
                *in_block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        match c {
            '/' if cs.get(i + 1) == Some(&'/') => break,
            '/' if cs.get(i + 1) == Some(&'*') => {
                *in_block = true;
                i += 2;
                continue;
            }
            '"' => {
                seen_code = true;
                i += 1;
                while i < cs.len() && cs[i] != '"' {
                    if cs[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '\'' => {
                seen_code = true;
                i += 1;
                if cs.get(i) == Some(&'\\') {
                    i += 1;
                }
                i += 2;
            }
            '{' | '(' | '[' => {
                delta += 1;
                seen_code = true;
            }
            '}' | ')' | ']' => {
                if !seen_code {
                    leading_close = true;
                }
                delta -= 1;
                seen_code = true;
            }
            c if c.is_whitespace() => {}
            _ => seen_code = true,
        }
        i += 1;
    }
    (delta, leading_close)
}

pub fn format_source(src: &str) -> String {
    let mut out = String::new();
    let mut depth: i32 = 0;
    let mut in_block = false;
    let mut blank = 0;
    for raw in src.lines() {
        let line = raw.trim_end();
        let t = line.trim_start();
        if t.is_empty() {
            blank += 1;
            if blank <= 1 && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        blank = 0;
        let was_block = in_block;
        let (delta, lead) = scan_line(t, &mut in_block);
        // Level-based indentation: a line that opens more brackets than it closes indents the
        // next line by exactly one step (never more, even if it opens several), and a line that
        // starts with a closer dedents itself by one. This matches hand-written style for things
        // like `f(() -> { ... })` where one physical line opens two brackets.
        let ind = if lead { depth - 1 } else { depth }.max(0) as usize;
        if was_block {
            // inside /* ... */: keep the author's alignment relative to the opening line
            out.push_str(&" ".repeat(ind * 4));
            out.push(' ');
            out.push_str(t);
        } else {
            out.push_str(&" ".repeat(ind * 4));
            out.push_str(t);
        }
        out.push('\n');
        depth = (depth + delta.signum()).max(0);
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

pub fn fmt_files(files: &[String], check: bool) -> bool {
    let mut ok = true;
    for f in files {
        let Ok(src) = std::fs::read_to_string(f) else {
            eprintln!("cannot read {f}");
            ok = false;
            continue;
        };
        let formatted = format_source(&src);
        if formatted != src {
            if check {
                println!("would reformat {f}");
                ok = false;
            } else if let Err(e) = std::fs::write(f, formatted) {
                eprintln!("cannot write {f}: {e}");
                ok = false;
            } else {
                println!("formatted {f}");
            }
        }
    }
    ok
}

// ------------------------------------------------------------------ doc

fn is_decl(l: &str) -> bool {
    let l = l.trim();
    if l.is_empty() || l.starts_with("//") || l.starts_with('}') {
        return false;
    }
    for kw in ["struct ", "enum ", "class ", "interface ", "trait ", "impl", "abstract ", "final ", "const ", "unit ", "macro "] {
        if l.starts_with(kw) {
            return true;
        }
    }
    // functions / methods / fields: `Type name(` or `Type name`
    l.contains('(') && l.ends_with('{') || l.contains('(') && l.ends_with(')')
}

pub fn generate_docs(files: &[String]) -> String {
    let mut md = String::from("# API reference\n\n");
    for f in files {
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        let mut module_doc = Vec::new();
        let mut items: Vec<(String, Vec<String>)> = Vec::new();
        let mut cur: Vec<String> = Vec::new();
        for l in src.lines() {
            let t = l.trim();
            if let Some(d) = t.strip_prefix("//!") {
                module_doc.push(d.trim().to_string());
            } else if let Some(d) = t.strip_prefix("///") {
                cur.push(d.strip_prefix(' ').unwrap_or(d).to_string());
            } else {
                if !cur.is_empty() && is_decl(t) {
                    let sig = t.trim_end_matches('{').trim().to_string();
                    items.push((sig, std::mem::take(&mut cur)));
                }
                if !t.starts_with("//") {
                    cur.clear();
                }
            }
        }
        if items.is_empty() && module_doc.is_empty() {
            continue;
        }
        md.push_str(&format!("## `{f}`\n\n"));
        if !module_doc.is_empty() {
            md.push_str(&module_doc.join("\n"));
            md.push_str("\n\n");
        }
        for (sig, doc) in items {
            md.push_str(&format!("### `{sig}`\n\n{}\n\n", doc.join("\n")));
        }
    }
    md
}

// ------------------------------------------------------------------ repl

fn starts_def(l: &str) -> bool {
    let l = l.trim_start();
    for kw in ["struct ", "enum ", "class ", "interface ", "trait ", "impl", "abstract ", "final ", "const ", "import ", "unit ", "macro "] {
        if l.starts_with(kw) {
            return true;
        }
    }
    // `Type name(params) {`  → function definition
    if let (Some(p), true) = (l.find('('), l.trim_end().ends_with('{')) {
        let head = l[..p].trim();
        let words: Vec<&str> = head.split_whitespace().collect();
        let first = words.first().copied().unwrap_or("");
        let not_stmt = !["if", "while", "for", "match", "else", "loop", "return"].contains(&first);
        return words.len() >= 2 && not_stmt && !head.contains('=');
    }
    false
}

fn run_session(defs: &str, stmts: &str, extra: &str) -> Result<String, String> {
    let dir = std::env::temp_dir().join(format!("firefly-repl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = dir.join("session.firefly");
    std::fs::write(&f, format!("{defs}\n{stmts}\n{extra}\n")).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = Command::new(exe).arg("run").arg(&f).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&dir);
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let e = String::from_utf8_lossy(&out.stderr).into_owned();
        // keep only the message part so the temp path is not shown
        Err(e.replace("session.firefly", "<repl>"))
    }
}

pub fn repl() {
    println!("Firefly {} REPL — :help for commands, :quit to leave", crate::driver::VERSION);
    let (mut defs, mut stmts) = (String::new(), String::new());
    let mut prev_out = String::new();
    let stdin = std::io::stdin();
    loop {
        print!("» ");
        let _ = std::io::stdout().flush();
        let mut input = String::new();
        if stdin.lock().read_line(&mut input).unwrap_or(0) == 0 {
            println!();
            break;
        }
        let mut bal: i32 = 0;
        let mut blk = false;
        bal += scan_line(&input, &mut blk).0;
        while bal > 0 {
            print!("… ");
            let _ = std::io::stdout().flush();
            let mut more = String::new();
            if stdin.lock().read_line(&mut more).unwrap_or(0) == 0 {
                break;
            }
            bal += scan_line(&more, &mut blk).0;
            input.push_str(&more);
        }
        let t = input.trim();
        match t {
            "" => continue,
            ":quit" | ":q" | ":exit" => break,
            ":reset" => {
                defs.clear();
                stmts.clear();
                prev_out.clear();
                println!("session cleared");
                continue;
            }
            ":show" => {
                println!("{defs}\n{stmts}");
                continue;
            }
            ":help" => {
                println!("  :quit   leave\n  :reset  forget everything\n  :show   print the session so far\n  :load <file>  add the definitions of a file\n\nExpressions are printed; definitions (fn, struct, class, ...) and statements are remembered.\nNote: each line re-runs the session, so statements with side effects (files, rand) repeat.");
                continue;
            }
            _ => {}
        }
        if let Some(path) = t.strip_prefix(":load ") {
            match std::fs::read_to_string(path.trim()) {
                Ok(s) => {
                    defs.push_str(&s);
                    defs.push('\n');
                    println!("loaded {}", path.trim());
                }
                Err(e) => eprintln!("cannot read {}: {e}", path.trim()),
            }
            continue;
        }
        if starts_def(t) {
            let nd = format!("{defs}{t}\n");
            match run_session(&nd, &stmts, "") {
                Ok(_) => defs = nd,
                Err(e) => eprint!("{e}"),
            }
            continue;
        }
        // try as an expression first
        let as_expr = format!("print({t})");
        if let Ok(o) = run_session(&defs, &stmts, &as_expr) {
            print!("{}", o.strip_prefix(prev_out.as_str()).unwrap_or(&o));
            continue;
        }
        match run_session(&defs, &stmts, t) {
            Ok(o) => {
                print!("{}", o.strip_prefix(prev_out.as_str()).unwrap_or(&o));
                stmts.push_str(t);
                stmts.push('\n');
                prev_out = o;
            }
            Err(e) => eprint!("{e}"),
        }
    }
}

pub fn is_file(p: &str) -> bool {
    Path::new(p).is_file()
}
