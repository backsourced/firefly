//! Arrays, lists and maps.
//!
//! Array: [len][elements...]   compact: 1-byte u8/i8/bool, 2-byte i16/u16, 4-byte i32/u32/f32/char
//!                             elements, 8 bytes for everything else (see `hir::elem_size`)
//! List : [len][cap][data ptr][flags]      (data = separate GC buffer)
//! Map  : see `MapObj` (insertion-ordered hash table)
//!
//! `flags` bit 0 = elements may contain heap pointers (so the GC scans them); for arrays bits 8..15
//! hold the element size in bytes (0 = 8). List elements always occupy 8-byte slots.

use crate::gc::{alloc, alloc_elems, free_now, store_ptr, wb};
use crate::sys::rt_error;
use crate::text::bytes;
use crate::thread::multi;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering::*};

#[inline]
unsafe fn rd(p: i64, word: usize) -> i64 {
    *(p as *const i64).add(word)
}
#[inline]
unsafe fn wr(p: i64, word: usize, v: i64) {
    *(p as *mut i64).add(word) = v;
}

// ---------------------------------------------------------------- arrays

unsafe fn arr_hdr(p: i64) -> (usize, *mut u64) {
    let q = p as *mut u64;
    (*q as usize, q.add(1))
}

/// `at`, once `n` bytes are known to lie there in an array of `len`.
fn part(len: usize, at: i64, n: i64, line: i64) -> usize {
    if at < 0 || n < 0 || at.checked_add(n).is_none_or(|e| e as u64 > len as u64) {
        rt_error(line, &format!("{n} bytes at position {at} are out of bounds: the length is {len}"));
    }
    at as usize
}

fn new_arr(n: usize, scan: bool) -> i64 {
    new_arr_sized(n, scan, 8)
}

/// Element size encoded in array `flags` (bits 8..15; 0 means 8).
fn flag_esz(flags: i64) -> usize {
    match (flags >> 8) & 0xff {
        0 => 8,
        e => e as usize,
    }
}

fn new_arr_sized(n: usize, scan: bool, esz: usize) -> i64 {
    let p = alloc((8 + n * esz + 7) & !7, scan);
    unsafe { *(p as *mut u64) = n as u64 };
    p as i64
}

#[inline(always)]
unsafe fn zip_f(a: i64, b: i64, line: i64, f: impl Fn(f64, f64) -> f64) -> i64 {
    let (n, pa) = arr_hdr(a);
    let (m, pb) = arr_hdr(b);
    if n != m {
        rt_error(line, &format!("array length mismatch: {n} vs {m}"));
    }
    let out = new_arr(n, false);
    let po = (out as *mut u64).add(1);
    for i in 0..n {
        *po.add(i) = f(f64::from_bits(*pa.add(i)), f64::from_bits(*pb.add(i))).to_bits();
    }
    out
}
#[inline(always)]
unsafe fn zip_i(a: i64, b: i64, line: i64, f: impl Fn(i64, i64) -> i64) -> i64 {
    let (n, pa) = arr_hdr(a);
    let (m, pb) = arr_hdr(b);
    if n != m {
        rt_error(line, &format!("array length mismatch: {n} vs {m}"));
    }
    let out = new_arr(n, false);
    let po = (out as *mut u64).add(1);
    for i in 0..n {
        *po.add(i) = f(*pa.add(i) as i64, *pb.add(i) as i64) as u64;
    }
    out
}
#[inline(always)]
unsafe fn map_f(a: i64, s: f64, swap: bool, f: impl Fn(f64, f64) -> f64) -> i64 {
    let (n, pa) = arr_hdr(a);
    let out = new_arr(n, false);
    let po = (out as *mut u64).add(1);
    for i in 0..n {
        let x = f64::from_bits(*pa.add(i));
        *po.add(i) = (if swap { f(s, x) } else { f(x, s) }).to_bits();
    }
    out
}
#[inline(always)]
unsafe fn map_i(a: i64, s: i64, swap: bool, f: impl Fn(i64, i64) -> i64) -> i64 {
    let (n, pa) = arr_hdr(a);
    let out = new_arr(n, false);
    let po = (out as *mut u64).add(1);
    for i in 0..n {
        let x = *pa.add(i) as i64;
        *po.add(i) = (if swap { f(s, x) } else { f(x, s) }) as u64;
    }
    out
}

fn too_big(line: i64, x: i64, y: i64, op: i64) -> i64 {
    rt_error(line, &crate::sys::overflow_text(x, y, op))
}

fn sum_text(what: &str) -> String {
    format!("integer overflow: the {what} does not fit in int")
}

fn idiv(line: i64, x: i64, y: i64) -> i64 {
    if y == 0 {
        rt_error(line, "integer division by zero");
    }
    x.checked_div(y).unwrap_or_else(|| too_big(line, x, y, 3))
}

// ------------------------------------------------------------------ maps

/// Entries are stored in the order they were added: `[key, value]` pairs in `ents`. `idx` is an
/// open-addressing table of `hash tag << 32 | entry + 1` (0 = empty, `GONE` = removed), so a
/// lookup reads an entry only when 32 bits of the hash agree.
#[repr(C)]
struct MapObj {
    len: i64,
    used: i64,
    cap_e: i64,
    cap_i: i64,
    ents: i64,
    /// one byte per entry, nonzero = removed; 0 until something is removed
    dead: i64,
    idx: i64,
    /// 0 = compare keys as 64-bit values, 1 = strings by content, 2 | (n << 8) = n-byte boxed
    /// values bytewise, 3 | (p << 8) = with the functions of the `KeyFns` at address p
    kind: i64,
    kptr: i64,
    vptr: i64,
    /// the entry found last: `m[k] = m[k] + 1` and loops over the map need no search
    last: AtomicI64,
    busy: AtomicU32, // see `Writing`
    /// for string keys, when there is an `idx`: a `Tag` per entry, so that a search does not have
    /// to look at the strings themselves, which lie all over the heap
    tags: i64,
    /// kind 3: counts the changes. The functions of a key type are code of the program and can do
    /// anything, also change the map that is just being searched (see `Search`).
    version: AtomicU32,
}

/// A text of up to 15 bytes in place: its bytes, zeros, and its length in the last byte. All
/// longer texts have the same tag.
type Tag = [u64; 2];
const LONG: Tag = [0, 0xff << 56];

