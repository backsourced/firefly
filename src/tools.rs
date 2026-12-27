//! Developer tools: formatter, documentation generator, REPL.

use std::path::Path;

// ------------------------------------------------------------------ fmt

/// Net bracket change of a line.
pub(crate) fn bracket_change(line: &str, in_block: &mut bool) -> i32 {
    scan_line(line, in_block).0.iter().map(|&open| if open { 1 } else { -1 }).sum()
}

/// The brackets of a line in order (true: it opens), ignoring strings, char literals and
/// comments, and how many closing ones the line starts with.
fn scan_line(line: &str, in_block: &mut bool) -> (Vec<bool>, usize) {
    let cs: Vec<char> = line.chars().collect();
    let (mut i, mut brackets, mut leading) = (0, Vec::new(), 0);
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
                i = string_end(&cs, i).unwrap_or(cs.len());
                continue;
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
                brackets.push(true);
                seen_code = true;
            }
            '}' | ')' | ']' => {
                leading += !seen_code as usize;
                brackets.push(false);
            }
            c if c.is_whitespace() => {}
            _ => seen_code = true,
        }
        i += 1;
    }
    (brackets, leading)
}

/// Where the string that starts with the quote at `i` ends (the place after its last character);
/// None if that is on a later line.
fn string_end(cs: &[char], i: usize) -> Option<usize> {
    let word = |k: usize| k > 0 && (cs[k - 1].is_alphanumeric() || cs[k - 1] == '_');
    // r"..." and r#"..."#
    if i > 1 && cs[i - 1] == '#' && cs[i - 2] == 'r' && !word(i - 2) {
        return (i + 1..cs.len().saturating_sub(1)).find(|&k| cs[k] == '"' && cs[k + 1] == '#').map(|k| k + 2);
    }
    if i > 0 && cs[i - 1] == 'r' && !word(i - 1) {
        return (i + 1..cs.len()).find(|&k| cs[k] == '"').map(|k| k + 1);
    }
    let mut k = i + 1;
    while k < cs.len() {
        match cs[k] {
            '"' => return Some(k + 1),
            '\\' => k += 1,
            // the code in "{...}" can have strings of its own
            '{' => {
                let mut open = 0;
                while k < cs.len() {
                    match cs[k] {
                        '{' => open += 1,
                        '}' => open -= 1,
                        '"' => {
                            k = string_end(cs, k)?;
                            continue;
                        }
                        '\'' => {
                            let from = k + if cs.get(k + 1) == Some(&'\\') { 3 } else { 2 };
                            if let Some(n) = (from..cs.len().min(from + 10)).find(|&n| cs[n] == '\'') {
                                k = n;
                            }
                        }
                        _ => {}
                    }
                    if open == 0 {
                        break;
                    }
                    k += 1;
                }
            }
            _ => {}
        }
        k += 1;
    }
    None
}

/// Where a string that goes on in the next line starts in this one (`r#"` only).
fn open_string(t: &str) -> Option<usize> {
    let cs: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        match cs[i] {
            '/' if cs.get(i + 1) == Some(&'/') => return None,
            '/' if cs.get(i + 1) == Some(&'*') => i = (i + 2..cs.len()).find(|&k| cs[k] == '/' && cs[k - 1] == '*' && k > i + 2)?,
            '\'' => i += if cs.get(i + 1) == Some(&'\\') { 3 } else { 2 },
            '"' => match string_end(&cs, i) {
                Some(e) => i = e - 1,
                None if i > 1 && cs[i - 1] == '#' && cs[i - 2] == 'r' => return Some(cs[..i - 2].iter().map(|c| c.len_utf8()).sum()),
                None => return None,
            },
            _ => {}
        }
        i += 1;
    }
    None
}

