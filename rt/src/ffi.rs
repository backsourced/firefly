//! C FFI support: temporary C strings, C-layout struct buffers and raw loads/stores of every
//! C scalar width. The compiler lowers `extern` calls to these (see src/check/ffi.rs).

use crate::text::{bytes, mk_str};
use std::ffi::{c_char, c_void};

extern "C" {
    fn malloc(n: usize) -> *mut c_void;
    fn calloc(n: usize, s: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn strlen(p: *const c_char) -> usize;
}

crate::rt_functions! { table_ffi;
    // NUL-terminated malloc'd copy of a Firefly string (freed with firefly_ffi_free)
    fn firefly_ffi_cstr(s: i64) -> i64 {
        let b = bytes(s);
        unsafe {
            let p = malloc(b.len() + 1) as *mut u8;
            if p.is_null() {
                crate::sys::rt_error(0, "out of memory");
            }
            std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
            *p.add(b.len()) = 0;
            p as i64
        }
    }
    fn firefly_ffi_free(p: i64) {
        if p != 0 {
            unsafe { free(p as *mut c_void) }
        }
    }
    // machine code made at run time (see code.rs)
    fn firefly_code_new(a: i64, n: i64, line: i64) -> i64 {
        // SAFETY: a `u8[]`: its length, then its bytes
        let code = unsafe { std::slice::from_raw_parts((a as *const u8).add(8), *(a as *const i64) as usize) };
        crate::code::make(code.get(..n as usize).unwrap_or(code)).unwrap_or_else(|e| crate::sys::rt_error(line, &e))
    }
    fn firefly_code_call(p: i64, n: i64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64, line: i64) -> i64 {
        crate::code::call(p, &[a, b, c, d, e, f, g, h][..n as usize]).unwrap_or_else(|e| crate::sys::rt_error(line, &e))
    }
    fn firefly_code_free(p: i64, line: i64) {
        crate::code::free(p).unwrap_or_else(|e| crate::sys::rt_error(line, &e))
    }
    fn firefly_ffi_calloc(n: i64) -> i64 {
        let p = unsafe { calloc(n.max(1) as usize, 1) };
        if p.is_null() {
            crate::sys::rt_error(0, "out of memory");
        }
        p as i64
    }
    // copy a C string into a Firefly string (NULL -> "")
    fn firefly_ffi_str(p: i64) -> i64 {
        if p == 0 {
            return mk_str(b"");
        }
        unsafe {
            let n = strlen(p as *const c_char);
            mk_str(std::slice::from_raw_parts(p as *const u8, n))
        }
    }
    // kind: 1 i8, 2 u8, 3 i16, 4 u16, 5 i32, 6 u32, 7 64-bit
    fn firefly_ffi_load(p: i64, off: i64, kind: i64) -> i64 {
        let a = (p + off) as usize;
        unsafe {
            match kind {
                1 => *(a as *const i8) as i64,
                2 => *(a as *const u8) as i64,
                3 => (a as *const i16).read_unaligned() as i64,
                4 => (a as *const u16).read_unaligned() as i64,
                5 => (a as *const i32).read_unaligned() as i64,
                6 => (a as *const u32).read_unaligned() as i64,
                _ => (a as *const i64).read_unaligned(),
            }
        }
    }
    fn firefly_ffi_store(p: i64, off: i64, kind: i64, v: i64) {
        let a = (p + off) as usize;
        unsafe {
            match kind {
                1 | 2 => *(a as *mut u8) = v as u8,
                3 | 4 => (a as *mut u16).write_unaligned(v as u16),
                5 | 6 => (a as *mut u32).write_unaligned(v as u32),
                _ => (a as *mut i64).write_unaligned(v),
            }
        }
    }
    // kind: 8 f32, 9 f64
    fn firefly_ffi_loadf(p: i64, off: i64, kind: i64) -> f64 {
        let a = (p + off) as usize;
        unsafe {
            if kind == 8 {
                (a as *const f32).read_unaligned() as f64
            } else {
                (a as *const f64).read_unaligned()
            }
        }
    }
    fn firefly_ffi_storef(p: i64, off: i64, kind: i64, v: f64) {
        let a = (p + off) as usize;
        unsafe {
            if kind == 8 {
                (a as *mut f32).write_unaligned(v as f32)
            } else {
                (a as *mut f64).write_unaligned(v)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_round_trip() {
        let p = firefly_ffi_calloc(16);
        firefly_ffi_store(p, 0, 5, -7);
        assert_eq!(firefly_ffi_load(p, 0, 5), -7);
        assert_eq!(firefly_ffi_load(p, 0, 6), 0xFFFF_FFF9);
        firefly_ffi_store(p, 4, 1, -1);
        assert_eq!(firefly_ffi_load(p, 4, 1), -1);
        assert_eq!(firefly_ffi_load(p, 4, 2), 255);
        firefly_ffi_storef(p, 8, 8, 1.5);
        assert_eq!(firefly_ffi_loadf(p, 8, 8), 1.5);
        firefly_ffi_free(p);
    }
}
