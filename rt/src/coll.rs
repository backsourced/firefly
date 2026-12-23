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
use std::sync::atomic::{AtomicU32, Ordering::*};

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

fn idiv(line: i64, x: i64, y: i64) -> i64 {
    if y == 0 {
        rt_error(line, "integer division by zero");
    }
    x.wrapping_div(y)
}

// ------------------------------------------------------------------ maps

#[repr(C)]
struct MapObj {
    len: i64,
    used: i64,
    cap_e: i64,
    cap_i: i64,
    keys: i64,
    vals: i64,
    live: i64,
    idx: i64,
    kind: i64, // 0 = compare keys as 64-bit values, 1 = strings by content, 2 | (n << 8) = n-byte boxed values bytewise
    kptr: i64,
    vptr: i64,
    busy: AtomicU32, // see `Writing`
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

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The bytes of a boxed value-type key (map kind 2, see the compiler's vlayout.rs).
fn value_key(kind: i64, k: i64) -> &'static [u8] {
    unsafe { std::slice::from_raw_parts(k as *const u8, (kind >> 8) as usize) }
}

fn hash_key(kind: i64, k: i64) -> u64 {
    if kind & 0xff == 2 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in value_key(kind, k) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        return splitmix(h);
    }
    if kind == 1 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes(k) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        splitmix(h)
    } else {
        splitmix(k as u64)
    }
}

