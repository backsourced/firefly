//! JSON support for `std/json.firefly`, plus small text helpers used by the web libraries
//! (fast concatenation of many pieces, HTML escaping, URL decoding).
//!
//! Parsing produces a flat "tape" (a list of ints) and a list of strings, which the Firefly
//! side turns into a `Json` tree in one linear pass:
//!   0 null | 1 false | 2 true | 3 int, value | 4 float, bits | 5 string, index
//!   6 array, count, items... | 7 object, count, (key index, value)...
//! Pure Rust, no OS calls: works on every target.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string};
use std::cell::RefCell;

thread_local! {
    static JSON_ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    tape: Vec<i64>,
    strs: Vec<Vec<u8>>,
    depth: usize,
}

const MAX_DEPTH: usize = 2000;

impl<'a> Parser<'a> {
    fn pos(&self, at: usize) -> (usize, usize) {
        let at = at.min(self.s.len());
        let mut line = 1;
        let mut col = 1;
        for &b in &self.s[..at] {
            if b == b'\n' {
                line += 1;
                col = 1;
            } else if b & 0xC0 != 0x80 {
                col += 1;
            }
        }
        (line, col)
    }
    fn fail<T>(&self, at: usize, msg: &str) -> Result<T, String> {
        let (l, c) = self.pos(at);
        Err(format!("{msg} at line {l}, column {c}"))
    }
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn found(&self) -> String {
        match self.s.get(self.i) {
            None => "end of input".into(),
            Some(_) => {
                let rest = String::from_utf8_lossy(&self.s[self.i..(self.i + 4).min(self.s.len())]).into_owned();
                let c = rest.chars().next().unwrap_or('?');
                format!("'{c}'")
            }
        }
    }
    fn value(&mut self) -> Result<(), String> {
        self.ws();
        let Some(&c) = self.s.get(self.i) else {
            return self.fail(self.i, "unexpected end of input, expected a value");
        };
        match c {
            b'n' => self.lit(b"null", 0),
            b't' => self.lit(b"true", 2),
            b'f' => self.lit(b"false", 1),
            b'"' => {
                let s = self.string()?;
                self.tape.push(5);
                self.tape.push(self.strs.len() as i64);
                self.strs.push(s);
                Ok(())
            }
            b'-' | b'0'..=b'9' => self.number(),
            b'[' => {
                self.enter()?;
                self.i += 1;
                self.tape.push(6);
                let at = self.tape.len();
                self.tape.push(0);
                let mut n = 0;
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                } else {
                    loop {
                        self.value()?;
                        n += 1;
                        self.ws();
                        match self.s.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return self.fail(self.i, &format!("expected ',' or ']' in array, found {}", self.found())),
                        }
                    }
                }
                self.tape[at] = n;
                self.depth -= 1;
                Ok(())
            }
            b'{' => {
                self.enter()?;
                self.i += 1;
                self.tape.push(7);
                let at = self.tape.len();
                self.tape.push(0);
                let mut n = 0;
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                } else {
                    loop {
                        self.ws();
                        if self.s.get(self.i) != Some(&b'"') {
                            return self.fail(self.i, &format!("expected a string key in object, found {}", self.found()));
                        }
                        let k = self.string()?;
                        self.tape.push(self.strs.len() as i64);
                        self.strs.push(k);
                        self.ws();
                        if self.s.get(self.i) != Some(&b':') {
                            return self.fail(self.i, &format!("expected ':' after object key, found {}", self.found()));
                        }
                        self.i += 1;
                        self.value()?;
                        n += 1;
                        self.ws();
                        match self.s.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b'}') => {
                                self.i += 1;
                                break;
                            }
                            _ => return self.fail(self.i, &format!("expected ',' or '}}' in object, found {}", self.found())),
                        }
                    }
                }
                self.tape[at] = n;
                self.depth -= 1;
                Ok(())
            }
            _ => self.fail(self.i, &format!("unexpected {}, expected a value", self.found())),
        }
    }
    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail(self.i, "document nested too deeply");
        }
        Ok(())
    }
    fn lit(&mut self, word: &[u8], code: i64) -> Result<(), String> {
        if self.s[self.i..].starts_with(word) {
            self.i += word.len();
            self.tape.push(code);
            Ok(())
        } else {
            self.fail(self.i, &format!("unexpected {}, expected a value", self.found()))
        }
    }
    fn number(&mut self) -> Result<(), String> {
        let st = self.i;
        let s = self.s;
        let mut i = self.i;
        if s.get(i) == Some(&b'-') {
            i += 1;
        }
        match s.get(i) {
            Some(b'0') => i += 1,
            Some(b'1'..=b'9') => {
                while matches!(s.get(i), Some(b'0'..=b'9')) {
                    i += 1;
                }
            }
            _ => return self.fail(i, "invalid number"),
        }
        let mut float = false;
        if s.get(i) == Some(&b'.') {
            float = true;
            i += 1;
            if !matches!(s.get(i), Some(b'0'..=b'9')) {
                return self.fail(i, "invalid number: expected a digit after '.'");
            }
            while matches!(s.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        if matches!(s.get(i), Some(b'e' | b'E')) {
            float = true;
            i += 1;
            if matches!(s.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            if !matches!(s.get(i), Some(b'0'..=b'9')) {
                return self.fail(i, "invalid number: expected a digit in the exponent");
            }
            while matches!(s.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        let txt = std::str::from_utf8(&s[st..i]).unwrap_or("0");
        self.i = i;
        if !float {
            if let Ok(v) = txt.parse::<i64>() {
                self.tape.push(3);
                self.tape.push(v);
                return Ok(());
            }
        }
        let f: f64 = txt.parse().unwrap_or(0.0);
        self.tape.push(4);
        self.tape.push(f.to_bits() as i64);
        Ok(())
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let mut v = 0u32;
        for _ in 0..4 {
            let Some(&c) = self.s.get(self.i) else {
                return self.fail(self.i, "unterminated string");
            };
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return self.fail(self.i, "invalid \\u escape: expected 4 hex digits"),
            };
            v = v * 16 + d as u32;
            self.i += 1;
        }
        Ok(v)
    }
    fn string(&mut self) -> Result<Vec<u8>, String> {
        let start = self.i;
        self.i += 1; // opening quote
        let mut out = Vec::new();
        loop {
            // fast path: copy a run of plain bytes
            let run = self.i;
            while self.i < self.s.len() && !matches!(self.s[self.i], b'"' | b'\\') && self.s[self.i] >= 0x20 {
                self.i += 1;
            }
            out.extend_from_slice(&self.s[run..self.i]);
            let Some(&c) = self.s.get(self.i) else {
                return self.fail(start, "unterminated string starting");
            };
            match c {
                b'"' => {
                    self.i += 1;
                    if std::str::from_utf8(&out).is_err() {
                        out = String::from_utf8_lossy(&out).into_owned().into_bytes();
                    }
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let Some(&e) = self.s.get(self.i) else {
                        return self.fail(start, "unterminated string starting");
                    };
                    self.i += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                // surrogate pair
                                if self.s.get(self.i) == Some(&b'\\') && self.s.get(self.i + 1) == Some(&b'u') {
                                    self.i += 2;
                                    let lo = self.hex4()?;
                                    if (0xDC00..0xE000).contains(&lo) {
                                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                    } else {
                                        cp = 0xFFFD;
                                    }
                                } else {
                                    cp = 0xFFFD;
                                }
                            } else if (0xDC00..0xE000).contains(&cp) {
                                cp = 0xFFFD;
                            }
                            let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                            let mut b = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                        }
                        _ => return self.fail(self.i - 2, &format!("invalid escape '\\{}' in string", e as char)),
                    }
                }
                _ => return self.fail(self.i, "control character in string (must be escaped)"),
            }
        }
    }
}

