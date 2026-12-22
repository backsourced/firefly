//! Developer tools: formatter, documentation generator, REPL.

use std::path::Path;

// ------------------------------------------------------------------ fmt

/// Net bracket change of a line, ignoring strings, char literals and comments, plus whether
/// the line starts with a closing bracket.
pub(crate) fn scan_line(line: &str, in_block: &mut bool) -> (i32, bool) {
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

/// Normalize spacing inside one line of code: single spaces, a space after commas, spaces
/// around assignment/comparison/logical/arrow operators, none just inside brackets. Strings,
/// char literals and comments are left exactly as written.
pub fn space_line(line: &str) -> String {
    const OPS: &[&str] = &[
        "**=", "<<=", ">>=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "&&", "||", "=>", "->", "=",
    ];
    let cs: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut pend = false; // a space is wanted before the next code character
    let mut i = 0;
    let trim_end = |o: &mut String| {
        while o.ends_with(' ') {
            o.pop();
        }
    };
    while i < cs.len() {
        let c = cs[i];
        // verbatim regions
        if c == '/' && cs.get(i + 1) == Some(&'/') {
            trim_end(&mut out);
            if !out.is_empty() {
                // keep the author's gap (aligned trailing comments), at least one space
                let mut gap = 0;
                while gap < i && cs[i - 1 - gap] == ' ' {
                    gap += 1;
                }
                out.push_str(&" ".repeat(gap.max(1)));
            }
            out.extend(&cs[i..]);
            return out;
        }
        if c == '/' && cs.get(i + 1) == Some(&'*') {
            if pend && !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            pend = false;
            let start = i;
            i += 2;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i = (i + 2).min(cs.len());
            out.extend(&cs[start..i]);
            continue;
        }
        if c == '"' || c == '\'' {
            if pend && !out.is_empty() && !out.ends_with(' ') && !out.ends_with('(') && !out.ends_with('[') {
                out.push(' ');
            }
            pend = false;
            let start = i;
            i += 1;
            while i < cs.len() && cs[i] != c {
                if cs[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(cs.len());
            out.extend(&cs[start..i]);
            continue;
        }
        if c == ' ' || c == '\t' {
            pend = true;
            i += 1;
            continue;
        }
        // ranges stay tight: `0..n`, `1..=9`
        if c == '.' && cs.get(i + 1) == Some(&'.') {
            let len = if cs.get(i + 2) == Some(&'=') { 3 } else { 2 };
            if pend && !out.is_empty() && !out.ends_with(' ') && !out.ends_with(|ch: char| ch.is_alphanumeric() || ch == ')' || ch == ']') {
                out.push(' ');
            }
            out.extend(&cs[i..i + len]);
            pend = false;
            i += len;
            continue;
        }
        // operators that get one space on each side
        if let Some(op) = OPS.iter().find(|op| {
            let o: Vec<char> = op.chars().collect();
            cs[i..].starts_with(&o)
        }) {
            // `=` directly after a generic `>` (as in `List<int>=`) or before `=`/`>` is handled by longer ops
            trim_end(&mut out);
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(op);
            pend = true;
            i += op.chars().count();
            continue;
        }
        match c {
            ',' | ';' => {
                trim_end(&mut out);
                out.push(c);
                pend = true;
            }
            ')' | ']' => {
                trim_end(&mut out);
                out.push(c);
                pend = false;
            }
            '(' | '[' => {
                if pend && !out.is_empty() && !out.ends_with(' ') && !out.ends_with('(') && !out.ends_with('[') {
                    out.push(' ');
                }
                out.push(c);
                pend = false;
            }
            '.' if cs.get(i + 1) != Some(&'.') && !out.ends_with('.') => {
                // member access hugs its receiver: `a . b` -> `a.b` (ranges `0 .. n` are left alone)
                if !pend || out.ends_with(|ch: char| ch.is_alphanumeric() || ch == ')' || ch == ']' || ch == '_') {
                    trim_end(&mut out);
                } else if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push(c);
                pend = false;
            }
            _ => {
                if pend && !out.is_empty() && !out.ends_with(' ') && !out.ends_with('(') && !out.ends_with('[') {
                    out.push(' ');
                }
                out.push(c);
                pend = false;
            }
        }
        i += 1;
    }
    trim_end(&mut out);
    out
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
            out.push_str(&space_line(t));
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

/// The module name of a file for `firefly doc`: its path under the project's `src/` (or the
/// project root), dots for slashes; else the file name.
fn doc_module_name(f: &str) -> String {
    let p = std::path::Path::new(f);
    let abs = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let mut roots: Vec<(String, String)> = Vec::new();
    if let Some((root, _)) = crate::project::find_project(&abs) {
        roots.push((String::new(), crate::driver::display_path(&root.join("src"))));
        roots.push((String::new(), crate::driver::display_path(&root)));
    }
    crate::driver::module_name(&crate::driver::display_path(&abs), &roots, roots.is_empty())
}

pub fn generate_docs(files: &[String]) -> String {
    let mut md = String::from("# API reference\n\n");
    let mut files: Vec<String> = files.to_vec();
    files.sort_by_key(|f| doc_module_name(f));
    for f in &files {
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
        md.push_str(&format!("## module `{}`\n\n_{f}_\n\n", doc_module_name(f)));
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

pub fn repl() {
    crate::repl::repl()
}

pub fn is_file(p: &str) -> bool {
    Path::new(p).is_file()
}

// ------------------------------------------------------------------ debugger

/// `firefly debug prog.ffx [--break file:line|function]... [--lldb] [--batch] [-- args]`:
/// build with the C backend in debug mode (`-O0 -g3`, `#line` directives, readable names)
/// and start gdb (or lldb when gdb is missing or `--lldb` is given) with the breakpoints set.
/// `--batch` runs non-interactively: stops at each breakpoint, prints the backtrace and the
/// locals, continues (for scripts and tests).
pub fn debug(args: &[String]) -> std::process::ExitCode {
    use std::process::{Command, ExitCode, Stdio};
    let mut file: Option<String> = None;
    let mut breaks: Vec<String> = Vec::new();
    let mut prog_args: Vec<String> = Vec::new();
    let (mut use_lldb, mut batch) = (false, false);
    // `--build-only out`: just build the debug executable (for editors: VS Code launches the
    // debugger itself through gdb's / lldb's debug adapter)
    let mut build_only: Option<std::path::PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--build-only" if i + 1 < args.len() => {
                build_only = Some(std::path::PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--break" | "-b" if i + 1 < args.len() => {
                breaks.push(args[i + 1].clone());
                i += 2;
            }
            "--lldb" => {
                use_lldb = true;
                i += 1;
            }
            "--batch" => {
                batch = true;
                i += 1;
            }
            "--" => {
                prog_args.extend(args[i + 1..].iter().cloned());
                break;
            }
            a if file.is_none() && !a.starts_with('-') => {
                file = Some(a.to_string());
                i += 1;
            }
            a => {
                prog_args.push(a.to_string());
                i += 1;
            }
        }
    }
    let path = match file.map(std::path::PathBuf::from).map(Ok).unwrap_or_else(|| crate::project::project_main(Path::new("."))) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    crate::debuginfo::DEBUG.store(true, std::sync::atomic::Ordering::Relaxed);
    let prog = match crate::driver::compile_file(&path) {
        Ok(p) => p,
        Err(e) => {
            eprint!("{e}");
            return ExitCode::from(1);
        }
    };
    let dir = std::env::temp_dir().join(format!("firefly-debug-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "program".into());
    let exe = match &build_only {
        Some(o) => o.clone(),
        None => crate::driver::exe_path(dir.join(&stem)),
    };
    if let Err(e) = crate::cgen::build_c(&prog, &exe, crate::driver::RT_LIB, false, None) {
        eprintln!("{e}");
        return ExitCode::from(1);
    }
    if build_only.is_some() {
        let _ = std::fs::remove_dir_all(&dir);
        println!("{}", exe.display());
        return ExitCode::SUCCESS;
    }
    // breakpoints: `file:line` as is; a Firefly function name -> its C symbol
    let syms = crate::debuginfo::symbol_names(&prog);
    let locs: Vec<String> = breaks
        .iter()
        .map(|b| {
            if b.contains(':') {
                return b.clone();
            }
            (0..prog.funcs.len()).find(|&k| crate::debuginfo::display_name(&prog, k) == *b).map(|k| syms[k].clone()).unwrap_or_else(|| b.clone())
        })
        .collect();
    let have = |t: &str| Command::new(t).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    let lldb = use_lldb || !have("gdb");
    let mut cmd;
    if !lldb {
        cmd = Command::new("gdb");
        cmd.arg("-q");
        if batch {
            cmd.arg("-batch");
        }
        // the runtime stops threads with signals during garbage collection
        cmd.args(["-ex", "set pagination off", "-ex", "handle SIGUSR1 SIGUSR2 SIGPWR SIGXCPU nostop noprint"]);
        for l in &locs {
            cmd.args(["-ex", &format!("break {l}")]);
        }
        if batch {
            cmd.args(["-ex", "run"]);
            for _ in 0..locs.len().max(1) {
                cmd.args(["-ex", "bt", "-ex", "info locals", "-ex", "continue"]);
            }
        } else if !locs.is_empty() {
            cmd.args(["-ex", "run"]);
        }
        cmd.arg("--args").arg(&exe).args(&prog_args);
    } else {
        if !have("lldb") {
            eprintln!("neither gdb nor lldb was found; the debug build is at {}", exe.display());
            return ExitCode::from(1);
        }
        cmd = Command::new("lldb");
        if batch {
            cmd.arg("--batch");
        }
        for l in &locs {
            let c = match l.rsplit_once(':') {
                Some((f, n)) if n.chars().all(|c| c.is_ascii_digit()) => format!("breakpoint set --file {f} --line {n}"),
                _ => format!("breakpoint set --name {l}"),
            };
            cmd.args(["-o", &c]);
        }
        if batch || !locs.is_empty() {
            cmd.args(["-o", "run"]);
        }
        if batch {
            for _ in 0..locs.len().max(1) {
                cmd.args(["-o", "bt", "-o", "frame variable", "-o", "continue"]);
            }
        }
        cmd.arg("--").arg(&exe).args(&prog_args);
    }
    let st = cmd.status();
    let _ = std::fs::remove_dir_all(&dir);
    match st {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("could not start the debugger: {e}");
            ExitCode::from(1)
        }
    }
}
