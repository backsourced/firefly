//! Executables built without a C compiler: the ready-made program (`src/bin/firefly-base.rs`) with
//! the machine code of the user's program behind it. This file writes that part down, finds it
//! again at start-up, brings it into memory and runs it. The compiler's side is `src/image.rs`.

/// The code and the data stand on pages of their own; 64 KB is the largest page size in use.
pub const PAGE: usize = 1 << 16;
const MAGIC: &[u8; 8] = b"FFPROG01";

/// The 8 bytes at `at` become an address: that of outside symbol `symbol - 1`, or of the image
/// itself when `symbol` is 0, plus `add`.
pub struct Fixup {
    pub at: u64,
    pub symbol: u32,
    pub add: i64,
}

pub struct Image {
    pub bytes: Vec<u8>,
    /// where the code ends and the data begins
    pub split: u64,
    pub main: u64,
    pub names: Vec<String>,
    pub fixups: Vec<Fixup>,
    /// the `link "..."` libraries of the program
    pub links: Vec<String>,
}

impl Image {
    /// What is appended to the ready-made program; ends with its length and a mark.
    pub fn pack(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.bytes.len() + 20 * self.fixups.len() + 4096);
        let num = |v: &mut Vec<u8>, n: u64| v.extend_from_slice(&n.to_le_bytes());
        for n in [self.split, self.main, self.names.len() as u64, self.links.len() as u64, self.fixups.len() as u64, self.bytes.len() as u64] {
            num(&mut v, n);
        }
        for s in self.names.iter().chain(&self.links) {
            num(&mut v, s.len() as u64);
            v.extend_from_slice(s.as_bytes());
        }
        for f in &self.fixups {
            num(&mut v, f.at);
            v.extend_from_slice(&f.symbol.to_le_bytes());
            num(&mut v, f.add as u64);
        }
        v.extend_from_slice(&self.bytes);
        let n = v.len() as u64;
        num(&mut v, n);
        v.extend_from_slice(MAGIC);
        v
    }

    fn unpack(v: &[u8]) -> Option<Image> {
        let mut r = Reader(v);
        let (split, main) = (r.num()?, r.num()?);
        let (names, links, fixups, size) = (r.num()?, r.num()?, r.num()?, r.num()?);
        let mut texts = |n: u64| (0..n).map(|_| r.num().and_then(|l| r.take(l as usize)).map(|b| String::from_utf8_lossy(b).into_owned())).collect::<Option<Vec<_>>>();
        let (names, links) = (texts(names)?, texts(links)?);
        let fixups = (0..fixups).map(|_| Some(Fixup { at: r.num()?, symbol: u32::from_le_bytes(r.take(4)?.try_into().ok()?), add: r.num()? as i64 })).collect::<Option<Vec<_>>>()?;
        let bytes = r.take(size as usize)?.to_vec();
        let inside = |at: u64| at.checked_add(8).is_some_and(|e| e <= size);
        let ok = split <= size && split % PAGE as u64 == 0 && main < split && fixups.iter().all(|f| inside(f.at) && f.symbol as usize <= names.len());
        ok.then_some(Image { bytes, split, main, names, fixups, links })
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn num(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

/// The program behind this executable. (An asset pack may follow it, see assets.rs.)
fn attached() -> Result<Image, String> {
    use std::io::{Read, Seek, SeekFrom};
    let path = if cfg!(target_os = "linux") { "/proc/self/exe".into() } else { std::env::current_exe().map_err(|e| e.to_string())? };
    let mut f = std::fs::File::open(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut read = |from: u64, n: usize| -> std::io::Result<Vec<u8>> {
        f.seek(SeekFrom::Start(from))?;
        let mut b = vec![0; n];
        f.read_exact(&mut b)?;
        Ok(b)
    };
    let num = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
    let mut find = || -> std::io::Result<Option<Image>> {
        let mut end = std::fs::metadata(&path)?.len();
        let tail = read(end.saturating_sub(24), 24)?;
        if &tail[16..] == crate::assets::PACK_MAGIC {
            end = num(&tail[..8]).min(end);
        }
        let tail = read(end.saturating_sub(16), 16)?;
        let n = num(&tail[..8]);
        if &tail[8..] != MAGIC || n.checked_add(16).is_none_or(|n| n > end) {
            return Ok(None);
        }
        Ok(Image::unpack(&read(end - 16 - n, n as usize)?))
    };
    find().map_err(|e| format!("cannot read {}: {e}", path.display()))?.ok_or_else(|| "this executable is damaged: it holds no program".into())
}

/// Memory for the image: written first, then its code can run but no longer change.
#[cfg(unix)]
fn load(size: usize, split: usize, fill: impl FnOnce(&mut [u8], usize)) -> Result<usize, String> {
    let fail = || format!("no memory for the program: {}", std::io::Error::last_os_error());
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
fn load(size: usize, split: usize, fill: impl FnOnce(&mut [u8], usize)) -> Result<usize, String> {
    extern "system" {
        fn VirtualAlloc(at: *mut u8, size: usize, kind: u32, protect: u32) -> *mut u8;
        fn VirtualProtect(at: *mut u8, size: usize, protect: u32, old: *mut u32) -> i32;
    }
    let fail = || format!("no memory for the program: {}", std::io::Error::last_os_error());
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

/// The addresses compiled code asks for, other than C functions.
fn symbols() -> std::collections::HashMap<&'static str, usize> {
    let mut m: std::collections::HashMap<_, _> = crate::table().into_iter().map(|f| (f.name, f.addr)).collect();
    m.extend(crate::thread::safepoint_stub());
    m.extend(crate::gc::wb_stub());
    m.insert("firefly_safepoint_flag", crate::thread::safepoint_flag_addr());
    m.insert("firefly_gc_marking", crate::gc::marking_flag_addr());
    m.insert("firefly_multi", crate::thread::multi_flag_addr());
    m
}

fn prepare() -> Result<extern "C" fn(), String> {
    let image = attached()?;
    crate::dl::load_links(&image.links)?;
    let known = symbols();
    let mut at = Vec::with_capacity(image.names.len());
    for n in &image.names {
        let a = known.get(n.as_str()).copied().or_else(|| crate::dl::find(n).map(|p| p as usize));
        at.push(a.ok_or_else(|| format!("the C function '{n}' is not in the C library or in a library named with `link \"...\"`"))?);
    }
    let base = load(image.bytes.len(), image.split as usize, |mem, base| {
        mem.copy_from_slice(&image.bytes);
        for f in &image.fixups {
            let to = if f.symbol == 0 { base } else { at[f.symbol as usize - 1] };
            mem[f.at as usize..f.at as usize + 8].copy_from_slice(&(to as i64).wrapping_add(f.add).to_le_bytes());
        }
    })?;
    Ok(unsafe { std::mem::transmute::<usize, extern "C" fn()>(base + image.main as usize) })
}

/// The `main` of the ready-made executable.
pub fn start() {
    match prepare() {
        Ok(entry) => {
            crate::sys::set_args(std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect());
            crate::run_big_stack(entry);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_program_comes_back() {
        let fixups = vec![Fixup { at: 8, symbol: 2, add: -4 }];
        let i = Image { bytes: vec![7; PAGE + 9], split: PAGE as u64, main: 32, names: vec!["a".into(), "é".into()], fixups, links: vec!["m".into()] };
        let p = i.pack();
        assert_eq!(&p[p.len() - 8..], MAGIC);
        let body = &p[..p.len() - 16];
        let u = Image::unpack(body).unwrap();
        assert_eq!((u.bytes, u.split, u.main, u.names, u.links), (i.bytes, i.split, i.main, i.names, i.links));
        assert_eq!((u.fixups[0].at, u.fixups[0].symbol, u.fixups[0].add), (8, 2, -4));
        // damaged ones are refused, whatever is missing
        for n in 0..200 {
            assert!(Image::unpack(&body[..n]).is_none());
        }
    }
}
