//! Strings: immutable byte sequences (UTF-8 by convention).
//! Layout: word 0 = byte length and flags, bytes follow. A 0 pointer is treated as "".
//!
//! Positions and lengths in the language count characters (Unicode code points), not bytes;
//! `byte_len`, `byte_at` and `byte_slice` give access to the bytes. A byte that is not part of
//! valid UTF-8 counts as one character, so strings that carry binary data keep their contents.
//!
//! In a string of plain ASCII characters and bytes are the same thing, so the header records
//! whether that is the case (`ASCII` / `WIDE`; neither = not looked at yet). For the others a
//! small per-thread table remembers the last position used, which makes a loop over the
//! characters linear instead of quadratic.

use crate::gc::alloc;
use std::cell::Cell;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

/// Header flags; the byte length is in the low 48 bits. The same values are in `rt-c/firefly_rt.h`
/// and in `str_header` of the compiler.
pub const ASCII: i64 = 1 << 62;
pub const WIDE: i64 = 1 << 61;
const LEN: i64 = (1 << 48) - 1;

fn is_ascii(s: i64) -> bool {
    if s == 0 {
        return true;
    }
    // SAFETY: a string's first word; only ever changed by adding the flag that is right for it
    let h = unsafe { &*(s as *const AtomicI64) };
    let v = h.load(Relaxed);
    if v & (ASCII | WIDE) == 0 {
        let a = bytes(s).is_ascii();
        h.store(v | if a { ASCII } else { WIDE }, Relaxed);
        return a;
    }
    v & ASCII != 0
}

/// Length in bytes of the character at the start of `b` (not empty).
pub fn char_width(b: &[u8]) -> usize {
    let n = match b[0] {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return 1,
    };
    if b.len() >= n && std::str::from_utf8(&b[..n]).is_ok() {
        n
    } else {
        1
    }
}

/// Length in bytes of the character that ends at the end of `b` (not empty).
fn width_before(b: &[u8]) -> usize {
    (2..=4.min(b.len())).find(|&k| char_width(&b[b.len() - k..]) == k).unwrap_or(1)
}

/// A known position in a string that is not ASCII: character `idx` starts at byte `off`.
#[derive(Clone, Copy)]
struct Mark {
    s: i64,
    /// `gc::SWEEPS` when stored: the address may since belong to another string
    sweeps: u64,
    idx: usize,
    off: usize,
    /// number of characters, once known
    total: usize,
}
const NONE: Mark = Mark { s: 0, sweeps: 0, idx: 0, off: 0, total: usize::MAX };

thread_local! {
    static MARKS: Cell<[Mark; 4]> = const { Cell::new([NONE; 4]) };
    static NEXT: Cell<usize> = const { Cell::new(0) };
}

fn with_mark<R>(s: i64, f: impl FnOnce(&mut Mark, &[u8]) -> R) -> R {
    let sweeps = crate::gc::SWEEPS.load(Relaxed);
    let mut ms = MARKS.with(|m| m.get());
    let i = match ms.iter().position(|m| m.s == s && m.sweeps == sweeps) {
        Some(i) => i,
        None => {
            let i = NEXT.with(|n| n.replace((n.get() + 1) % 4));
            ms[i] = Mark { s, sweeps, ..NONE };
            i
        }
    };
    let r = f(&mut ms[i], bytes(s));
    MARKS.with(|m| m.set(ms));
    r
}

/// Number of characters.
pub fn char_len(s: i64) -> usize {
    if is_ascii(s) {
        return bytes(s).len();
    }
    with_mark(s, |m, b| {
        if m.total == usize::MAX {
            let (mut i, mut o) = (m.idx, m.off);
            while o < b.len() {
                o += char_width(&b[o..]);
                i += 1;
            }
            m.total = i;
        }
        m.total
    })
}

