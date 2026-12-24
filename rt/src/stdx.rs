//! Standard-library helpers implemented natively: regular expressions (the `regex` crate:
//! RE2-style syntax, linear time, no catastrophic backtracking) and gzip/deflate
//! (`flate2` on miniz_oxide, pure Rust). Firefly wrappers: src/std/regex.ffx, compress.ffx.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use std::io::{Read, Write};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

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

/// Compiled patterns, and how many `Regex` objects use each. One can take megabytes, and a
/// program may get them from its users, so they go when the last object has gone.
#[derive(Default)]
struct Regexes {
    all: Vec<Option<(regex::bytes::Regex, usize)>>,
    /// empty places in `all`
    free: Vec<usize>,
    by_pattern: HashMap<String, usize>,
    /// when so many are in use, look for lost ones first
    sweep: usize,
}

static REGEXES: LazyLock<Mutex<Regexes>> = LazyLock::new(Default::default);
thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_error(e: String) {
    LAST_ERROR.with(|x| *x.borrow_mut() = e);
}

fn regexes() -> std::sync::MutexGuard<'static, Regexes> {
    REGEXES.lock().unwrap_or_else(|e| e.into_inner())
}

fn re(id: i64) -> regex::bytes::Regex {
    let found = regexes().all.get(id as usize).and_then(|r| r.as_ref()).map(|r| r.0.clone());
    match found {
        Some(r) => r, // Regex clones are cheap (shared program)
        None => crate::sys::rt_error(0, "invalid regex handle"),
    }
}

/// One object less uses this pattern.
pub(crate) fn re_free(id: i64) {
    let mut t = regexes();
    let Some(Some(r)) = t.all.get_mut(id as usize) else { return };
    r.1 -= 1;
    if r.1 == 0 {
        if let Some((r, _)) = t.all[id as usize].take() {
            t.by_pattern.remove(r.as_str());
            t.free.push(id as usize);
        }
    }
}

/// What `from` holds, or 0 and an error.
fn unpacked(from: impl Read, max: i64) -> i64 {
    let mut out = Vec::new();
    let r = if max > 0 { from.take(max as u64 + 1).read_to_end(&mut out) } else { { from }.read_to_end(&mut out) };
    match r {
        Ok(_) if max > 0 && out.len() as i64 > max => {
            set_error(format!("it is larger than {max} bytes when unpacked"));
            0
        }
        Ok(_) => {
            set_error(String::new());
            mk_str(&out)
        }
        Err(e) => {
            set_error(e.to_string());
            0
        }
    }
}

fn list_of(items: impl Iterator<Item = i64>) -> i64 {
    let l = firefly_list_new(1);
    for x in items {
        firefly_list_push(l, x);
    }
    l
}

/// The local time zone's offset at a unix time: what Windows shows as local time, minus UTC.
#[cfg(windows)]
fn windows_offset_min(secs: i64) -> Option<i64> {
    use std::ffi::c_void;
    extern "system" {
        fn FileTimeToSystemTime(file: *const u64, out: *mut [u16; 8]) -> i32;
        fn SystemTimeToFileTime(time: *const [u16; 8], out: *mut u64) -> i32;
        fn SystemTimeToTzSpecificLocalTime(zone: *const c_void, utc: *const [u16; 8], out: *mut [u16; 8]) -> i32;
    }
    // a file time counts 100 ns steps since 1601
    let utc = u64::try_from(secs.checked_add(11_644_473_600)?.checked_mul(10_000_000)?).ok()?;
    let (mut a, mut b, mut local) = ([0u16; 8], [0u16; 8], 0u64);
    let ok = unsafe { FileTimeToSystemTime(&utc, &mut a) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &a, &mut b) != 0 && SystemTimeToFileTime(&b, &mut local) != 0 };
    ok.then(|| (local as i64 - utc as i64).div_euclid(10_000_000) / 60)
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
        #[cfg(windows)]
        {
            windows_offset_min(secs).unwrap_or(0)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = secs;
            0
        }
    }
    fn firefly_re_new(pattern: i64) -> i64 {
        let pattern = text(pattern).into_owned();
        // the same pattern again: one handle for both
        let again = |t: &mut Regexes| {
            let i = *t.by_pattern.get(&pattern)?;
            t.all[i].as_mut()?.1 += 1;
            Some(i as i64)
        };
        if let Some(i) = again(&mut regexes()) {
            return i;
        }
        let crowded = {
            let t = regexes();
            t.by_pattern.len() >= t.sweep.max(256)
        };
        if crowded {
            crate::gc::collect_now();
            crate::gc::close_lost();
            let mut t = regexes();
            t.sweep = 2 * t.by_pattern.len();
        }
        match regex::bytes::Regex::new(&pattern) {
            Ok(r) => {
                let mut t = regexes();
                if let Some(i) = again(&mut t) {
                    return i;
                }
                let i = t.free.pop().unwrap_or_else(|| {
                    t.all.push(None);
                    t.all.len() - 1
                });
                t.all[i] = Some((r, 1));
                t.by_pattern.insert(pattern, i);
                i as i64
            }
            Err(e) => {
                set_error(e.to_string());
                -1
            }
        }
    }
    fn firefly_re_free(id: i64) {
        re_free(id);
    }
    fn firefly_re_error() -> i64 {
        mk_string(&LAST_ERROR.with(|e| e.borrow().clone()))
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
    // at most `max` bytes, 0: any number
    fn firefly_gunzip(s: i64, max: i64) -> i64 {
        unpacked(flate2::read::MultiGzDecoder::new(bytes(s)), max)
    }
    fn firefly_deflate(s: i64, level: i64) -> i64 {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level.clamp(0, 9) as u32));
        let _ = e.write_all(bytes(s));
        mk_str(&e.finish().unwrap_or_default())
    }
    // at most `max` bytes, 0: any number
    fn firefly_inflate(s: i64, max: i64) -> i64 {
        unpacked(flate2::read::ZlibDecoder::new(bytes(s)), max)
    }
}