#[inline(always)]
fn tag(b: &[u8]) -> Tag {
    let n = b.len();
    let p = b.as_ptr();
    // SAFETY: each read stays within the `n` bytes
    unsafe {
        let (lo, hi) = if n > 15 {
            return LONG;
        } else if n > 8 {
            ((p as *const u64).read_unaligned(), (p.add(n - 8) as *const u64).read_unaligned() >> (8 * (16 - n)))
        } else if n >= 4 {
            let (a, z) = ((p as *const u32).read_unaligned() as u64, (p.add(n - 4) as *const u32).read_unaligned() as u64);
            (a | z << (8 * (n - 4)), 0)
        } else if n > 0 {
            // first, middle and last byte
            (*p as u64 | (*p.add(n / 2) as u64) << (8 * (n / 2)) | (*p.add(n - 1) as u64) << (8 * (n - 1)), 0)
        } else {
            (0, 0)
        };
        [lo, hi | (n as u64) << 56]
    }
}

/// A map of up to this many entries has no `idx`: comparing them all is as fast, and most maps
/// (the fields of an object, the headers of a request) are small.
const SMALL_MAP: i64 = 8;
const GONE: u64 = 0xffff_ffff;

/// A thread may read a map by mistake while another one changes it. `check_map_read` notices that only when the
/// change has begun before, so a search must stay within the tables whatever happens to them meanwhile:
/// once there are threads, they are only ever replaced by tables that are as large or larger (`map_publish`,
/// `firefly_map_clear`), the old ones stay for as long as a thread looks at them, and a search first
/// takes the size, with these functions, and the tables themselves after it.
impl MapObj {
    /// places in `idx`; 0: there is none
    #[inline(always)]
    fn places(&self) -> usize {
        // SAFETY: an aligned field; other threads write it with `map_publish`
        unsafe { AtomicI64::from_ptr(std::ptr::addr_of!(self.cap_i) as *mut i64).load(Acquire) as usize }
    }
    #[inline(always)]
    fn entries(&self) -> usize {
        // SAFETY: as above
        unsafe { AtomicI64::from_ptr(std::ptr::addr_of!(self.used) as *mut i64).load(Acquire) as usize }
    }
}

// ------------------------------------------------- misuse from several threads

/// Marks a list or map as being changed. Collections are not synchronized; without this, two
/// threads changing one at the same time would corrupt memory. Changes exclude each other, and
/// the thread that comes second gets an error that names the problem. Reading during a change is
/// detected for maps when it is seen to overlap. Programs with a single thread skip all of it.
struct Writing(Option<&'static AtomicU32>);

const SHARED: &str = "changed by two threads at the same time; protect it with a Mutex, or give each thread its own";

impl Writing {
    #[inline(always)]
    fn begin(busy: &'static AtomicU32, what: &str, line: i64) -> Writing {
        if !multi() {
            return Writing(None);
        }
        if busy.swap(1, Acquire) != 0 {
            rt_error(line, &format!("this {what} was {SHARED}"));
        }
        Writing(Some(busy))
    }
    /// The flag of a list: the upper half of its `flags` word.
    #[inline(always)]
    unsafe fn list(l: i64, line: i64) -> Writing {
        Writing::begin(&*((l as *const AtomicU32).add(7)), "list", line)
    }
    #[inline(always)]
    unsafe fn map(mp: i64) -> Writing {
        Writing::begin(&*std::ptr::addr_of!((*(mp as *const MapObj)).busy), "map", 0)
    }
}

impl Drop for Writing {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some(b) = self.0 {
            b.store(0, Release);
        }
    }
}

#[inline(always)]
unsafe fn check_map_read(mp: i64) {
    if multi() && m(mp).busy.load(Acquire) != 0 {
        rt_error(0, "this map was read by one thread while another was changing it; protect it with a Mutex");
    }
}

/// Random, chosen when the program makes its first map: whoever picks the keys (say, the fields
/// of a web request) cannot make them all collide. The order of a map does not depend on it.
static SEED: AtomicU64 = AtomicU64::new(0);

#[cold]
fn new_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let s = std::collections::hash_map::RandomState::new().build_hasher().finish() | 1;
    // two threads can get here at once: the first one wins
    match SEED.compare_exchange(0, s, Relaxed, Relaxed) {
        Ok(_) => s,
        Err(first) => first,
    }
}

#[inline(always)]
fn seed() -> u64 {
    match SEED.load(Relaxed) {
        0 => new_seed(),
        s => s,
    }
}

/// Both halves of the 128-bit product, folded together.
#[inline(always)]
fn fold(a: u64, b: u64) -> u64 {
    let p = a as u128 * b as u128;
    p as u64 ^ (p >> 64) as u64
}

const K0: u64 = 0x9E37_79B9_7F4A_7C15;
const K1: u64 = 0xD1B5_4A32_D192_ED03;

#[inline]
fn hash_bytes(b: &[u8]) -> u64 {
    let word = |i: usize| unsafe { (b.as_ptr().add(i) as *const u64).read_unaligned() };
    let n = b.len();
    let mut h = seed() ^ (n as u64).wrapping_mul(K0);
    if n >= 8 {
        let mut i = 0;
        while i + 8 < n {
            h = fold(h ^ word(i), K1);
            i += 8;
        }
        // the last eight bytes, which may overlap the ones before
        h = fold(h ^ word(n - 8), K1);
    } else {
        h = fold(h ^ tag(b)[0], K1);
    }
    fold(h, K0)
}

/// Compiled functions for keys of a type of the program. Their first argument is the closure
/// they belong to, which they don't use.
struct KeyFns {
    hash: unsafe extern "C" fn(i64, i64) -> i64,
    eq: unsafe extern "C" fn(i64, i64, i64) -> i64,
}

fn key_fns(kind: i64) -> &'static KeyFns {
    unsafe { &*((kind >> 8) as *const KeyFns) }
}

/// The bytes of a boxed value-type key (map kind 2, see the compiler's vlayout.rs).
fn value_key(kind: i64, k: i64) -> &'static [u8] {
    unsafe { std::slice::from_raw_parts(k as *const u8, (kind >> 8) as usize) }
}

#[inline(always)]
fn hash_int(k: i64) -> u64 {
    fold(k as u64 ^ seed(), K0).wrapping_mul(K1).rotate_left(32)
}

/// The hash of a key from what the function of its type gave.
fn spread(h: i64) -> u64 {
    fold(h as u64 ^ seed(), K0).wrapping_mul(K1).rotate_left(32)
}

#[inline]
fn hash_key(kind: i64, k: i64) -> u64 {
    match kind & 0xff {
        0 => hash_int(k),
        1 => hash_bytes(bytes(k)),
        3 => spread(unsafe { (key_fns(kind).hash)(0, k) }),
        _ => hash_bytes(value_key(kind, k)),
    }
}

#[inline]
fn keys_eq(kind: i64, a: i64, b: i64) -> bool {
    if kind & 0xff == 2 {
        return value_key(kind, a) == value_key(kind, b);
    }
    if kind & 0xff == 3 {
        return a == b || unsafe { (key_fns(kind).eq)(0, a, b) } != 0;
    }
    if kind == 1 {
        bytes(a) == bytes(b)
    } else {
        a == b
    }
}