/// Byte offset of character `i`, or None past the end. The end itself is a position.
pub fn byte_offset(s: i64, i: usize) -> Option<usize> {
    if is_ascii(s) {
        return if i <= bytes(s).len() { Some(i) } else { None };
    }
    with_mark(s, |m, b| {
        if i < m.idx / 2 {
            (m.idx, m.off) = (0, 0);
        }
        while m.idx > i {
            m.off -= width_before(&b[..m.off]);
            m.idx -= 1;
        }
        while m.idx < i {
            if m.off >= b.len() {
                m.total = m.idx;
                return None;
            }
            m.off += char_width(&b[m.off..]);
            m.idx += 1;
        }
        Some(m.off)
    })
}

/// The character position of byte offset `off` (which is at the start of a character).
pub fn char_index(s: i64, off: usize) -> usize {
    if is_ascii(s) {
        return off;
    }
    with_mark(s, |m, b| {
        if off < m.off / 2 {
            (m.idx, m.off) = (0, 0);
        }
        while m.off > off {
            m.off -= width_before(&b[..m.off]);
            m.idx -= 1;
        }
        while m.off < off {
            m.off += char_width(&b[m.off..]);
            m.idx += 1;
        }
        m.idx
    })
}

/// The byte range of character `i`, or a runtime error.
fn char_range(s: i64, i: i64, line: i64) -> (usize, usize) {
    if i >= 0 {
        if let Some(o) = byte_offset(s, i as usize) {
            let b = bytes(s);
            if o < b.len() {
                return (o, o + if is_ascii(s) { 1 } else { char_width(&b[o..]) });
            }
        }
    }
    rt_error(line, &format!("string index {i} is out of bounds for length {}", char_len(s)))
}
use crate::sys::rt_error;

pub fn mk_str(b: &[u8]) -> i64 {
    let p = alloc(8 + b.len(), false) as *mut u8;
    unsafe {
        *(p as *mut i64) = b.len() as i64 | if b.is_ascii() { ASCII } else { WIDE };
        std::ptr::copy_nonoverlapping(b.as_ptr(), p.add(8), b.len());
    }
    p as i64
}

/// A text of `n` bytes that `fill` writes.
fn mk_filled(n: usize, fill: impl FnOnce(&mut [u8])) -> i64 {
    let p = alloc(8 + n, false) as *mut u8;
    // SAFETY: new memory of that size
    unsafe {
        let to = std::slice::from_raw_parts_mut(p.add(8), n);
        fill(to);
        *(p as *mut i64) = n as i64 | if to.is_ascii() { ASCII } else { WIDE };
    }
    p as i64
}

/// The texts in `parts`, one after the other, as one text.
pub fn mk_joined(parts: &[i64]) -> i64 {
    let mut n = 0;
    let mut flags = ASCII;
    for &s in parts {
        if s != 0 {
            // SAFETY: a string's first word
            let h = unsafe { (*(s as *const AtomicI64)).load(Relaxed) };
            n += (h & LEN) as usize;
            if h & ASCII == 0 {
                // not ASCII, or not looked at yet; two halves of a character can meet here, so
                // the flag of the whole is only certain when all parts are ASCII
                flags = 0;
            }
        }
    }
    let p = alloc(8 + n, false) as *mut u8;
    unsafe {
        *(p as *mut i64) = n as i64 | flags;
        let mut to = p.add(8);
        for &s in parts {
            let b = bytes(s);
            std::ptr::copy_nonoverlapping(b.as_ptr(), to, b.len());
            to = to.add(b.len());
        }
    }
    p as i64
}

pub fn mk_string(s: &str) -> i64 {
    mk_str(s.as_bytes())
}

pub fn bytes<'a>(s: i64) -> &'a [u8] {
    if s == 0 {
        return &[];
    }
    unsafe {
        let p = s as *const u8;
        let len = (*(p as *const i64) & LEN) as usize;
        std::slice::from_raw_parts(p.add(8), len)
    }
}

pub fn text<'a>(s: i64) -> std::borrow::Cow<'a, str> {
    String::from_utf8_lossy(bytes(s))
}

fn find_sub(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if n.is_empty() {
        return if from <= h.len() { Some(from) } else { None };
    }
    if h.len() < n.len() || from > h.len() - n.len() {
        return None;
    }
    let h = &h[from..];
    let i = if n.len() == 1 { memchr::memchr(n[0], h) } else if h.len() < 64 { h.windows(n.len()).position(|w| w == n) } else { memchr::memmem::find(h, n) };
    i.map(|i| from + i)
}

