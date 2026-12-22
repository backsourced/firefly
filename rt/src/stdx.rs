//! Standard-library helpers implemented natively: regular expressions (the `regex` crate:
//! RE2-style syntax, linear time, no catastrophic backtracking) and gzip/deflate
//! (`flate2` on miniz_oxide, pure Rust). Firefly wrappers: src/std/regex.ffx, compress.ffx.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use std::io::{Read, Write};
use std::sync::Mutex;

#[cfg(unix)]
#[repr(C)]
struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    gmtoff: std::os::raw::c_long,
    zone: *const std::os::raw::c_char,
}
#[cfg(unix)]
extern "C" {
    fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
}

static REGEXES: Mutex<Vec<regex::bytes::Regex>> = Mutex::new(Vec::new());
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

fn re(id: i64) -> regex::bytes::Regex {
    let v = REGEXES.lock().unwrap();
    match v.get(id as usize) {
        Some(r) => r.clone(), // Regex clones are cheap (shared program)
        None => crate::sys::rt_error(0, "invalid regex handle"),
    }
}

fn list_of(items: impl Iterator<Item = i64>) -> i64 {
    let l = firefly_list_new(1);
    for x in items {
        firefly_list_push(l, x);
    }
    l
}

crate::rt_functions! { table_stdx;
    // the local time zone's offset from UTC, in minutes, at unix time `secs` (0 where unknown)
    fn firefly_local_offset_min(secs: i64) -> i64 {
        #[cfg(unix)]
        {
            let mut tm = Tm { sec: 0, min: 0, hour: 0, mday: 0, mon: 0, year: 0, wday: 0, yday: 0, isdst: 0, gmtoff: 0, zone: std::ptr::null() };
            let p = unsafe { localtime_r(&secs, &mut tm) };
            if p.is_null() { 0 } else { (tm.gmtoff as i64) / 60 }
        }
        #[cfg(not(unix))]
        {
            let _ = secs;
            0
        }
    }
    fn firefly_re_new(pattern: i64) -> i64 {
        match regex::bytes::Regex::new(&text(pattern)) {
            Ok(r) => {
                let mut v = REGEXES.lock().unwrap();
                // the same pattern compiled twice shares one handle
                if let Some(i) = v.iter().position(|x| x.as_str() == r.as_str()) {
                    return i as i64;
                }
                v.push(r);
                (v.len() - 1) as i64
            }
            Err(e) => {
                *LAST_ERROR.lock().unwrap() = e.to_string();
                -1
            }
        }
    }
    fn firefly_re_error() -> i64 {
        mk_string(&LAST_ERROR.lock().unwrap())
    }
    fn firefly_re_is_match(id: i64, s: i64) -> i64 {
        re(id).is_match(bytes(s)) as i64
    }
    // [start, end] (in characters) of the first match at or after character `from`, or an empty list
    fn firefly_re_find(id: i64, s: i64, from: i64) -> i64 {
        let h = bytes(s);
        let from = crate::text::byte_offset(s, from.max(0) as usize).unwrap_or(h.len());
        let l = firefly_list_new(1);
        if let Some(m) = re(id).find_at(h, from) {
            firefly_list_push(l, crate::text::char_index(s, m.start()) as i64);
            firefly_list_push(l, crate::text::char_index(s, m.end()) as i64);
        }
        l
    }
    fn firefly_re_find_all(id: i64, s: i64) -> i64 {
        let r = re(id);
        let h = bytes(s);
        let pieces: Vec<(usize, usize)> = r.find_iter(h).map(|m| (m.start(), m.end())).collect();
        list_of(pieces.into_iter().map(|(a, b)| mk_str(&bytes(s)[a..b])))
    }
    // groups of the first match (0 = whole match; a group that did not take part is ""), or
    // an empty list when there is no match
    fn firefly_re_captures(id: i64, s: i64) -> i64 {
        let r = re(id);
        let h = bytes(s);
        let groups: Vec<Option<(usize, usize)>> = match r.captures(h) {
            Some(c) => c.iter().map(|m| m.map(|m| (m.start(), m.end()))).collect(),
            None => Vec::new(),
        };
        list_of(groups.into_iter().map(|g| match g {
            Some((a, b)) => mk_str(&bytes(s)[a..b]),
            None => mk_str(b""),
        }))
    }
    // names of the capture groups, in order ("" for unnamed ones)
    fn firefly_re_names(id: i64) -> i64 {
        let names: Vec<String> = re(id).capture_names().map(|n| n.unwrap_or("").to_string()).collect();
        list_of(names.iter().map(|n| mk_string(n)))
    }
    // `$1` / `${name}` in `rep` refer to groups
    fn firefly_re_replace(id: i64, s: i64, rep: i64, all: i64) -> i64 {
        let r = re(id);
        let rep = bytes(rep).to_vec();
        let out = if all != 0 { r.replace_all(bytes(s), rep.as_slice()) } else { r.replace(bytes(s), rep.as_slice()) };
        mk_str(&out)
    }
    fn firefly_re_split(id: i64, s: i64) -> i64 {
        let r = re(id);
        let pieces: Vec<Vec<u8>> = r.split(bytes(s)).map(|p| p.to_vec()).collect();
        list_of(pieces.iter().map(|p| mk_str(p)))
    }
    fn firefly_gzip(s: i64, level: i64) -> i64 {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level.clamp(0, 9) as u32));
        let _ = e.write_all(bytes(s));
        mk_str(&e.finish().unwrap_or_default())
    }
    fn firefly_gunzip(s: i64) -> i64 {
        let mut d = flate2::read::MultiGzDecoder::new(bytes(s));
        let mut out = Vec::new();
        match d.read_to_end(&mut out) {
            Ok(_) => {
                LAST_ERROR.lock().unwrap().clear();
                mk_str(&out)
            }
            Err(e) => {
                *LAST_ERROR.lock().unwrap() = e.to_string();
                0
            }
        }
    }
    fn firefly_deflate(s: i64, level: i64) -> i64 {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level.clamp(0, 9) as u32));
        let _ = e.write_all(bytes(s));
        mk_str(&e.finish().unwrap_or_default())
    }
    fn firefly_inflate(s: i64) -> i64 {
        let mut d = flate2::read::ZlibDecoder::new(bytes(s));
        let mut out = Vec::new();
        match d.read_to_end(&mut out) {
            Ok(_) => {
                LAST_ERROR.lock().unwrap().clear();
                mk_str(&out)
            }
            Err(e) => {
                *LAST_ERROR.lock().unwrap() = e.to_string();
                0
            }
        }
    }
}