unsafe fn m(p: i64) -> &'static mut MapObj {
    &mut *(p as *mut MapObj)
}

unsafe fn map_alloc_tables(mo: &mut MapObj, cap_e: i64) {
    if cap_e >= GONE as i64 {
        rt_error(0, "a map cannot hold more than 4 billion entries");
    }
    mo.cap_e = cap_e;
    let ents = if cap_e == 0 { 0 } else { alloc(cap_e as usize * 16, mo.kptr != 0 || mo.vptr != 0) as i64 };
    let idx = if cap_e <= SMALL_MAP {
        mo.cap_i = 0;
        0
    } else {
        mo.cap_i = ((cap_e * 2) as u64).next_power_of_two() as i64;
        alloc(mo.cap_i as usize * 8, false) as i64
    };
    // the old tables (map_clear) may only be reachable from here: the barrier logs them
    store_ptr(&mut mo.ents, ents);
    store_ptr(&mut mo.dead, 0);
    store_ptr(&mut mo.idx, idx);
    let tags = if idx != 0 && mo.kind == 1 { alloc(cap_e as usize * 16, false) as i64 } else { 0 };
    store_ptr(&mut mo.tags, tags);
    mo.used = 0;
    mo.last.store(0, Relaxed);
}

#[inline(always)]
unsafe fn key_at(mo: &MapObj, e: usize) -> *mut i64 {
    (mo.ents as *mut i64).add(2 * e)
}

#[inline(always)]
unsafe fn val_at(mo: &MapObj, e: usize) -> *mut i64 {
    (mo.ents as *mut i64).add(2 * e + 1)
}

#[inline(always)]
unsafe fn is_dead(mo: &MapObj, e: usize) -> bool {
    let dead = mo.dead;
    dead != 0 && *(dead as *const u8).add(e) != 0
}

/// The entry for `key` in a map without `idx`.
#[inline]
unsafe fn map_scan(mo: &MapObj, key: i64) -> Option<usize> {
    (0..mo.entries()).find(|&e| !is_dead(mo, e) && keys_eq(mo.kind, *key_at(mo, e), key))
}

/// The hash of `key`, or 0 when the map does not need it.
#[inline(always)]
fn hash_for(mo: &MapObj, key: i64) -> u64 {
    if mo.places() == 0 {
        0
    } else {
        hash_key(mo.kind, key)
    }
}

/// `map_slot` for keys that are texts.
#[inline(never)]
unsafe fn text_slot(mo: &MapObj, key: i64, h: u64) -> Option<usize> {
    let places = mo.places();
    if places == 0 {
        return None;
    }
    let mask = places - 1;
    let mut i = h as usize & mask;
    let text = bytes(key);
    let t = tag(text);
    loop {
        let e = *(mo.idx as *const u64).add(i);
        if e == 0 {
            return None;
        }
        if (e ^ h) >> 32 == 0 && e & GONE != GONE {
            let n = (e & GONE) as usize - 1;
            if *(mo.tags as *const Tag).add(n) == t && (t != LONG || bytes(*key_at(mo, n)) == text) {
                return Some(i);
            }
        }
        i = (i + 1) & mask;
    }
}

/// The place in `idx` of the entry for `key`, given its hash.
#[inline]
unsafe fn map_slot(mo: &MapObj, key: i64, h: u64) -> Option<usize> {
    let places = mo.places();
    if places == 0 {
        return None;
    }
    let mask = places - 1;
    let mut i = h as usize & mask;
    if mo.kind == 1 {
        return text_slot(mo, key, h);
    }
    loop {
        let e = *(mo.idx as *const u64).add(i);
        if e == 0 {
            return None;
        }
        if (e ^ h) >> 32 == 0 && e & GONE != GONE && keys_eq(mo.kind, *key_at(mo, (e & GONE) as usize - 1), key) {
            return Some(i);
        }
        i = (i + 1) & mask;
    }
}

/// The entry for `key`, if it is the one found last or the one after it.
#[inline(always)]
unsafe fn map_recent(mo: &MapObj, key: i64) -> Option<usize> {
    if mo.kind & 0xff == 2 {
        return None; // boxed keys: each lookup makes its own box
    }
    let e = mo.last.load(Relaxed) as usize;
    let used = mo.entries();
    if e < used && *key_at(mo, e) == key && !is_dead(mo, e) {
        return Some(e);
    }
    if e + 1 < used && *key_at(mo, e + 1) == key && !is_dead(mo, e + 1) {
        mo.last.store(e as i64 + 1, Relaxed);
        return Some(e + 1);
    }
    None
}

#[inline]
unsafe fn map_find(mo: &MapObj, key: i64) -> Option<usize> {
    if let Some(e) = map_recent(mo, key) {
        return Some(e);
    }
    let places = mo.places();
    if mo.kind == 0 && places != 0 {
        // In a large map nearly all the time goes into waiting for memory. The processor waits for
        // several searches at once if each has few instructions, so this one is all in one place.
        let h = hash_int(key);
        let mask = places - 1;
        let mut i = h as usize & mask;
        loop {
            let e = *(mo.idx as *const u64).add(i);
            if e == 0 {
                return None;
            }
            if (e ^ h) >> 32 == 0 && e & GONE != GONE {
                let n = (e & GONE) as usize - 1;
                if *key_at(mo, n) == key {
                    found(mo, n);
                    return Some(n);
                }
            }
            i = (i + 1) & mask;
        }
    }
    map_find_hash(mo, key, hash_for(mo, key))
}

#[inline]
unsafe fn map_find_hash(mo: &MapObj, key: i64, h: u64) -> Option<usize> {
    let e = if mo.places() == 0 {
        map_scan(mo, key)?
    } else {
        // (another thread may have emptied the place meanwhile)
        let e = *(mo.idx as *const u64).add(map_slot(mo, key, h)?) & GONE;
        if e == 0 || e == GONE {
            return None;
        }
        e as usize - 1
    };
    found(mo, e);
    Some(e)
}

#[inline(always)]
fn found(mo: &MapObj, e: usize) {
    if !multi() {
        // (with several threads this write would make readers slow each other down)
        mo.last.store(e as i64, Relaxed);
    }
}

unsafe fn map_index_entry(mo: &mut MapObj, ei: usize, h: u64) {
    if mo.kind == 1 {
        *(mo.tags as *mut Tag).add(ei) = tag(bytes(*key_at(mo, ei)));
    }
    let mask = (mo.cap_i - 1) as usize;
    let mut i = h as usize & mask;
    while *(mo.idx as *const u64).add(i) != 0 {
        i = (i + 1) & mask;
    }
    *(mo.idx as *mut u64).add(i) = h >> 32 << 32 | (ei as u64 + 1);
}