fn keys_eq(kind: i64, a: i64, b: i64) -> bool {
    if kind & 0xff == 2 {
        return value_key(kind, a) == value_key(kind, b);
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
    mo.cap_e = cap_e;
    mo.cap_i = ((cap_e * 2) as u64).next_power_of_two() as i64;
    let keys = alloc(cap_e as usize * 8, mo.kptr != 0) as i64;
    let vals = alloc(cap_e as usize * 8, mo.vptr != 0) as i64;
    let live = alloc(cap_e as usize, false) as i64;
    let idx = alloc(mo.cap_i as usize * 8, false) as i64;
    // the old tables (map_clear) may only be reachable from here: the barrier logs them
    store_ptr(&mut mo.keys, keys);
    store_ptr(&mut mo.vals, vals);
    store_ptr(&mut mo.live, live);
    store_ptr(&mut mo.idx, idx);
    mo.used = 0;
}

unsafe fn map_find(mo: &MapObj, key: i64) -> Option<usize> {
    let mask = (mo.cap_i - 1) as usize;
    let mut i = hash_key(mo.kind, key) as usize & mask;
    loop {
        let e = *(mo.idx as *const i64).add(i);
        if e == 0 {
            return None;
        }
        let ei = (e - 1) as usize;
        if *(mo.live as *const u8).add(ei) != 0 && keys_eq(mo.kind, *(mo.keys as *const i64).add(ei), key) {
            return Some(ei);
        }
        i = (i + 1) & mask;
    }
}

unsafe fn map_index_entry(mo: &mut MapObj, ei: usize) {
    let mask = (mo.cap_i - 1) as usize;
    let key = *(mo.keys as *const i64).add(ei);
    let mut i = hash_key(mo.kind, key) as usize & mask;
    while *(mo.idx as *const i64).add(i) != 0 {
        i = (i + 1) & mask;
    }
    *(mo.idx as *mut i64).add(i) = ei as i64 + 1;
}

unsafe fn map_rebuild(mp: i64, new_cap: i64) {
    let (old_keys, old_vals, old_live, old_used) = {
        let mo = m(mp);
        (mo.keys, mo.vals, mo.live, mo.used)
    };
    // the old tables stay referenced from this frame while we allocate
    let mut tmp = MapObj { ..std::ptr::read(m(mp)) };
    map_alloc_tables(&mut tmp, new_cap);
    let mut n = 0usize;
    for e in 0..old_used as usize {
        if *(old_live as *const u8).add(e) != 0 {
            *(tmp.keys as *mut i64).add(n) = *(old_keys as *const i64).add(e);
            *(tmp.vals as *mut i64).add(n) = *(old_vals as *const i64).add(e);
            *(tmp.live as *mut u8).add(n) = 1;
            n += 1;
        }
    }
    tmp.used = n as i64;
    for e in 0..n {
        map_index_entry(&mut tmp, e);
    }
    // the old tables were copied into new (unscanned) ones: log them for the marker
    let mo = m(mp);
    wb(&mo.keys);
    wb(&mo.vals);
    wb(&mo.live);
    wb(&mo.idx);
    std::ptr::write(m(mp), tmp);
    std::hint::black_box((old_keys, old_vals, old_live));
}

#[inline(always)]
unsafe fn list_push(l: i64, v: i64) {
    let (len, cap) = (rd(l, 0), rd(l, 1));
    if len == cap {
        list_reserve(l, if cap == 0 { 4 } else { cap * 2 });
    }
    let d = rd(l, 2);
    *(d as *mut i64).add(len as usize) = v;
    wr(l, 0, len + 1);
}

/// Room for at least `want` elements.
unsafe fn list_reserve(l: i64, want: i64) {
    if want <= rd(l, 1) {
        return;
    }
    let len = rd(l, 0);
    let nd = alloc_elems(want as usize * 8, rd(l, 3) & 1 != 0, len as usize * 8) as i64;
    let od = rd(l, 2);
    if len > 0 {
        std::ptr::copy_nonoverlapping(od as *const i64, nd as *mut i64, len as usize);
    }
    store_ptr((l as *mut i64).add(2), nd);
    wr(l, 1, want);
    free_now(od as usize);
}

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
                0 => zip_i(a, b, line, |x, y| x.wrapping_add(y)),
                1 => zip_i(a, b, line, |x, y| x.wrapping_sub(y)),
                2 => zip_i(a, b, line, |x, y| x.wrapping_mul(y)),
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
                0 => map_i(a, s, false, |x, y| x.wrapping_add(y)),
                1 => map_i(a, s, false, |x, y| x.wrapping_sub(y)),
                2 => map_i(a, s, false, |x, y| x.wrapping_mul(y)),
                _ => map_i(a, s, false, |x, y| idiv(line, x, y)),
            }
        }
    }
    fn firefly_arr_sa_i(op: i64, s: i64, a: i64, line: i64) -> i64 {
        unsafe {
            match op {
                0 => map_i(a, s, true, |x, y| x.wrapping_add(y)),
                1 => map_i(a, s, true, |x, y| x.wrapping_sub(y)),
                2 => map_i(a, s, true, |x, y| x.wrapping_mul(y)),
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
    fn firefly_sum_i(a: i64) -> i64 {
        unsafe {
            let (n, p) = arr_hdr(a);
            let mut s = 0i64;
            for i in 0..n {
                s = s.wrapping_add(*p.add(i) as i64);
            }
            s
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
            let mut s = 0i64;
            for i in 0..n {
                s = s.wrapping_add((*pa.add(i) as i64).wrapping_mul(*pb.add(i) as i64));
            }
            s
        }
    }

    // ------------------------------------------------------------- lists
    fn firefly_list_new(flags: i64) -> i64 {
        let l = alloc(32, true) as i64;
        unsafe {
            wr(l, 0, 0);
            wr(l, 1, 0);
            wr(l, 2, 0);
            wr(l, 3, flags & 1);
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
            std::ptr::copy_nonoverlapping(rd(other, 2) as *const i64, (rd(l, 2) as *mut i64).add(len as usize), more as usize);
            wr(l, 0, len + more);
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
    fn firefly_list_insert(l: i64, i: i64, v: i64, line: i64) {
        unsafe {
            let w = Writing::list(l, line);
            let len = rd(l, 0);
            if i < 0 || i > len {
                drop(w);
                rt_error(line, &format!("insert index {i} is out of bounds for list of length {len}"));
            }
            list_push(l, 0);
            let d = rd(l, 2) as *mut i64;
            let mut k = len;
            while k > i {
                // every value overwritten here is still in the list one slot further on
                *d.add(k as usize) = *d.add(k as usize - 1);
                k -= 1;
            }
            *d.add(i as usize) = v;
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
            let d = rd(l, 2) as *mut i64;
            let v = *d.add(i as usize);
            wb(d.add(i as usize));
            for k in i as usize..len as usize - 1 {
                *d.add(k) = *d.add(k + 1);
            }
            *d.add(len as usize - 1) = 0;
            wr(l, 0, len - 1);
            v
        }
    }
    fn firefly_list_clear(l: i64) {
        unsafe {
            let _w = Writing::list(l, 0);
            wr(l, 0, 0);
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
            map_alloc_tables(mo, 8);
        }
        p
    }
    fn firefly_map_len(mp: i64) -> i64 {
        unsafe { m(mp).len }
    }
    fn firefly_map_has(mp: i64, key: i64) -> i64 {
        unsafe {
            check_map_read(mp);
            map_find(m(mp), key).is_some() as i64
        }
    }
    fn firefly_map_get(mp: i64, key: i64, line: i64) -> i64 {
        unsafe {
            check_map_read(mp);
            match map_find(m(mp), key) {
                Some(e) => *(m(mp).vals as *const i64).add(e),
                None => rt_error(line, "key not found in map"),
            }
        }
    }
    fn firefly_map_set(mp: i64, key: i64, val: i64) {
        unsafe {
            let _w = Writing::map(mp);
            if let Some(e) = map_find(m(mp), key) {
                store_ptr((m(mp).vals as *mut i64).add(e), val);
                return;
            }
            if m(mp).used == m(mp).cap_e {
                let cap = m(mp).cap_e;
                let ncap = if m(mp).len * 2 > cap { cap * 2 } else { cap };
                map_rebuild(mp, ncap);
            }
            let mo = m(mp);
            let e = mo.used as usize;
            *(mo.keys as *mut i64).add(e) = key;
            *(mo.vals as *mut i64).add(e) = val;
            *(mo.live as *mut u8).add(e) = 1;
            mo.used += 1;
            mo.len += 1;
            map_index_entry(mo, e);
        }
    }
    fn firefly_map_remove(mp: i64, key: i64) -> i64 {
        unsafe {
            let _w = Writing::map(mp);
            match map_find(m(mp), key) {
                Some(e) => {
                    let mo = m(mp);
                    *(mo.live as *mut u8).add(e) = 0;
                    store_ptr((mo.vals as *mut i64).add(e), 0);
                    mo.len -= 1;
                    1
                }
                None => 0,
            }
        }
    }
    fn firefly_map_clear(mp: i64) {
        unsafe {
            let _w = Writing::map(mp);
            let mo = m(mp);
            mo.len = 0;
            map_alloc_tables(mo, 8);
        }
    }
    fn firefly_map_keys(mp: i64) -> i64 {
        unsafe {
            let l = firefly_list_new(m(mp).kptr);
            for e in 0..m(mp).used as usize {
                if *(m(mp).live as *const u8).add(e) != 0 {
                    firefly_list_push(l, *(m(mp).keys as *const i64).add(e));
                }
            }
            l
        }
    }
    fn firefly_map_values(mp: i64) -> i64 {
        unsafe {
            let l = firefly_list_new(m(mp).vptr);
            for e in 0..m(mp).used as usize {
                if *(m(mp).live as *const u8).add(e) != 0 {
                    firefly_list_push(l, *(m(mp).vals as *const i64).add(e));
                }
            }
            l
        }
    }
}