/// Parse `src`; returns (tape, strings) or an error message with line and column.
pub fn parse(src: &[u8]) -> Result<(Vec<i64>, Vec<Vec<u8>>), String> {
    let mut p = Parser { s: src, i: 0, tape: Vec::with_capacity(src.len() / 4 + 4), strs: Vec::new(), depth: 0 };
    // tolerate a UTF-8 byte order mark
    if p.s.starts_with(&[0xEF, 0xBB, 0xBF]) {
        p.i = 3;
    }
    p.value()?;
    p.ws();
    if p.i < p.s.len() {
        return p.fail(p.i, &format!("unexpected {} after the JSON value", p.found()));
    }
    Ok((p.tape, p.strs))
}

/// JSON string literal for `s` (quotes included). Invalid UTF-8 becomes U+FFFD.
pub fn quote_into(out: &mut Vec<u8>, s: &[u8]) {
    out.push(b'"');
    let owned;
    let s = match std::str::from_utf8(s) {
        Ok(_) => s,
        Err(_) => {
            owned = String::from_utf8_lossy(s).into_owned();
            owned.as_bytes()
        }
    };
    let mut run = 0;
    for (i, &b) in s.iter().enumerate() {
        let esc: Option<&[u8]> = match b {
            b'"' => Some(b"\\\""),
            b'\\' => Some(b"\\\\"),
            b'\n' => Some(b"\\n"),
            b'\r' => Some(b"\\r"),
            b'\t' => Some(b"\\t"),
            8 => Some(b"\\b"),
            12 => Some(b"\\f"),
            0..=0x1F | 0x7F => None,
            _ => continue,
        };
        out.extend_from_slice(&s[run..i]);
        match esc {
            Some(e) => out.extend_from_slice(e),
            None => out.extend_from_slice(format!("\\u{:04x}", b).as_bytes()),
        }
        run = i + 1;
    }
    // U+2028/2029 are valid JSON but break JavaScript string literals; escape them too
    let tail = &s[run..];
    if tail.windows(3).any(|w| w == [0xE2, 0x80, 0xA8] || w == [0xE2, 0x80, 0xA9]) {
        let t = std::str::from_utf8(tail).unwrap_or("");
        for ch in t.chars() {
            match ch {
                '\u{2028}' => out.extend_from_slice(b"\\u2028"),
                '\u{2029}' => out.extend_from_slice(b"\\u2029"),
                c => {
                    let mut b = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                }
            }
        }
    } else {
        out.extend_from_slice(tail);
    }
    out.push(b'"');
}