/// A search in a map of kind 3. `hash` and `equals` of the keys are functions of the program: they can
/// change this very map, whose tables are then freed or in another place, or end in an error that
/// is caught elsewhere. So nothing is locked while they run, and after each call it is checked that the
/// map is still the same before its tables are looked at again.
struct Search {
    mp: i64,
    fns: &'static KeyFns,
    version: u32,
}

impl Search {
    unsafe fn begin(mp: i64) -> Search {
        check_map_read(mp);
        Search { mp, fns: key_fns(m(mp).kind), version: Search::version(mp) }
    }
    unsafe fn version(mp: i64) -> u32 {
        (*std::ptr::addr_of!((*(mp as *const MapObj)).version)).load(Relaxed)
    }
    unsafe fn check(&self) {
        if Search::version(self.mp) != self.version {
            rt_error(0, "a map was changed while it was being searched, by `equals` or `hash` of one of its keys or by another thread");
        }
    }
    unsafe fn hash(&self, k: i64) -> u64 {
        let h = (self.fns.hash)(0, k);
        self.check();
        spread(h)
    }
    unsafe fn eq(&self, a: i64, b: i64) -> bool {
        a == b || {
            let r = (self.fns.eq)(0, a, b) != 0;
            self.check();
            r
        }
    }
    /// The entry for `key`, and its place in `idx` if the map has one. `h`: its hash, then.
    unsafe fn find(&self, key: i64, h: u64) -> Option<(usize, usize)> {
        // (raw reads each time: a reference would promise that nothing changes meanwhile)
        let mo = self.mp as *const MapObj;
        let places = (*mo).places();
        if places == 0 {
            for e in 0..(*mo).entries() {
                if !is_dead(&*mo, e) && self.eq(*key_at(&*mo, e), key) {
                    return Some((e, 0));
                }
            }
            return None;
        }
        let mask = places - 1;
        let mut i = h as usize & mask;
        loop {
            let e = *((*mo).idx as *const u64).add(i);
            if e == 0 {
                return None;
            }
            let n = (e & GONE) as usize;
            if (e ^ h) >> 32 == 0 && e & GONE != GONE && self.eq(*key_at(&*mo, n - 1), key) {
                return Some((n - 1, i));
            }
            i = (i + 1) & mask;
        }
    }
    unsafe fn hash_if_needed(&self, key: i64) -> u64 {
        if m(self.mp).places() == 0 { 0 } else { self.hash(key) }
    }
    /// Take the map for writing, now that all functions of the program have returned.
    unsafe fn write(&self) -> Writing {
        let w = Writing::map(self.mp);
        if Search::version(self.mp) != self.version {
            drop(w);
            self.check();
            unreachable!();
        }
        (*std::ptr::addr_of!((*(self.mp as *const MapObj)).version)).fetch_add(1, Relaxed);
        w
    }

    unsafe fn set(self, key: i64, val: i64) {
        let mp = self.mp;
        if let Some(e) = map_recent(m(mp), key) {
            let _w = self.write();
            store_ptr(val_at(m(mp), e), val);
            return;
        }
        let mut h = self.hash_if_needed(key);
        if let Some((e, _)) = self.find(key, h) {
            let _w = self.write();
            store_ptr(val_at(m(mp), e), val);
            return;
        }
        let (used, cap, len) = (m(mp).used, m(mp).cap_e, m(mp).len);
        let _w = if used == cap {
            let ncap = if len * 2 > cap { cap * 2 } else { cap.max(4) };
            // all hashes first: afterwards the new tables are made in one go
            let mut hashes = Vec::new();
            if ncap > SMALL_MAP {
                // (kept in memory of the runtime; an error in `hash` leaks it)
                hashes.reserve(len as usize);
                for e in 0..used as usize {
                    if !is_dead(m(mp), e) {
                        hashes.push(self.hash(*key_at(m(mp), e)));
                    }
                }
                h = self.hash(key);
            }
            let w = self.write();
            map_rebuild_with(mp, ncap, |n, _| hashes[n]);
            w
        } else {
            self.write()
        };
        map_append(m(mp), key, val, h);
    }

    unsafe fn remove(self, key: i64) -> i64 {
        let h = self.hash_if_needed(key);
        let Some((e, i)) = self.find(key, h) else { return 0 };
        let _w = self.write();
        let mo = m(self.mp);
        if mo.idx != 0 {
            *(mo.idx as *mut u64).add(i) |= GONE;
        }
        map_drop_entry(mo, e);
        1
    }
}

unsafe fn map_append(mo: &mut MapObj, key: i64, val: i64, h: u64) {
    let e = mo.used as usize;
    *key_at(mo, e) = key;
    *val_at(mo, e) = val;
    mo.used += 1;
    mo.len += 1;
    if mo.idx != 0 {
        map_index_entry(mo, e, h);
    }
}

unsafe fn map_drop_entry(mo: &mut MapObj, e: usize) {
    if mo.dead == 0 {
        let d = alloc(mo.cap_e as usize, false) as i64;
        store_ptr(&mut mo.dead, d);
    }
    *(mo.dead as *mut u8).add(e) = 1;
    if mo.kptr != 0 {
        store_ptr(key_at(mo, e), 0);
    }
    store_ptr(val_at(mo, e), 0);
    mo.len -= 1;
}

/// Does the program itself compare the keys of this map?
#[inline(always)]
unsafe fn by_program(mp: i64) -> bool {
    m(mp).kind & 0xff == 3
}

// (functions of their own: put into the ones for numbers and text, they made these 12% slower)
#[inline(never)]
unsafe fn find_by_program(mp: i64, key: i64) -> i64 {
    if let Some(e) = map_recent(m(mp), key) {
        return e as i64;
    }
    let s = Search::begin(mp);
    let Some((e, _)) = s.find(key, s.hash_if_needed(key)) else { return -1 };
    found(m(mp), e);
    e as i64
}
#[inline(never)]
unsafe fn set_by_program(mp: i64, key: i64, val: i64) {
    Search::begin(mp).set(key, val)
}
#[inline(never)]
unsafe fn remove_by_program(mp: i64, key: i64) -> i64 {
    Search::begin(mp).remove(key)
}

/// Every (key, value) of a map that nothing changes meanwhile, in order.
pub fn map_each(mp: i64, mut f: impl FnMut(i64, i64)) {
    unsafe {
        check_map_read(mp);
        let mo = m(mp);
        for e in 0..mo.entries() {
            if !is_dead(mo, e) {
                f(*key_at(mo, e), *val_at(mo, e));
            }
        }
    }
}

/// The keys (`which` = 0) or values (1) as a list.
unsafe fn map_column(mp: i64, which: usize) -> i64 {
    check_map_read(mp);
    let l = firefly_list_new(if which == 0 { m(mp).kptr } else { m(mp).vptr });
    let mo = m(mp);
    let room = mo.len;
    list_reserve(l, room);
    let to = rd(l, 2) as *mut i64;
    let mut n = 0;
    for e in 0..mo.entries() {
        // (`room`: another thread can add to the map meanwhile)
        if n < room as usize && !is_dead(mo, e) {
            *to.add(n) = *key_at(mo, e).add(which);
            n += 1;
        }
    }
    wr(l, 0, n as i64);
    l
}

