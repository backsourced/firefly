//! Strings: immutable byte sequences (UTF-8 by convention).
//! Layout: word 0 = byte length, bytes follow. A 0 pointer is treated as "".

use crate::gc::alloc;
use crate::sys::rt_error;

pub fn mk_str(b: &[u8]) -> i64 {
    let p = alloc(8 + b.len(), false) as *mut u8;
    unsafe {
        *(p as *mut i64) = b.len() as i64;
        std::ptr::copy_nonoverlapping(b.as_ptr(), p.add(8), b.len());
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
        let len = *(p as *const i64) as usize;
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
    (from..=h.len() - n.len()).find(|&i| &h[i..i + n.len()] == n)
}

crate::rt_functions! { table_text;
    fn firefly_str_concat(a: i64, b: i64) -> i64 {
        let (x, y) = (bytes(a), bytes(b));
        let mut v = Vec::with_capacity(x.len() + y.len());
        v.extend_from_slice(x);
        v.extend_from_slice(y);
        mk_str(&v)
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
        bytes(a).len() as i64
    }
    fn firefly_str_substr(s: i64, a: i64, b: i64, line: i64) -> i64 {
        let x = bytes(s);
        if a < 0 || b < a || b as usize > x.len() {
            rt_error(line, &format!("substring range {a}..{b} is out of bounds for a string of length {}", x.len()));
        }
        mk_str(&x[a as usize..b as usize])
    }
    fn firefly_str_find(s: i64, sub: i64, from: i64) -> i64 {
        let from = from.max(0) as usize;
        match find_sub(bytes(s), bytes(sub), from) {
            Some(i) => i as i64,
            None => -1,
        }
    }
    fn firefly_str_upper(s: i64) -> i64 {
        mk_string(&text(s).to_uppercase())
    }
    fn firefly_str_lower(s: i64) -> i64 {
        mk_string(&text(s).to_lowercase())
    }
    fn firefly_str_trim(s: i64) -> i64 {
        mk_string(text(s).trim())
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
            let t = text(s).into_owned();
            for ch in t.chars() {
                let mut buf = [0u8; 4];
                let piece = mk_string(ch.encode_utf8(&mut buf));
                crate::coll::firefly_list_push(list, piece);
            }
            return list;
        }
        let mut i = 0;
        while let Some(j) = find_sub(h, p, i) {
            let piece = mk_str(&bytes(s)[i..j]);
            crate::coll::firefly_list_push(list, piece);
            i = j + p.len();
        }
        let piece = mk_str(&bytes(s)[i..]);
        crate::coll::firefly_list_push(list, piece);
        list
    }
    fn firefly_str_from_int(v: i64) -> i64 {
        mk_string(&v.to_string())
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
        let list = crate::coll::firefly_list_new(0);
        let st = String::from_utf8_lossy(bytes(s)).into_owned();
        for c in st.chars() {
            crate::coll::firefly_list_push(list, c as i64);
        }
        list
    }
    fn firefly_str_from_chars(list: i64) -> i64 {
        let mut out = String::new();
        unsafe {
            let n = *(list as *const i64);
            let data = *((list + 16) as *const i64);
            for i in 0..n {
                let c = *((data + 8 * i) as *const i64);
                out.push(char::from_u32(c as u32).unwrap_or('\u{FFFD}'));
            }
        }
        mk_string(&out)
    }
    fn firefly_str_from_float(v: f64) -> i64 {
        mk_string(&format!("{v:?}"))
    }
    fn firefly_str_from_bool(v: i64) -> i64 {
        mk_string(if v & 1 != 0 { "true" } else { "false" })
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
        let x = bytes(s);
        if i < 0 || i as usize >= x.len() {
            rt_error(line, &format!("string index {i} is out of bounds for length {}", x.len()));
        }
        mk_str(&x[i as usize..i as usize + 1])
    }
    fn firefly_str_code(s: i64, i: i64, line: i64) -> i64 {
        let x = bytes(s);
        if i < 0 || i as usize >= x.len() {
            rt_error(line, &format!("string index {i} is out of bounds for length {}", x.len()));
        }
        x[i as usize] as i64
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
