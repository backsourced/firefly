//! Compile-time errors with source-line rendering.
//!
//! `line` encodes the source file in its high bits: `(file << 20) | line`.

#[derive(Debug, Clone)]
pub struct FireflyError {
    pub line: u32,
    /// from 1; 0 for the start of the code in the line
    pub col: u32,
    pub msg: String,
}

pub type Result<T> = std::result::Result<T, FireflyError>;

impl FireflyError {
    pub fn new(line: u32, col: u32, msg: impl Into<String>) -> Self {
        let mut msg: String = msg.into();
        // the hidden wrapper of a data class (check/boxes.rs)
        if msg.contains("$obj") {
            msg = msg.replace("$obj", "");
        }
        // a type of the program that is named like a library one (modules.rs)
        if msg.contains(crate::hir::MAIN_PREFIX) {
            msg = msg.replace(crate::hir::MAIN_PREFIX, "");
        }
        FireflyError { line, col, msg }
    }
}

pub fn file_of(line: u32) -> usize {
    (line >> 20) as usize
}

pub fn line_of(line: u32) -> u32 {
    line & 0xF_FFFF
}

/// Render an error with the offending source line and a caret.
/// `sources[i]` is (path, text) for file id `i`.
pub fn render(sources: &[(String, String)], e: &FireflyError) -> String {
    render_as("error", sources, e)
}

/// Warnings, rendered like errors.
pub fn render_warnings(sources: &[(String, String)], mut es: Vec<FireflyError>) -> String {
    es.sort_by_key(|e| (e.line, e.col));
    es.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.msg == b.msg);
    es.iter().map(|e| render_as("warning", sources, e) + "\n").collect()
}

fn render_as(kind: &str, sources: &[(String, String)], e: &FireflyError) -> String {
    let (name, src) = match sources.get(file_of(e.line)) {
        Some((n, s)) => (n.as_str(), s.as_str()),
        None => ("<unknown>", ""),
    };
    let ln = line_of(e.line);
    let line_text = src.lines().nth(ln.saturating_sub(1) as usize).unwrap_or("");
    let num = ln.to_string();
    let pad = " ".repeat(num.len());
    let col = if e.col == 0 { line_text.chars().take_while(|c| c.is_whitespace()).count() as u32 + 1 } else { e.col };
    let caret_pad = " ".repeat(col as usize - 1);
    match crate::explain::code_for(&e.msg) {
        Some(code) => format!(
            "{kind}[{code}]: {}\n{pad}--> {}:{}:{}\n{pad} |\n{num} | {}\n{pad} | {}^\n{pad} = help: `firefly explain {code}` explains this error\n",
            e.msg, name, ln, col, line_text, caret_pad
        ),
        None => format!("{kind}: {}\n{pad}--> {}:{}:{}\n{pad} |\n{num} | {}\n{pad} | {}^\n", e.msg, name, ln, col, line_text, caret_pad),
    }
}

/// How many errors are shown before the rest are summarised.
pub const MAX_SHOWN: usize = 20;

/// Sort errors by position, drop duplicates and render them (at most `MAX_SHOWN`), followed by
/// a count when there is more than one. A single error renders exactly like `render`.
pub fn render_all(sources: &[(String, String)], mut es: Vec<FireflyError>) -> String {
    es.sort_by_key(|e| (e.line, e.col));
    es.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.msg == b.msg);
    let mut out = String::new();
    for (i, e) in es.iter().take(MAX_SHOWN).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&render(sources, e));
    }
    let n = es.len();
    if n > MAX_SHOWN {
        out.push_str(&format!("... and {} more errors\n", n - MAX_SHOWN));
    }
    if n > 1 {
        out.push_str(&format!("{n} errors found\n"));
    }
    out
}