unsafe fn map_rebuild(mp: i64, new_cap: i64) {
    let kind = m(mp).kind;
    map_rebuild_with(mp, new_cap, |_, k| hash_key(kind, k));
}

/// Give a map new tables, which are at least as large as the old ones: the sizes last, for those who read by
/// mistake (see `places`).
unsafe fn map_publish(mo: &mut MapObj, new: &MapObj) {
    use std::sync::atomic::fence;
    mo.ents = new.ents;
    mo.dead = new.dead;
    mo.tags = new.tags;
    fence(Release);
    mo.idx = new.idx;
    fence(Release);
    mo.cap_i = new.cap_i;
    mo.cap_e = new.cap_e;
    mo.used = new.used;
    mo.last.store(0, Relaxed);
}

/// `hash`: the hash of a key, given its number among those that are left.
unsafe fn map_rebuild_with(mp: i64, new_cap: i64, hash: impl Fn(usize, i64) -> u64) {
    let (old_ents, old_dead, old_idx, old_tags, old_used) = {
        let mo = m(mp);
        (mo.ents, mo.dead, mo.idx, mo.tags, mo.used)
    };
    // the old tables stay referenced from this frame while we allocate
    let mut tmp = std::ptr::read(m(mp));
    map_alloc_tables(&mut tmp, new_cap);
    let mut n = 0usize;
    for e in 0..old_used as usize {
        if !is_dead(m(mp), e) {
            let from = (old_ents as *const i64).add(2 * e);
            *key_at(&tmp, n) = *from;
            *val_at(&tmp, n) = *from.add(1);
            if tmp.idx != 0 {
                let h = hash(n, *from);
                map_index_entry(&mut tmp, n, h);
            }
            n += 1;
        }
    }
    tmp.used = n as i64;
    // the old tables were copied into new (unscanned) ones: log them for the marker
    let mo = m(mp);
    wb(&mo.ents);
    wb(&mo.dead);
    wb(&mo.idx);
    wb(&mo.tags);
    map_publish(m(mp), &tmp);
    free_now(old_ents as usize);
    free_now(old_idx as usize);
    free_now(old_tags as usize);
    std::hint::black_box((old_ents, old_dead, old_idx, old_tags));
}

#[inline(always)]
unsafe fn list_push(l: i64, v: i64) {
    let (len, cap) = (rd(l, 0), rd(l, 1));
    if len == cap {
        list_reserve(l, if cap == 0 { 4 } else { cap * 2 });
    }
    if is_flat(l) {
        std::ptr::copy_nonoverlapping(v as *const i64, elem(l, len), words(l));
        wr(l, 0, len + 1);
        return;
    }
    let d = rd(l, 2);
    *(d as *mut i64).add(len as usize) = v;
    wr(l, 0, len + 1);
}

/// The part of a list's `flags` that lasts: bit 0 = look for pointers, bits 8..16 = the bytes of an
/// element that is a value with several fields (0: every element is one word). Values with fields
/// come to these functions, and leave them, as the address of a copy.
const LIST_KIND: i64 = 0xff01;

unsafe fn is_flat(l: i64) -> bool {
    rd(l, 3) & 0xff00 != 0
}

/// How many words an element of this list takes.
unsafe fn words(l: i64) -> usize {
    ((rd(l, 3) >> 8 & 0xff) as usize / 8).max(1)
}

unsafe fn elem(l: i64, i: i64) -> *mut i64 {
    (rd(l, 2) as *mut i64).add(i as usize * words(l))
}

unsafe fn wb_words(p: *const i64, n: usize) {
    for k in 0..n {
        wb(p.add(k));
    }
}

/// Take element `i` out: the others move up to its place.
unsafe fn list_take(l: i64, i: i64, to: *mut i64) {
    let (len, w) = (rd(l, 0), words(l));
    std::ptr::copy_nonoverlapping(elem(l, i), to, w);
    if rd(l, 3) & 1 != 0 {
        wb_words(elem(l, i), w);
        if i + 1 < len {
            crate::gc::moves_down(rd(l, 2), len as usize * w);
        }
    }
    std::ptr::copy(elem(l, i + 1), elem(l, i), (len - 1 - i) as usize * w);
    elem(l, len - 1).write_bytes(0, w);
    wr(l, 0, len - 1);
}

/// A new list of `n` numbers.
pub(crate) fn list_of(n: usize, items: impl Iterator<Item = i64>) -> i64 {
    let l = firefly_list_new(0);
    if n > 0 {
        // SAFETY: a list nobody else has yet, with room for `n`
        unsafe {
            list_reserve(l, n as i64);
            let to = std::slice::from_raw_parts_mut(rd(l, 2) as *mut i64, n);
            let k = to.iter_mut().zip(items).map(|(a, b)| *a = b).count();
            wr(l, 0, k as i64);
        }
    }
    l
}

/// Room for at least `want` elements.
unsafe fn list_reserve(l: i64, want: i64) {
    if want <= rd(l, 1) {
        return;
    }
    let len = rd(l, 0);
    let w = words(l);
    let nd = alloc_elems(want as usize * 8 * w, rd(l, 3) & 1 != 0, len as usize * 8 * w) as i64;
    let od = rd(l, 2);
    if len > 0 {
        std::ptr::copy_nonoverlapping(od as *const i64, nd as *mut i64, len as usize * w);
    }
    store_ptr((l as *mut i64).add(2), nd);
    // (for a thread that reads by mistake: the new place before the larger length, see `clear`)
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    wr(l, 1, want);
    free_now(od as usize);
}

/// No list gets room for more elements than this (as many as an array can have).
const MOST: i64 = 1 << 36;

/// The first eight bytes of a text as a number that sorts the same way: most comparisons end here.
fn prefix(b: &[u8]) -> u64 {
    let mut p = [0u8; 8];
    let n = b.len().min(8);
    p[..n].copy_from_slice(&b[..n]);
    u64::from_be_bytes(p)
}

/// Sorts `d` by the order `<` has in Firefly for the element kind (see `hir::sort_kind`).
unsafe fn sort_slots(d: &mut [i64], kind: i64) {
    match kind {
        0 => d.sort_unstable(),
        1 => d.sort_unstable_by_key(|v| *v as u64),
        // equal floats can differ (0.0 and -0.0), so their order is kept; NaN goes last
        2 => d.sort_by(|a, b| {
            let (a, b) = (f64::from_bits(*a as u64), f64::from_bits(*b as u64));
            a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
        }),
        _ => {
            let mut v: Vec<(u64, i64)> = d.iter().map(|s| (prefix(bytes(*s)), *s)).collect();
            v.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| bytes(a.1).cmp(bytes(b.1))));
            for (slot, x) in d.iter_mut().zip(&v) {
                *slot = x.1;
            }
        }
    }
}