pub fn fmt_float(v: f64) -> String {
    if !v.is_finite() {
        return "null".into();
    }
    // `{:?}` is the shortest representation that round-trips (1.0, 0.1, 1e300)
    format!("{v:?}")
}

fn list_items(l: i64) -> Vec<i64> {
    if l == 0 {
        return Vec::new();
    }
    unsafe {
        let n = *(l as *const i64);
        let data = *((l + 16) as *const i64) as *const i64;
        (0..n as usize).map(|i| *data.add(i)).collect()
    }
}

pub fn html_escape_into(out: &mut Vec<u8>, s: &[u8]) {
    let mut run = 0;
    for (i, &b) in s.iter().enumerate() {
        let e: &[u8] = match b {
            b'&' => b"&amp;",
            b'<' => b"&lt;",
            b'>' => b"&gt;",
            b'"' => b"&quot;",
            b'\'' => b"&#39;",
            _ => continue,
        };
        out.extend_from_slice(&s[run..i]);
        out.extend_from_slice(e);
        run = i + 1;
    }
    out.extend_from_slice(&s[run..]);
}

pub fn url_decode(s: &[u8], plus_is_space: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    while i < s.len() {
        match s[i] {
            b'+' if plus_is_space => out.push(b' '),
            b'%' if i + 2 < s.len() => {
                match (hex(s[i + 1]), hex(s[i + 2])) {
                    (Some(a), Some(b)) => {
                        out.push(a * 16 + b);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

pub fn url_encode(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for &b in s {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    out
}

crate::rt_functions! { table_json;
    // Parse JSON text into a tape (see the module docs). On failure returns an empty
    // list and the message is available from `__json_error()`.
    fn firefly_json_parse(src: i64, strs_out: i64) -> i64 {
        let tape_list = firefly_list_new(0);
        match parse(bytes(src)) {
            Ok((tape, strs)) => {
                for s in &strs {
                    let p = mk_str(s);
                    firefly_list_push(strs_out, p);
                }
                for v in tape {
                    firefly_list_push(tape_list, v);
                }
            }
            Err(e) => JSON_ERR.with(|x| *x.borrow_mut() = e),
        }
        tape_list
    }
    fn firefly_json_error() -> i64 {
        JSON_ERR.with(|x| mk_string(&x.borrow()))
    }
    fn firefly_json_quote(s: i64) -> i64 {
        let b = bytes(s);
        let mut out = Vec::with_capacity(b.len() + 2);
        quote_into(&mut out, b);
        mk_str(&out)
    }
    fn firefly_json_fmt_float(v: f64) -> i64 {
        mk_string(&fmt_float(v))
    }
    fn firefly_f64_from_bits(v: i64) -> f64 {
        f64::from_bits(v as u64)
    }
    fn firefly_f64_to_bits(v: f64) -> i64 {
        v.to_bits() as i64
    }
    // Concatenate a list of strings (linear time, unlike repeated `+`).
    fn firefly_str_concat_all(l: i64) -> i64 {
        let items = list_items(l);
        let total: usize = items.iter().map(|&s| bytes(s).len()).sum();
        let mut out = Vec::with_capacity(total);
        for s in items {
            out.extend_from_slice(bytes(s));
        }
        mk_str(&out)
    }
    fn firefly_html_escape(s: i64) -> i64 {
        let b = bytes(s);
        if !b.iter().any(|c| matches!(c, b'&' | b'<' | b'>' | b'"' | b'\'')) {
            return s;
        }
        let mut out = Vec::with_capacity(b.len() + 16);
        html_escape_into(&mut out, b);
        mk_str(&out)
    }
    fn firefly_url_decode(s: i64, plus: i64) -> i64 {
        mk_str(&url_decode(bytes(s), plus != 0))
    }
    fn firefly_url_encode(s: i64) -> i64 {
        mk_str(&url_encode(bytes(s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_reports() {
        let (t, s) = parse(br#"{"a": [1, 2.5, "x\u00e9\ud83d\ude00"], "b": null}"#).unwrap();
        assert_eq!(t[0], 7);
        assert_eq!(t[1], 2);
        assert_eq!(String::from_utf8(s[1].clone()).unwrap(), "xé😀");
        let e = parse(b"{\n  \"a\": [1,, 2]\n}").unwrap_err();
        assert!(e.contains("line 2, column 11"), "{e}");
        assert!(parse(b"[1] x").is_err());
        assert!(parse(b"\"abc").unwrap_err().contains("unterminated"));
        assert!(parse(b"01").is_err());
    }
    #[test]
    fn quoting_and_urls() {
        let mut o = Vec::new();
        quote_into(&mut o, "a\"b\\\n\u{1}é".as_bytes());
        assert_eq!(String::from_utf8(o).unwrap(), "\"a\\\"b\\\\\\n\\u0001é\"");
        assert_eq!(url_decode(b"a%20b+c%zz%4", true), b"a b c%zz%4");
        assert_eq!(url_encode(b"a b/&"), b"a%20b%2F%26");
        assert_eq!(fmt_float(1.0), "1.0");
        assert_eq!(fmt_float(f64::NAN), "null");
    }
}
