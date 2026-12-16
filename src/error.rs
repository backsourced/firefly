//! Compile-time errors with source-line rendering.

#[derive(Debug, Clone)]
pub struct FireflyError {
    pub line: u32,
    pub col: u32,
    pub msg: String,
}

pub type Result<T> = std::result::Result<T, FireflyError>;

impl FireflyError {
    pub fn new(line: u32, col: u32, msg: impl Into<String>) -> Self {
        FireflyError { line, col, msg: msg.into() }
    }
}

/// Render an error with the offending source line and a caret.
pub fn render(src: &str, e: &FireflyError, file: &str) -> String {
    let line_text = src.lines().nth(e.line.saturating_sub(1) as usize).unwrap_or("");
    let num = e.line.to_string();
    let pad = " ".repeat(num.len());
    let caret_pad = " ".repeat(e.col.saturating_sub(1) as usize);
    format!(
        "error: {}\n{pad}--> {}:{}:{}\n{pad} |\n{num} | {}\n{pad} | {}^\n",
        e.msg, file, e.line, e.col, line_text, caret_pad
    )
}