crate::rt_functions! { table_coll;
    fn firefly_arr_new(n: i64, flags: i64, line: i64) -> i64 {
        if n < 0 {
            rt_error(line, &format!("cannot create an array of negative length {n}"));
        }
        if n > (1i64 << 36) {
            rt_error(line, &format!("array length {n} is too large"));
        }
        new_arr_sized(n as usize, flags & 1 != 0, flag_esz(flags))
    }
    fn firefly_arr_copy(a: i64, flags: i64) -> i64 {
        unsafe {
            let (n, p) = arr_hdr(a);
            let esz = flag_esz(flags);
            let out = new_arr_sized(n, flags & 1 != 0, esz);
            std::ptr::copy_nonoverlapping(p as *const u8, (out as *mut u8).add(8), n * esz);
            out
        }
    }
    // `u8[]` of the library's `Bytes`: n bytes of `a` from `from` to `b` at `at` (may overlap)
    fn firefly_bytes_copy(a: i64, from: i64, b: i64, at: i64, n: i64, line: i64) {
        unsafe {
            let ((la, pa), (lb, pb)) = (arr_hdr(a), arr_hdr(b));
            let (from, to, n) = (part(la, from, n, line), part(lb, at, n, line), n as usize);
            std::ptr::copy((pa as *const u8).add(from), (pb as *mut u8).add(to), n);
        }
    }
    fn firefly_bytes_put_text(b: i64, at: i64, s: i64, line: i64) {
        let s = crate::text::bytes(s);
        unsafe {
            let (len, p) = arr_hdr(b);
            std::ptr::copy_nonoverlapping(s.as_ptr(), (p as *mut u8).add(part(len, at, s.len() as i64, line)), s.len());
        }
    }
    fn firefly_bytes_text(a: i64, from: i64, n: i64, line: i64) -> i64 {
        unsafe {
            let (len, p) = arr_hdr(a);
            crate::text::mk_str(std::slice::from_raw_parts((p as *const u8).add(part(len, from, n, line)), n as usize))
        }
    }
    fn firefly_arr_aa_f(op: i64, a: i64, b: i64, line: i64) -> i64 {
        unsafe {
            match op {
                0 => zip_f(a, b, line, |x, y| x + y),
                1 => zip_f(a, b, line, |x, y| x - y),
                2 => zip_f(a, b, line, |x, y| x * y),
                _ => zip_f(a, b, line, |x, y| x / y),
            }
        }
    }
    fn firefly_arr_aa_i(op: i64, a: i64, b: i64, line: i64) -> i64 {
        unsafe {
            match op {
                0 => zip_i(a, b, line, |x, y| x.checked_add(y).unwrap_or_else(|| too_big(line, x, y, 0))),
                1 => zip_i(a, b, line, |x, y| x.checked_sub(y).unwrap_or_else(|| too_big(line, x, y, 1))),
                2 => zip_i(a, b, line, |x, y| x.checked_mul(y).unwrap_or_else(|| too_big(line, x, y, 2))),
                _ => zip_i(a, b, line, |x, y| idiv(line, x, y)),
            }
        }
    }
    fn firefly_arr_as_f(op: i64, a: i64, s: f64, line: i64) -> i64 {
        let _ = line;
        unsafe {
            match op {
                0 => map_f(a, s, false, |x, y| x + y),
                1 => map_f(a, s, false, |x, y| x - y),
                2 => map_f(a, s, false, |x, y| x * y),
                _ => map_f(a, s, false, |x, y| x / y),
            }
        }
    }
    fn firefly_arr_sa_f(op: i64, s: f64, a: i64, line: i64) -> i64 {
        let _ = line;
        unsafe {
            match op {
                0 => map_f(a, s, true, |x, y| x + y),
                1 => map_f(a, s, true, |x, y| x - y),
                2 => map_f(a, s, true, |x, y| x * y),
                _ => map_f(a, s, true, |x, y| x / y),
            }
        }
    }
    fn firefly_arr_as_i(op: i64, a: i64, s: i64, line: i64) -> i64 {
        unsafe {
            match op {
                0 => map_i(a, s, false, |x, y| x.checked_add(y).unwrap_or_else(|| too_big(line, x, y, 0))),
                1 => map_i(a, s, false, |x, y| x.checked_sub(y).unwrap_or_else(|| too_big(line, x, y, 1))),
                2 => map_i(a, s, false, |x, y| x.checked_mul(y).unwrap_or_else(|| too_big(line, x, y, 2))),
                _ => map_i(a, s, false, |x, y| idiv(line, x, y)),
            }
        }
    }
    fn firefly_arr_sa_i(op: i64, s: i64, a: i64, line: i64) -> i64 {
        unsafe {
            match op {
                0 => map_i(a, s, true, |x, y| x.checked_add(y).unwrap_or_else(|| too_big(line, x, y, 0))),
                1 => map_i(a, s, true, |x, y| x.checked_sub(y).unwrap_or_else(|| too_big(line, x, y, 1))),
                2 => map_i(a, s, true, |x, y| x.checked_mul(y).unwrap_or_else(|| too_big(line, x, y, 2))),
                _ => map_i(a, s, true, |x, y| idiv(line, x, y)),
            }
        }
    }
    fn firefly_sum_f(a: i64) -> f64 {
        unsafe {
            let (n, p) = arr_hdr(a);
            let mut s = 0.0;
            for i in 0..n {
                s += f64::from_bits(*p.add(i));
            }
            s
        }
    }
    fn firefly_sum_i(a: i64, line: i64) -> i64 {
        unsafe {
            let (n, p) = arr_hdr(a);
            // halves, so that no step can overflow and the loop still runs on vectors
            let (mut hi, mut lo) = (0i64, 0u64);
            for i in 0..n {
                let x = *p.add(i) as i64;
                hi = hi.wrapping_add(x >> 32);
                lo = lo.wrapping_add(x as u32 as u64);
            }
            i64::try_from(((hi as i128) << 32) + lo as i128).unwrap_or_else(|_| rt_error(line, &sum_text("sum")))
        }
    }
    fn firefly_dot_f(a: i64, b: i64, line: i64) -> f64 {
        unsafe {
            let (n, pa) = arr_hdr(a);
            let (k, pb) = arr_hdr(b);
            if n != k {
                rt_error(line, &format!("array length mismatch: {n} vs {k}"));
            }
            let mut s = 0.0;
            for i in 0..n {
                s += f64::from_bits(*pa.add(i)) * f64::from_bits(*pb.add(i));
            }
            s
        }
    }
    fn firefly_dot_i(a: i64, b: i64, line: i64) -> i64 {
        unsafe {
            let (n, pa) = arr_hdr(a);
            let (k, pb) = arr_hdr(b);
            if n != k {
                rt_error(line, &format!("array length mismatch: {n} vs {k}"));
            }
            let mut s = 0i128;
            for i in 0..n {
                s += (*pa.add(i) as i64 as i128) * (*pb.add(i) as i64 as i128);
            }
            i64::try_from(s).unwrap_or_else(|_| rt_error(line, &sum_text("dot product")))
        }
    }

    // ------------------------------------------------------------- lists
    fn firefly_list_new(flags: i64) -> i64 {
        let l = alloc(32, true) as i64;
        unsafe {
            wr(l, 0, 0);
            wr(l, 1, 0);
            wr(l, 2, 0);
            wr(l, 3, flags & LIST_KIND);
        }
        l
    }
    fn firefly_list_push(l: i64, v: i64) {
        unsafe {
            let _w = Writing::list(l, 0);
            list_push(l, v);
        }
    }
    fn firefly_list_reserve(l: i64, n: i64) {
        // (without this, the size in bytes would not fit in 64 bits: a small buffer with a large
        // capacity, and `push` writing behind it)
        if n > MOST {
            rt_error(0, &format!("a list cannot have room for {n} elements"));
        }
        unsafe {
            let _w = Writing::list(l, 0);
            list_reserve(l, n);
        }
    }
    fn firefly_list_filled(l: i64, n: i64) {
        unsafe { wr(l, 0, n) }
    }
    fn firefly_list_copy(l: i64) -> i64 {
        let out = unsafe { firefly_list_new(rd(l, 3)) };
        firefly_list_extend(out, l);
        out
    }
    fn firefly_list_extend(l: i64, other: i64) {
        unsafe {
            let _w = Writing::list(l, 0);
            let (len, more) = (rd(l, 0), rd(other, 0));
            if more == 0 {
                return;
            }
            if len + more > rd(l, 1) {
                list_reserve(l, (len + more).max(rd(l, 1) * 2));
            }
            // read again: `other` can be `l` itself
            std::ptr::copy_nonoverlapping(elem(other, 0), elem(l, len), more as usize * words(l));
            wr(l, 0, len + more);
        }
    }
    // `n` elements of `other` from `from` on, which the caller has checked
    fn firefly_list_extend_part(l: i64, other: i64, from: i64, n: i64) {
        unsafe {
            let _w = Writing::list(l, 0);
            let have = rd(other, 0);
            if from < 0 || n <= 0 || n > have || from > have - n {
                return;
            }
            let len = rd(l, 0);
            if len + n > rd(l, 1) {
                list_reserve(l, (len + n).max(rd(l, 1) * 2));
            }
            std::ptr::copy_nonoverlapping(elem(other, from), elem(l, len), n as usize * words(l));
            wr(l, 0, len + n);
        }
    }
    fn firefly_list_sort(l: i64, kind: i64) -> i64 {
        unsafe {
            let _w = Writing::list(l, 0);
            let n = rd(l, 0) as usize;
            if n > 1 {
                let d = std::slice::from_raw_parts_mut(rd(l, 2) as *mut i64, n);
                if kind == 3 {
                    // the collector may have looked at part of the list already
                    for slot in d.iter() {
                        wb(slot);
                    }
                }
                sort_slots(d, kind);
            }
        }
        1
    }
    fn firefly_list_pop(l: i64, line: i64) -> i64 {
        unsafe {
            let w = Writing::list(l, line);
            let len = rd(l, 0);
            if len == 0 {
                drop(w);
                rt_error(line, "pop from an empty list");
            }
            let d = rd(l, 2);
            let v = *(d as *const i64).add(len as usize - 1);
            store_ptr((d as *mut i64).add(len as usize - 1), 0);
            wr(l, 0, len - 1);
            v
        }
    }
    // the last element of a list of values with several fields, as a copy of its own
    fn firefly_list_pop_value(l: i64, line: i64) -> i64 {
        unsafe {
            if rd(l, 0) == 0 {
                rt_error(line, "pop from an empty list");
            }
            // (made first: it can start the collector)
            let out = alloc(8 * words(l), rd(l, 3) & 1 != 0);
            let w = Writing::list(l, line);
            let len = rd(l, 0);
            if len == 0 {
                drop(w);
                rt_error(line, "pop from an empty list");
            }
            list_take(l, len - 1, out as *mut i64);
            out as i64
        }
    }
    fn firefly_list_remove_value(l: i64, i: i64, line: i64) -> i64 {
        unsafe {
            let out = alloc(8 * words(l), rd(l, 3) & 1 != 0);
            let w = Writing::list(l, line);
            let len = rd(l, 0);
            if i < 0 || i >= len {
                drop(w);
                rt_error(line, &format!("remove index {i} is out of bounds for list of length {len}"));
            }
            list_take(l, i, out as *mut i64);
            out as i64
        }
    }
    // a list of copies (the keys or values of a map) as a list of the values themselves
    fn firefly_list_of_values(boxes: i64, flags: i64) -> i64 {
        let l = firefly_list_new(flags);
        unsafe {
            let n = rd(boxes, 0);
            list_reserve(l, n);
            for i in 0..n {
                list_push(l, *elem(boxes, i));
            }
        }
        l
    }
    fn firefly_list_insert(l: i64, i: i64, v: i64, line: i64) {
        unsafe {
            let w = Writing::list(l, line);
            let len = rd(l, 0);
            if i < 0 || i > len {
                drop(w);
                rt_error(line, &format!("insert index {i} is out of bounds for list of length {len}"));
            }
            if len == rd(l, 1) {
                list_reserve(l, if len == 0 { 4 } else { len * 2 });
            }
            // every value overwritten here is still in the list one place further on
            std::ptr::copy(elem(l, i), elem(l, i + 1), (len - i) as usize * words(l));
            if is_flat(l) {
                std::ptr::copy_nonoverlapping(v as *const i64, elem(l, i), words(l));
            } else {
                *elem(l, i) = v;
            }
            wr(l, 0, len + 1);
        }
    }
    fn firefly_list_remove(l: i64, i: i64, line: i64) -> i64 {
        unsafe {
            let w = Writing::list(l, line);
            let len = rd(l, 0);
            if i < 0 || i >= len {
                drop(w);
                rt_error(line, &format!("remove index {i} is out of bounds for list of length {len}"));
            }
            let mut v = 0;
            list_take(l, i, &mut v);
            v
        }
    }
    fn firefly_list_clear(l: i64) {
        unsafe {
            let _w = Writing::list(l, 0);
            let len = rd(l, 0);
            wr(l, 0, 0);
            if multi() {
                // Another thread may be reading by mistake, and has compared its index with the old length
                // already. So once there are threads, the elements of a list never move to a smaller
                // place: that reader finds an old element or an empty one, not the memory behind them.
                let d = rd(l, 2) as *mut i64;
                for k in 0..if rd(l, 3) & 1 != 0 { len as usize * words(l) } else { 0 } {
                    store_ptr(d.add(k), 0);
                }
                return;
            }
            wr(l, 1, 0);
            store_ptr((l as *mut i64).add(2), 0);
        }
    }

    // -------------------------------------------------------------- maps
    fn firefly_map_new(kind: i64, kptr: i64, vptr: i64) -> i64 {
        let p = alloc(std::mem::size_of::<MapObj>(), true) as i64;
        unsafe {
            let mo = m(p);
            mo.kind = kind;
            mo.kptr = kptr;
            mo.vptr = vptr;
            mo.len = 0;
            map_alloc_tables(mo, 0);
        }
        p
    }
    // a map whose keys are compared by the closures `hash` and `eq` (which capture nothing)
    fn firefly_map_new_by(hash: i64, eq: i64, vptr: i64) -> i64 {
        // one KeyFns per key type, for good
        static KNOWN: std::sync::Mutex<std::collections::BTreeMap<usize, usize>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
        let (h, e) = unsafe { (*(hash as *const usize), *(eq as *const usize)) };
        let p = *KNOWN.lock().unwrap_or_else(|e| e.into_inner()).entry(h).or_insert_with(|| {
            // SAFETY: a closure is [fnptr, captures...]
            let f = unsafe { KeyFns { hash: std::mem::transmute(h), eq: std::mem::transmute(e) } };
            Box::into_raw(Box::new(f)) as usize
        });
        firefly_map_new(3 | (p as i64) << 8, 1, vptr)
    }
    fn firefly_hash_str(s: i64) -> i64 {
        hash_bytes(bytes(s)) as i64
    }
    fn firefly_hash_float(x: f64) -> i64 {
        // (0.0 and -0.0 are equal)
        (if x == 0.0 { 0 } else { x.to_bits() }) as i64
    }
    fn firefly_hash_mix(h: i64, x: i64) -> i64 {
        fold(h as u64 ^ K0, x as u64 ^ K1) as i64
    }
    fn firefly_map_len(mp: i64) -> i64 {
        unsafe { m(mp).len }
    }
    fn firefly_map_has(mp: i64, key: i64) -> i64 {
        unsafe {
            if by_program(mp) {
                return (firefly_map_find(mp, key) >= 0) as i64;
            }
            check_map_read(mp);
            map_find(m(mp), key).is_some() as i64
        }
    }
    fn firefly_map_get(mp: i64, key: i64, line: i64) -> i64 {
        unsafe {
            check_map_read(mp);
            let e = if by_program(mp) { usize::try_from(find_by_program(mp, key)).ok() } else { map_find(m(mp), key) };
            match e {
                Some(e) => *val_at(m(mp), e),
                None if m(mp).kind == 1 => {
                    let key: String = crate::text::text(key).chars().take(80).collect();
                    rt_error(line, &format!("key not found in map: {key:?}"))
                }
                None => rt_error(line, "key not found in map"),
            }
        }
    }
    // the entry number for a key, or -1; good until the map changes
    fn firefly_map_find(mp: i64, key: i64) -> i64 {
        unsafe {
            check_map_read(mp);
            if by_program(mp) {
                return find_by_program(mp, key);
            }
            map_find(m(mp), key).map_or(-1, |e| e as i64)
        }
    }
    fn firefly_map_at(mp: i64, e: i64) -> i64 {
        unsafe { *val_at(m(mp), e as usize) }
    }
    fn firefly_map_set(mp: i64, key: i64, val: i64) {
        unsafe {
            if by_program(mp) {
                return set_by_program(mp, key, val);
            }
            let _w = Writing::map(mp);
            if let Some(e) = map_recent(m(mp), key) {
                store_ptr(val_at(m(mp), e), val);
                return;
            }
            let mut h = hash_for(m(mp), key);
            if let Some(e) = map_find_hash(m(mp), key, h) {
                store_ptr(val_at(m(mp), e), val);
                return;
            }
            if m(mp).used == m(mp).cap_e {
                let cap = m(mp).cap_e;
                let ncap = if m(mp).len * 2 > cap { cap * 2 } else { cap.max(4) };
                map_rebuild(mp, ncap);
                h = hash_for(m(mp), key);
            }
            map_append(m(mp), key, val, h);
        }
    }
    fn firefly_map_remove(mp: i64, key: i64) -> i64 {
        unsafe {
            if by_program(mp) {
                return remove_by_program(mp, key);
            }
            let _w = Writing::map(mp);
            let mo = m(mp);
            let e = if mo.idx == 0 {
                let Some(e) = map_scan(mo, key) else { return 0 };
                e
            } else {
                let Some(i) = map_slot(mo, key, hash_key(mo.kind, key)) else { return 0 };
                let slot = (mo.idx as *mut u64).add(i);
                let e = (*slot & GONE) as usize - 1;
                *slot |= GONE;
                e
            };
            map_drop_entry(mo, e);
            1
        }
    }
    fn firefly_map_clear(mp: i64) {
        unsafe {
            let _w = Writing::map(mp);
            let mo = m(mp);
            mo.version.fetch_add(1, Relaxed);
            mo.len = 0;
            if multi() {
                // the tables stay, empty (see `places`)
                let used = mo.used as usize;
                mo.used = 0;
                if mo.idx != 0 {
                    std::ptr::write_bytes(mo.idx as *mut u64, 0, mo.cap_i as usize);
                }
                store_ptr(&mut mo.dead, 0);
                for e in 0..used {
                    if mo.kptr != 0 {
                        store_ptr(key_at(mo, e), 0);
                    }
                    if mo.vptr != 0 {
                        store_ptr(val_at(mo, e), 0);
                    }
                }
                mo.last.store(0, Relaxed);
                return;
            }
            map_alloc_tables(mo, 0);
        }
    }
    fn firefly_map_keys(mp: i64) -> i64 {
        unsafe { map_column(mp, 0) }
    }
    fn firefly_map_values(mp: i64) -> i64 {
        unsafe { map_column(mp, 1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tags_tell_short_texts_apart() {
        let all = b"abcdefghijklmnopqrstuvwxyz";
        for n in 0..=15 {
            let mut want = [0u8; 16];
            want[..n].copy_from_slice(&all[..n]);
            want[15] = n as u8;
            let t = tag(&all[..n]);
            assert_eq!([t[0].to_le_bytes(), t[1].to_le_bytes()].concat(), want, "{n} bytes");
        }
        assert_eq!(tag(&all[..16]), LONG);
        assert_eq!(tag(&[0; 3])[1] >> 56, 3);
    }
}
