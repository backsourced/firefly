//! Shared libraries named with `link "..."`, for programs that no linker has seen: those that
//! `firefly run` compiles in memory, and executables built without a C compiler.

/// Is a `link "..."` entry a file path (static/shared library) rather than a library name?
pub fn link_is_path(l: &str) -> bool {
    l.contains('/') || l.contains('\\') || [".a", ".so", ".dylib", ".dll", ".lib", ".o"].iter().any(|e| l.ends_with(e)) || l.contains(".so.")
}

pub fn is_shared_lib(l: &str) -> bool {
    l.ends_with(".so") || l.contains(".so.") || l.ends_with(".dylib") || l.ends_with(".dll")
}

/// Make the libraries named by `link` available: shared libraries are
/// loaded with dlopen (RTLD_GLOBAL, so their symbols resolve). Returns Err(reason) when one
/// cannot be loaded here (a static library, or a library that is not found): the caller then
/// runs the program through the C backend, whose linker handles it.
pub fn load_links(links: &[String]) -> Result<(), String> {
    for l in links {
        if link_is_path(l) {
            if !is_shared_lib(l) {
                return Err(format!("'{l}' is a static library or object file"));
            }
            system::open(l)?;
            continue;
        }
        // system libraries already linked into firefly itself
        if ["c", "m", "pthread", "dl", "rt", "util", "gcc_s"].contains(&l.as_str()) {
            continue;
        }
        let names: Vec<String> = if cfg!(target_os = "macos") {
            vec![format!("lib{l}.dylib")]
        } else if cfg!(windows) {
            vec![format!("{l}.dll"), format!("lib{l}.dll")]
        } else {
            let mut v = vec![format!("lib{l}.so")];
            // runtime-only installs ship just the versioned name (libfoo.so.N)
            for d in ["/lib", "/usr/lib", "/usr/local/lib", "/lib64", "/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu"] {
                if let Ok(rd) = std::fs::read_dir(d) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if n.starts_with(&format!("lib{l}.so.")) {
                            v.push(format!("{d}/{n}"));
                        }
                    }
                }
            }
            v
        };
        let mut last = String::new();
        if !names.iter().any(|n| match system::open(n) {
            Ok(()) => true,
            Err(e) => {
                last = e;
                false
            }
        }) {
            return Err(last);
        }
    }
    Ok(())
}

pub use system::find;

/// Load a library, and find a C function in the loaded ones.
#[cfg(unix)]
mod system {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlerror() -> *const c_char;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    pub fn open(name: &str) -> Result<(), String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        // RTLD_NOW | RTLD_GLOBAL
        let flags = if cfg!(target_os = "macos") { 0x2 | 0x8 } else { 0x2 | 0x100 };
        if unsafe { dlopen(c.as_ptr(), flags) }.is_null() {
            let e = unsafe { dlerror() };
            return Err(if e.is_null() { format!("cannot load {name}") } else { unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned() });
        }
        Ok(())
    }
    pub fn find(name: &str) -> Option<*const u8> {
        let c = CString::new(name).ok()?;
        // RTLD_DEFAULT: the program and everything loaded with RTLD_GLOBAL
        let all = if cfg!(target_os = "macos") { -2isize as *mut c_void } else { std::ptr::null_mut() };
        let p = unsafe { dlsym(all, c.as_ptr()) };
        (!p.is_null()).then_some(p as *const u8)
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::{c_char, c_void, CString};
    use std::sync::Mutex;
    extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    }
    /// The libraries opened so far: Windows has no search through all loaded ones.
    static OPENED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    pub fn open(name: &str) -> Result<(), String> {
        let c = CString::new(name).map_err(|e| e.to_string())?;
        let h = unsafe { LoadLibraryA(c.as_ptr()) };
        if h.is_null() {
            return Err(format!("cannot load {name}"));
        }
        OPENED.lock().unwrap().push(h as usize);
        Ok(())
    }
    pub fn find(name: &str) -> Option<*const u8> {
        let c = CString::new(name).ok()?;
        let mut all = vec![unsafe { GetModuleHandleA(std::ptr::null()) }];
        all.extend(OPENED.lock().unwrap().iter().map(|&h| h as *mut c_void));
        // the C library (part of Windows 10 and newer), then the system
        all.extend([c"ucrtbase.dll", c"msvcrt.dll", c"kernel32.dll"].map(|n| unsafe { LoadLibraryA(n.as_ptr()) }));
        all.into_iter().filter(|h| !h.is_null()).map(|h| unsafe { GetProcAddress(h, c.as_ptr()) }).find(|p| !p.is_null()).map(|p| p as *const u8)
    }
}

#[cfg(not(any(unix, windows)))]
mod system {
    pub fn open(name: &str) -> Result<(), String> {
        Err(format!("cannot load {name} on this platform"))
    }
    pub fn find(_name: &str) -> Option<*const u8> {
        None
    }
}
