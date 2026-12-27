//! Memory for machine code: that of a program built without a C compiler (program.rs), and what a
//! program makes itself with `make_code`.

use std::collections::BTreeMap;
use std::sync::RwLock;

/// Where code made at run time is: its address and size.
static MADE: RwLock<BTreeMap<usize, usize>> = RwLock::new(BTreeMap::new());

pub fn make(code: &[u8]) -> Result<i64, String> {
    if code.is_empty() {
        return Err("make_code: there is no code in the bytes".into());
    }
    let size = code.len();
    let at = load(size, size, |mem, _| mem[..size].copy_from_slice(code))?;
    MADE.write().unwrap_or_else(|e| e.into_inner()).insert(at, size);
    Ok(at as i64)
}

/// Call the code at `p` like a C function that takes and returns 64-bit whole numbers. `p` is what
/// `make` returned or an address inside of it: anything else is a mistake that shows here and not
/// as a crash.
pub fn call(p: i64, a: &[i64]) -> Result<i64, String> {
    let at = p as usize;
    let known = MADE.read().unwrap_or_else(|e| e.into_inner()).range(..=at).next_back().is_some_and(|(s, n)| at - s < *n);
    if !known {
        return Err("call_code: there is no code from `make_code` at this address".into());
    }
    type I = i64;
    use std::mem::transmute as t;
    // SAFETY: none: what the code does is up to whoever wrote it, which is why it takes `unsafe`
    Ok(unsafe {
        match *a {
            [] => t::<usize, extern "C" fn() -> I>(at)(),
            [a] => t::<usize, extern "C" fn(I) -> I>(at)(a),
            [a, b] => t::<usize, extern "C" fn(I, I) -> I>(at)(a, b),
            [a, b, c] => t::<usize, extern "C" fn(I, I, I) -> I>(at)(a, b, c),
            [a, b, c, d] => t::<usize, extern "C" fn(I, I, I, I) -> I>(at)(a, b, c, d),
            [a, b, c, d, e] => t::<usize, extern "C" fn(I, I, I, I, I) -> I>(at)(a, b, c, d, e),
            [a, b, c, d, e, f] => t::<usize, extern "C" fn(I, I, I, I, I, I) -> I>(at)(a, b, c, d, e, f),
            [a, b, c, d, e, f, g] => t::<usize, extern "C" fn(I, I, I, I, I, I, I) -> I>(at)(a, b, c, d, e, f, g),
            [a, b, c, d, e, f, g, h] => t::<usize, extern "C" fn(I, I, I, I, I, I, I, I) -> I>(at)(a, b, c, d, e, f, g, h),
            _ => return Err("call_code: at most 8 arguments".into()),
        }
    })
}

pub fn free(p: i64) -> Result<(), String> {
    let Some(size) = MADE.write().unwrap_or_else(|e| e.into_inner()).remove(&(p as usize)) else {
        return Err("free_code: this is not an address from `make_code`, or it was given back before".into());
    };
    unload(p as usize, size);
    Ok(())
}

/// `size` bytes of memory: `fill` writes them, given their address, then the first `split` can
/// run but no longer change.
#[cfg(unix)]
pub fn load(size: usize, split: usize, fill: impl FnOnce(&mut [u8], usize)) -> Result<usize, String> {
    let fail = || format!("no memory for machine code: {}", std::io::Error::last_os_error());
    let p = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) };
    if p == libc::MAP_FAILED {
        return Err(fail());
    }
    fill(unsafe { std::slice::from_raw_parts_mut(p as *mut u8, size) }, p as usize);
    if unsafe { libc::mprotect(p, split, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
        return Err(fail());
    }
    #[cfg(target_arch = "aarch64")]
    fresh_code(p as usize, split);
    Ok(p as usize)
}

/// ARM processors may still hold what was in this memory before as instructions.
#[cfg(all(unix, target_arch = "aarch64"))]
fn fresh_code(at: usize, len: usize) {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn sys_icache_invalidate(start: *mut std::ffi::c_void, len: usize);
        }
        unsafe { sys_icache_invalidate(at as *mut _, len) };
    }
    #[cfg(not(target_os = "macos"))]
    unsafe {
        use std::arch::asm;
        let ctr: usize;
        asm!("mrs {}, ctr_el0", out(reg) ctr);
        let (d, i) = (4usize << (ctr >> 16 & 15), 4usize << (ctr & 15));
        for a in (at & !(d - 1)..at + len).step_by(d) {
            asm!("dc cvau, {}", in(reg) a);
        }
        asm!("dsb ish");
        for a in (at & !(i - 1)..at + len).step_by(i) {
            asm!("ic ivau, {}", in(reg) a);
        }
        asm!("dsb ish", "isb");
    }
}

#[cfg(windows)]
pub fn load(size: usize, split: usize, fill: impl FnOnce(&mut [u8], usize)) -> Result<usize, String> {
    extern "system" {
        fn VirtualAlloc(at: *mut u8, size: usize, kind: u32, protect: u32) -> *mut u8;
        fn VirtualProtect(at: *mut u8, size: usize, protect: u32, old: *mut u32) -> i32;
    }
    let fail = || format!("no memory for machine code: {}", std::io::Error::last_os_error());
    let mut old = 0;
    unsafe {
        // MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE; then PAGE_EXECUTE_READ
        let p = VirtualAlloc(std::ptr::null_mut(), size, 0x3000, 0x04);
        if p.is_null() {
            return Err(fail());
        }
        fill(std::slice::from_raw_parts_mut(p, size), p as usize);
        if VirtualProtect(p, split, 0x20, &mut old) == 0 {
            return Err(fail());
        }
        Ok(p as usize)
    }
}

#[cfg(unix)]
fn unload(at: usize, size: usize) {
    unsafe { libc::munmap(at as *mut _, size) };
}

#[cfg(windows)]
fn unload(at: usize, _size: usize) {
    extern "system" {
        fn VirtualFree(at: *mut u8, size: usize, kind: u32) -> i32;
    }
    unsafe { VirtualFree(at as *mut u8, 0, 0x8000) }; // MEM_RELEASE
}