/// Normalize spacing inside one line of code: single spaces, a space after commas, spaces
/// around assignment/comparison/logical/arrow operators, none just inside brackets. Strings,
/// char literals and comments are left exactly as written.
pub fn space_line(line: &str) -> String {
    const OPS: &[&str] = &[
        "**=", "+%=", "-%=", "*%=", "<<=", ">>=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "&&", "||", "=>", "->", "=",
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
        if c == '"' {
            if pend && !out.is_empty() && !out.ends_with(' ') && !out.ends_with('(') && !out.ends_with('[') {
                out.push(' ');
            }
            pend = false;
            let end = string_end(&cs, i).unwrap_or(cs.len());
            out.extend(&cs[i..end]);
            i = end;
            continue;
        }
        if c == '\'' {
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
            // `type Table<T>= ...`: the end of the types and `=`
            let two = *op == ">=" && line.trim_start().starts_with("type ") && !out.contains(" =");
            // `=` directly after a generic `>` (as in `List<int>=`) or before `=`/`>` is handled by longer ops
            trim_end(&mut out);
            if !out.is_empty() && !two {
                out.push(' ');
            }
            out.push_str(if two { "> =" } else { op });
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

/// The brackets that a line left open: how many, and how far in that puts what follows.
struct Opened {
    count: usize,
    steps: usize,
    /// its first line goes on with what stands before it: `add(el("p")` and then `.text(...)`
    chain: Option<bool>,
}

/// Indentation goes by lines: what a line leaves open moves the following lines in by one step,
/// however many brackets that are, so `f(() -> {` ... `})` looks as people write it.
#[derive(Default)]
struct Indent {
    open: Vec<Opened>,
}

impl Indent {
    fn steps(&self) -> usize {
        self.open.iter().map(|o| o.steps).sum()
    }

    fn close(&mut self) -> Option<Opened> {
        let last = self.open.last_mut()?;
        last.count -= 1;
        if last.count == 0 {
            return self.open.pop();
        }
        None
    }

    /// Takes in the brackets of a line; the ones it leaves open count `steps`.
    fn take(&mut self, brackets: &[bool], steps: usize) {
        let mut own = 0;
        for &open in brackets {
            match open {
                true => own += 1,
                false if own > 0 => own -= 1,
                false => drop(self.close()),
            }
        }
        if own > 0 {
            self.open.push(Opened { count: own, steps, chain: None });
        }
    }
}

/// Does this line go on with the expression of the line before?
fn goes_on(t: &str) -> bool {
    (t.starts_with('.') && !t.starts_with("..")) || ["&&", "||", "??", "+ ", "/ ", "% ", "== ", "!= ", "<= ", ">= "].iter().any(|o| t.starts_with(o))
}

pub fn format_source(src: &str) -> String {
    let mut out = String::new();
    let mut indent = Indent::default();
    let mut in_block = false;
    let mut blank = 0;
    // inside r#"..."#, and the brackets opened before it
    let mut in_string = false;
    let mut unfinished = false;
    let mut held = Vec::new();
    for raw in src.lines() {
        if in_string {
            // the text of r#"..."# stays as it is
            out.push_str(raw);
            out.push('\n');
            if let Some(e) = raw.find("\"#") {
                let rest = &raw[e + 2..];
                in_string = open_string(rest).is_some();
                held.extend(scan_line(rest, &mut in_block).0);
                if !in_string {
                    indent.take(&std::mem::take(&mut held), 1);
                }
            }
            continue;
        }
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
        let (brackets, leading) = scan_line(t, &mut in_block);
        // the line that closes `.map(x -> {` stands where that one does
        let mut back = 0;
        for _ in 0..leading {
            // (-1: the line still leaves some of the brackets open that it closes: `], x -> y)`)
            back = indent.close().map_or(if indent.open.is_empty() { 0 } else { -1 }, |o| o.steps as i32 - 1);
        }
        // A line that goes on with the one before (`.map(...)`, `&& b`) stands one step further
        // in, and so does what its brackets hold; but not the block of an `if` over several lines.
        let goes_on = !was_block && (goes_on(t) || unfinished) && leading == 0;
        unfinished = [" +", " -", " *", " /", " %", " &&", " ||", " ??", " ==", " !=", " <", " <=", " >=", " ="].iter().any(|o| t.ends_with(o));
        let within = leading == 0 && indent.open.last_mut().is_some_and(|o| *o.chain.get_or_insert(goes_on));
        let further = (goes_on && !within) as usize;
        let ind = (indent.steps() as i32 + back).max(0) as usize + further;
        let brackets = &brackets[leading..];
        let block = t.ends_with('{') && !t.ends_with("-> {") && !t.starts_with('.');
        let steps = 1 + if block { 0 } else { further };
        if was_block {
            // inside /* ... */: keep the author's alignment relative to the opening line
            out.push_str(&" ".repeat(ind * 4));
            out.push(' ');
            out.push_str(t);
        } else {
            out.push_str(&" ".repeat(ind * 4));
            match open_string(t) {
                Some(at) => {
                    let code = space_line(&t[..at]);
                    out.push_str(&code);
                    if t[..at].ends_with(' ') || code.ends_with(['=', ',']) {
                        out.push(' ');
                    }
                    out.push_str(&raw.trim_start()[at..]);
                    in_string = true;
                }
                None => out.push_str(&space_line(t)),
            }
        }
        out.push('\n');
        if in_string {
            held = brackets.to_vec();
            continue;
        }
        indent.take(brackets, steps);
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

pub fn fmt_files(files: &[std::path::PathBuf], check: bool) -> bool {
    let mut ok = true;
    for path in files {
        let f = path.display();
        let Ok(src) = std::fs::read_to_string(path) else {
            eprintln!("cannot read {f}");
            ok = false;
            continue;
        };
        let formatted = format_source(&src);
        if formatted != src {
            if check {
                println!("would reformat {f}");
                ok = false;
            } else if let Err(e) = std::fs::write(path, formatted) {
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
    for kw in ["struct ", "enum ", "class ", "interface ", "impl", "abstract ", "final ", "const ", "type ", "unit ", "macro "] {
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
    let dir = match crate::scratch::folder("debug") {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "program".into());
    let exe = match &build_only {
        Some(o) => o.clone(),
        None => crate::driver::exe_path(dir.join(&stem)),
    };
    if let Err(e) = crate::cgen::build_c(&prog, &exe, false, None) {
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

#[cfg(test)]
mod tests {
    /// Every program we have: the same tokens and line breaks before and after.
    #[test]
    fn formatting_changes_no_program() {
        fn all(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    all(&p, out);
                } else if p.extension().is_some_and(|x| x == "ffx") {
                    out.push(p);
                }
            }
        }
        // (code in "{...}" knows its line and column)
        fn without_places(s: &str) -> String {
            s.split(", line: ").enumerate().map(|(i, p)| if i == 0 { p } else { p.split_once(" }").map_or("", |x| x.1) }).collect()
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        for d in ["src/std", "examples", "tests", "bench"] {
            all(&root.join(d), &mut files);
        }
        assert!(files.len() > 200);
        for f in files {
            let src = std::fs::read_to_string(&f).unwrap();
            let tokens = |s: &str| crate::lexer::lex(s, 0).ok().map(|ts| ts.iter().map(|t| format!("{} {}", without_places(&format!("{:?}", t.tok)), t.nl_before)).collect::<Vec<_>>());
            let Some(before) = tokens(&src) else { continue };
            let formatted = super::format_source(&src);
            // (`type Table<T>= ...` gets a space between the two signs)
            let formatted_again = formatted.replace("type Pairs<A, B> =", "type Pairs<A, B>=");
            let after = tokens(&formatted_again).unwrap_or_default();
            let at = before.iter().zip(&after).position(|(a, b)| a != b);
            assert!(at.is_none() && before.len() == after.len(), "{}: {:?}", f.display(), at.map(|i| (&before[i], &after[i])));
            assert_eq!(super::format_source(&formatted), formatted, "{}", f.display());
        }
    }

    #[test]
    fn formatting_keeps_strings_and_indents_long_lines() {
        let src = "use(r#\"\n  keep  this,that  \n\"#,()->{\nprint(\"{f(\"a,b\")}\",2)\n})\nint x=a\n+ b\nlist\n.map(x->{\nreturn x\n})\n.sum(g(h(1,\n2)))\nint y = a +\nb +\nc\nform([\na\n], x)\nadd(el(1)\n.a(1)\n.b(2)\n)\nif a\n&& b {\nc()\n}\n.len()\nprint(1)\n";
        let want = "use(r#\"\n  keep  this,that  \n\"#,()->{\n    print(\"{f(\"a,b\")}\", 2)\n})\nint x = a\n    + b\nlist\n    .map(x -> {\n        return x\n    })\n    .sum(g(h(1,\n        2)))\nint y = a +\n    b +\n    c\nform([\n    a\n], x)\nadd(el(1)\n    .a(1)\n    .b(2)\n)\nif a\n    && b {\n    c()\n}\n    .len()\nprint(1)\n";
        assert_eq!(super::format_source(src), want);
        assert_eq!(super::format_source(want), want);
    }
}