fn mk_ascii_case(s: i64, f: fn(&u8) -> u8) -> i64 {
    let b = bytes(s);
    let p = alloc(8 + b.len(), false) as *mut u8;
    unsafe {
        *(p as *mut i64) = b.len() as i64 | ASCII;
        for (i, x) in b.iter().enumerate() {
            *p.add(8 + i) = f(x);
        }
    }
    p as i64
}

crate::rt_functions! { table_text;
    fn firefly_str_concat(a: i64, b: i64) -> i64 {
        mk_joined(&[a, b])
    }
    fn firefly_str_concat3(a: i64, b: i64, c: i64) -> i64 {
        mk_joined(&[a, b, c])
    }
    fn firefly_str_concat4(a: i64, b: i64, c: i64, d: i64) -> i64 {
        mk_joined(&[a, b, c, d])
    }
    fn firefly_str_eq(a: i64, b: i64) -> i64 {
        (bytes(a) == bytes(b)) as i64
    }
    fn firefly_str_cmp(a: i64, b: i64) -> i64 {
        match bytes(a).cmp(bytes(b)) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    }
    fn firefly_str_len(a: i64) -> i64 {
        char_len(a) as i64
    }
    fn firefly_str_byte_len(a: i64) -> i64 {
        bytes(a).len() as i64
    }
    fn firefly_str_byte_at(s: i64, i: i64, line: i64) -> i64 {
        let x = bytes(s);
        if i < 0 || i as usize >= x.len() {
            rt_error(line, &format!("byte index {i} is out of bounds for a string of {} bytes", x.len()));
        }
        x[i as usize] as i64
    }
    fn firefly_str_byte_slice(s: i64, a: i64, b: i64, line: i64) -> i64 {
        let x = bytes(s);
        if a < 0 || b < a || b as usize > x.len() {
            rt_error(line, &format!("byte range {a}..{b} is out of bounds for a string of {} bytes", x.len()));
        }
        mk_str(&x[a as usize..b as usize])
    }
    fn firefly_str_starts_with(s: i64, p: i64) -> i64 {
        bytes(s).starts_with(bytes(p)) as i64
    }
    fn firefly_str_ends_with(s: i64, p: i64) -> i64 {
        bytes(s).ends_with(bytes(p)) as i64
    }
    fn firefly_str_substr(s: i64, a: i64, b: i64, line: i64) -> i64 {
        if a >= 0 && b >= a {
            if let (Some(x), Some(y)) = (byte_offset(s, a as usize), byte_offset(s, b as usize)) {
                return mk_str(&bytes(s)[x..y]);
            }
        }
        rt_error(line, &format!("substring range {a}..{b} is out of bounds for a string of length {}", char_len(s)))
    }
    // the place of `sub` in bytes, from the byte `from` on
    fn firefly_str_byte_find(s: i64, sub: i64, from: i64) -> i64 {
        let from = from.max(0) as usize;
        if from > bytes(s).len() {
            return -1;
        }
        find_sub(bytes(s), bytes(sub), from).map_or(-1, |i| i as i64)
    }
    fn firefly_str_find(s: i64, sub: i64, from: i64) -> i64 {
        let Some(from) = byte_offset(s, from.max(0) as usize) else { return -1 };
        match find_sub(bytes(s), bytes(sub), from) {
            Some(i) => char_index(s, i) as i64,
            None => -1,
        }
    }
    fn firefly_str_upper(s: i64) -> i64 {
        if is_ascii(s) {
            return mk_ascii_case(s, u8::to_ascii_uppercase);
        }
        mk_string(&text(s).to_uppercase())
    }
    fn firefly_str_lower(s: i64) -> i64 {
        if is_ascii(s) {
            return mk_ascii_case(s, u8::to_ascii_lowercase);
        }
        mk_string(&text(s).to_lowercase())
    }
    fn firefly_str_trim(s: i64) -> i64 {
        let t = text(s);
        let r = t.trim();
        if r.len() == bytes(s).len() {
            return s;
        }
        mk_string(r)
    }
    fn firefly_str_replace(s: i64, from: i64, to: i64) -> i64 {
        let (h, f, t) = (bytes(s), bytes(from), bytes(to));
        if f.is_empty() {
            return s;
        }
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(j) = find_sub(h, f, i) {
            out.extend_from_slice(&h[i..j]);
            out.extend_from_slice(t);
            i = j + f.len();
        }
        out.extend_from_slice(&h[i..]);
        mk_str(&out)
    }
    fn firefly_str_split(s: i64, sep: i64) -> i64 {
        let list = crate::coll::firefly_list_new(1);
        let (h, p) = (bytes(s), bytes(sep));
        if p.is_empty() {
            let mut i = 0;
            while i < h.len() {
                let n = char_width(&h[i..]);
                crate::coll::firefly_list_push(list, mk_str(&h[i..i + n]));
                i += n;
            }
            return list;
        }
        // `s` stays alive: the caller's frame may not hold it any more, this one does
        let mut i = 0;
        let piece = |to: usize, from: &mut usize, next: usize| {
            crate::coll::firefly_list_push(list, mk_str(&h[*from..to]));
            *from = next;
        };
        if p.len() == 1 {
            for j in memchr::memchr_iter(p[0], h) {
                piece(j, &mut i, j + 1);
            }
        } else if h.len() < 64 {
            while let Some(j) = find_sub(h, p, i) {
                piece(j, &mut i, j + p.len());
            }
        } else {
            for j in memchr::memmem::find_iter(h, p) {
                piece(j, &mut i, j + p.len());
            }
        }
        piece(h.len(), &mut i, 0);
        std::hint::black_box(s);
        list
    }
    fn firefly_str_from_int(v: i64) -> i64 {
        let mut b = Vec::with_capacity(20);
        crate::json::push_int(&mut b, v);
        mk_str(&b)
    }
    fn firefly_str_from_uint(v: i64) -> i64 {
        mk_string(&(v as u64).to_string())
    }
    fn firefly_str_from_char(v: i64) -> i64 {
        let c = char::from_u32(v as u32).unwrap_or('\u{FFFD}');
        mk_string(&c.to_string())
    }
    fn firefly_str_from_f32(v: f64) -> i64 {
        mk_string(&format!("{:?}", v as f32))
    }
    fn firefly_str_chars(s: i64) -> i64 {
        let b = bytes(s);
        if b.is_ascii() {
            return crate::coll::list_of(b.len(), b.iter().map(|&c| c as i64));
        }
        let st = String::from_utf8_lossy(b);
        crate::coll::list_of(st.chars().count(), st.chars().map(|c| c as i64))
    }
    fn firefly_str_from_chars(list: i64) -> i64 {
        // SAFETY: a list: its length, its room and where its elements are
        let cs = unsafe {
            match *(list as *const i64) as usize {
                0 => &[],
                n => std::slice::from_raw_parts(*((list + 16) as *const i64) as *const i64, n),
            }
        };
        let char_of = |c: &i64| char::from_u32(*c as u32).unwrap_or('\u{FFFD}');
        let n = cs.iter().map(|c| char_of(c).len_utf8()).sum();
        mk_filled(n, |to| {
            if n == cs.len() {
                to.iter_mut().zip(cs).for_each(|(b, c)| *b = *c as u8);
                return;
            }
            let mut at = 0;
            for c in cs {
                at += char_of(c).encode_utf8(&mut to[at..]).len();
            }
        })
    }
    fn firefly_str_from_float(v: f64) -> i64 {
        mk_string(&format!("{v:?}"))
    }
    fn firefly_str_from_bool(v: i64) -> i64 {
        mk_string(if v & 1 != 0 { "true" } else { "false" })
    }
    // 1.5e3 with `digits` digits after the point
    fn firefly_str_fmt_exp(v: f64, digits: i64) -> i64 {
        let d = digits.clamp(0, 100) as usize;
        mk_string(&format!("{v:.d$e}"))
    }
    // `base`: 2, 8, 16, or -16 for capital letters
    fn firefly_str_radix(v: i64, base: i64) -> i64 {
        let u = v.unsigned_abs();
        let s = match base {
            2 => format!("{u:b}"),
            8 => format!("{u:o}"),
            16 => format!("{u:x}"),
            _ => format!("{u:X}"),
        };
        mk_string(&if v < 0 { format!("-{s}") } else { s })
    }
    // see `Format::flags` in the compiler's ast.rs
    fn firefly_str_format(s: i64, width: i64, flags: i64) -> i64 {
        let s = text(s);
        let (sign, body) = match s.strip_prefix('-') {
            Some(r) if flags & 28 != 0 => ("-", r),
            _ if flags & 8 != 0 => ("+", &*s),
            _ => ("", &*s),
        };
        let mut body = body.to_string();
        if flags & 16 != 0 {
            let whole = body.bytes().take_while(|b| b.is_ascii_digit()).count();
            for i in (1..whole).rev().filter(|i| (whole - i) % 3 == 0).collect::<Vec<_>>() {
                body.insert(i, ',');
            }
        }
        let missing = (width.max(0) as usize).saturating_sub(sign.len() + body.chars().count());
        let fill = |n: usize| char::from_u32((flags >> 8) as u32).unwrap_or(' ').to_string().repeat(n);
        mk_string(&match flags & 7 {
            4..=7 => format!("{sign}{}{body}", "0".repeat(missing)),
            1 => format!("{sign}{body}{}", fill(missing)),
            3 => format!("{}{sign}{body}{}", fill(missing / 2), fill(missing - missing / 2)),
            _ => format!("{}{sign}{body}", fill(missing)),
        })
    }
    fn firefly_str_fmt_float(v: f64, digits: i64) -> i64 {
        let d = digits.clamp(0, 30) as usize;
        mk_string(&format!("{v:.d$}"))
    }
    fn firefly_str_quote(s: i64) -> i64 {
        let mut out = String::from("\"");
        for c in text(s).chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                c => out.push(c),
            }
        }
        out.push('"');
        mk_string(&out)
    }
    fn firefly_str_char_at(s: i64, i: i64, line: i64) -> i64 {
        let (a, b) = char_range(s, i, line);
        mk_str(&bytes(s)[a..b])
    }
    // the code point (U+FFFD for a byte that is not valid UTF-8)
    fn firefly_str_code(s: i64, i: i64, line: i64) -> i64 {
        let (a, b) = char_range(s, i, line);
        std::str::from_utf8(&bytes(s)[a..b]).ok().and_then(|c| c.chars().next()).unwrap_or('\u{FFFD}') as i64
    }
    // the contents of an embedded file that is not UTF-8: a character for each byte
    fn firefly_embedded(s: i64) -> i64 {
        let b: Vec<u8> = text(s).chars().map(|c| c as u32 as u8).collect();
        mk_str(&b)
    }
    fn firefly_str_from_code(c: i64) -> i64 {
        match char::from_u32(c as u32) {
            Some(ch) => {
                let mut buf = [0u8; 4];
                mk_string(ch.encode_utf8(&mut buf))
            }
            None => mk_string("?"),
        }
    }
    fn firefly_str_repeat(s: i64, n: i64) -> i64 {
        let n = n.max(0) as usize;
        if bytes(s).len().checked_mul(n).is_none_or(|n| n > 1 << 40) {
            crate::sys::rt_error(0, "repeat: the text would be longer than any computer can hold");
        }
        mk_str(&bytes(s).repeat(n))
    }
    fn firefly_str_is_int(s: i64) -> i64 {
        text(s).trim().parse::<i64>().is_ok() as i64
    }
    fn firefly_str_to_int(s: i64) -> i64 {
        text(s).trim().parse::<i64>().unwrap_or(0)
    }
    fn firefly_str_is_float(s: i64) -> i64 {
        text(s).trim().parse::<f64>().is_ok() as i64
    }
    fn firefly_str_to_float(s: i64) -> f64 {
        text(s).trim().parse::<f64>().unwrap_or(0.0)
    }
}
