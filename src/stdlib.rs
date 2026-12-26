//! Which parts of the standard library a program needs. The library is always there without an
//! import, but reading all of it takes longer than compiling a small program. So only the parts
//! are loaded that define a name occurring in the program, and the parts those need in turn.
//!
//! This looks at words, not at meaning: a part too many does no harm, and if one is missing the
//! program does not check and the driver starts over with the whole library.

use std::collections::{HashMap, HashSet};

/// Parts at the start of the list that every program gets.
const ALWAYS: usize = 2;

pub struct Wanted<'a> {
    parts: &'a [(&'a str, &'a str)],
    /// name -> parts that define it
    defined: HashMap<&'a str, Vec<usize>>,
    first_line: Vec<u32>,
    wanted: Vec<bool>,
    fresh: Vec<usize>,
}

impl<'a> Wanted<'a> {
    pub fn new(parts: &'a [(&'a str, &'a str)], all: bool) -> Self {
        let mut w = Wanted { parts, defined: HashMap::new(), first_line: Vec::new(), wanted: vec![false; parts.len()], fresh: Vec::new() };
        let mut line = 1;
        for (i, (_, text)) in parts.iter().enumerate() {
            w.first_line.push(line);
            // (the parts are joined with a newline)
            line += text.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
            if i >= ALWAYS && !all {
                for n in names(text) {
                    w.defined.entry(n).or_default().push(i);
                }
            }
        }
        for i in 0..parts.len() {
            if all || i < ALWAYS {
                w.want(i);
            }
        }
        w
    }

    pub fn want(&mut self, part: usize) {
        if !std::mem::replace(&mut self.wanted[part], true) {
            self.fresh.push(part);
            if part >= ALWAYS {
                self.used_by(self.parts[part].1);
            }
        }
    }

    /// Everything the source text `text` may refer to is wanted.
    pub fn used_by(&mut self, text: &str) {
        if self.wanted.iter().all(|&w| w) {
            return;
        }
        let mut seen = HashSet::new();
        for w in words(text) {
            if seen.insert(w) {
                // the checker writes these for every class, with the help of this part
                if matches!(w, "to_json" | "from_json" | "__from_row") {
                    if let Some(p) = self.parts.iter().position(|p| p.0 == "serde") {
                        self.want(p);
                    }
                }
                for p in self.defined.get(w).cloned().unwrap_or_default() {
                    self.want(p);
                }
            }
        }
    }

    /// The parts wanted since the last call, in order, with the line each one starts at.
    pub fn take(&mut self) -> Vec<(usize, u32)> {
        let mut v = std::mem::take(&mut self.fresh);
        v.sort();
        v.into_iter().map(|i| (i, self.first_line[i])).collect()
    }
}

pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| w.starts_with(|c: char| !c.is_ascii_digit()))
}

/// The names a part defines at its top level, and those of methods it adds to other types.
fn names(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_impl = false;
    for line in text.lines() {
        let first = line.as_bytes().first().copied().unwrap_or(b' ');
        if first.is_ascii_alphabetic() || first == b'_' {
            in_impl = line.starts_with("impl");
            if !in_impl {
                out.extend(defined_on(line));
            }
        } else if in_impl && line.starts_with("    ") && !line.starts_with("     ") {
            out.extend(defined_on(line));
        }
    }
    out
}

/// `data class Point {`: Point, `int f<T>(T x) {`: f, `const int N = 1`: N, `enum E { A, B(int) }`:
/// E, A, int, B (a word too many only loads a part too many).
pub fn defined_on(line: &str) -> Vec<&str> {
    let mut ws = words(line);
    for w in ws.by_ref() {
        match w {
            "class" | "struct" | "interface" | "unit" => return ws.next().into_iter().collect(),
            "enum" => return ws.collect(),
            "data" | "value" | "abstract" | "sealed" | "open" | "final" | "static" | "const" => {}
            _ => break,
        }
    }
    // the name is the last word before `(` or `=` that is not inside `<...>`
    let end = line.find(['(', '=']).unwrap_or(line.len());
    // (a function type as the result, `fn(int) -> int name(...)`, is not worth the effort)
    let head = match line[..end].rfind('<') {
        Some(i) if line[..end].trim_end().ends_with('>') => &line[..i],
        _ => &line[..end],
    };
    words(head).last().into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_definitions() {
        assert_eq!(defined_on("data class Point {"), ["Point"]);
        assert_eq!(defined_on("int f<T, U>(T x) {"), ["f"]);
        assert_eq!(defined_on("Map<string, List<int>> group(int x) {"), ["group"]);
        assert_eq!(defined_on("const int LIMIT = 10"), ["LIMIT"]);
        assert_eq!(defined_on("enum Color { Red, Green }"), ["Color", "Red", "Green"]);
        assert_eq!(names("impl string {\n    int size() {\n        f()\n    }\n}\n"), ["size"]);
    }

    #[test]
    fn parts_pull_in_what_they_need() {
        let parts = [("core", "int a() {}\n"), ("exceptions", "\n"), ("json", "class Json {\n}"), ("http", "Json get() {}\n"), ("other", "class Other {}")];
        let mut w = Wanted::new(&parts, false);
        w.used_by("print(get())");
        assert_eq!(w.take(), [(0, 1), (1, 3), (2, 5), (3, 7)]);
        w.used_by("Other o");
        assert_eq!(w.take(), [(4, 9)]);
    }
}
