//! Cross-compilation: `firefly build --target <os-arch>`.
//!
//! The Rust runtime (`rt/`) can only be built for the host (no Rust standard libraries for
//! other targets are available), so cross-compiled executables use the C runtime in `rt-c/`
//! (written for the wasm target) plus `rt-c/native.c`, its operating-system layer for
//! Linux, Windows and macOS. Pipeline:
//!
//!   typed IR -> C (cgen, unchanged) -> small rewrite (below) -> zig cc -target <triple>
//!                                                                + rt-c/*.c -> executable
//!
//! GC roots: on these targets the collector scans the machine stack conservatively, exactly
//! like the Rust runtime does for host builds, so the generated C needs no root slots (the
//! wasm rewrite exists only because WebAssembly locals cannot be scanned).
//!
//! The rewrite: safepoint polls become no-ops (single-threaded runtime), libm functions are
//! replaced by the runtime's glibc-compatible versions (identical float output on every
//! target), `abs`/`labs` externs get width-correct adapters, and every runtime function the
//! program calls must exist in the C runtime (otherwise an error names the missing feature).

use crate::hir::Program;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Os {
    Linux,
    Windows,
    Macos,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target {
    /// canonical name, e.g. `linux-arm64`
    pub name: &'static str,
    /// zig target triple
    pub triple: &'static str,
    pub os: Os,
    pub arch: &'static str,
}

pub const TARGETS: &[Target] = &[
    Target { name: "linux-x64", triple: "x86_64-linux-musl", os: Os::Linux, arch: "x86_64" },
    Target { name: "linux-arm64", triple: "aarch64-linux-musl", os: Os::Linux, arch: "aarch64" },
    Target { name: "windows-x64", triple: "x86_64-windows-gnu", os: Os::Windows, arch: "x86_64" },
    Target { name: "windows-arm64", triple: "aarch64-windows-gnu", os: Os::Windows, arch: "aarch64" },
    Target { name: "macos-x64", triple: "x86_64-macos.11.0", os: Os::Macos, arch: "x86_64" },
    Target { name: "macos-arm64", triple: "aarch64-macos.11.0", os: Os::Macos, arch: "aarch64" },
];

/// What `--target` selected.
pub enum Selected {
    /// the host: the ordinary native build with the full Rust runtime
    Host,
    /// a cross target (zig + C runtime)
    Cross(Target),
}

/// Parse a `--target` value: canonical names, aliases (`windows`, `win64`, `macos`, `mac`,
/// `linux`, `x86_64-linux`, ...), and zig triples (`aarch64-linux-musl`). A target equal to the
/// host selects the normal build; append `-static` (or use the musl triple) to force the
/// portable zig build anyway (`linux-x64-static`).
pub fn parse_target(t: &str) -> Result<Selected, String> {
    let s = t.to_ascii_lowercase();
    let (s, force) = match s.strip_suffix("-static") {
        Some(x) => (x.to_string(), true),
        None => (s.clone(), false),
    };
    if s == "native" || s == "host" {
        return Ok(Selected::Host);
    }
    let mut os = None;
    let mut arch = None;
    let mut musl = force;
    for p in s.split('-').filter(|p| !p.is_empty()) {
        match p {
            "linux" => os = Some(Os::Linux),
            "windows" | "win" | "win64" | "mingw" | "mingw32" | "w64" => os = Some(Os::Windows),
            "macos" | "mac" | "osx" | "darwin" | "apple" => os = Some(Os::Macos),
            "x64" | "amd64" | "x86_64" => arch = Some("x86_64"),
            "arm64" | "aarch64" => arch = Some("aarch64"),
            "musl" => musl = true,
            "gnu" | "none" | "pc" | "unknown" => {}
            _ => return Err(unknown(t)),
        }
    }
    let os = os.ok_or_else(|| unknown(t))?;
    let arch = arch.unwrap_or(match (os, std::env::consts::ARCH) {
        (Os::Macos, _) => "aarch64",
        (_, "aarch64") => "aarch64",
        _ => "x86_64",
    });
    let tgt = *TARGETS.iter().find(|x| x.os == os && x.arch == arch).ok_or_else(|| unknown(t))?;
    let host_os = match std::env::consts::OS {
        "linux" => Some(Os::Linux),
        "windows" => Some(Os::Windows),
        "macos" => Some(Os::Macos),
        _ => None,
    };
    if host_os == Some(os) && std::env::consts::ARCH == arch && !musl {
        return Ok(Selected::Host);
    }
    Ok(Selected::Cross(tgt))
}

fn unknown(t: &str) -> String {
    let names: Vec<&str> = TARGETS.iter().map(|x| x.name).collect();
    format!("unknown target '{t}' (use native, wasm, {}, or linux-x64-static)", names.join(", "))
}

// ------------------------------------------------------------------ runtime

const NATIVE_C: &str = include_str!("../rt-c/native.c");

/// The C runtime for native targets: the wasm runtime's files without the DOM UI, browser fetch (net.c) and
/// the browser game engine (gfx.c), plus native.c.
fn rt_files() -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&str, &str)> = crate::wasm::RT_FILES.iter().copied().filter(|(n, _)| *n != "ui.c" && *n != "net.c" && *n != "gfx.c" && *n != "app.c").collect();
    v.push(("native.c", NATIVE_C));
    v
}

fn implemented() -> HashSet<String> {
    let mut s = HashSet::new();
    for (name, src) in rt_files() {
        if !name.ends_with(".c") {
            continue;
        }
        for line in src.lines() {
            for ty in ["i64 ", "double ", "void ", "int32_t "] {
                if let Some(rest) = line.strip_prefix(ty) {
                    if let Some(p) = rest.find('(') {
                        let n = &rest[..p];
                        if n.starts_with("firefly_") && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                            s.insert(n.to_string());
                        }
                    }
                }
            }
        }
    }
    s
}

fn unsupported_reason(name: &str, t: &Target) -> String {
    let f = name.trim_start_matches("firefly_");
    let tn = t.name;
    let threads = ["thread_", "cond_", "mutex_", "atomic_", "sync_", "condvar_", "safepoint", "chan"];
    if threads.iter().any(|p| f.starts_with(p)) {
        format!("threads are not available when cross-compiling for {tn} (go, async/await, Channel, Mutex, Atomic and parallel_for use them)")
    } else if f.starts_with("ui_") || name.starts_with("__ui_") {
        format!("the desktop GUI (ui_app) is not available when cross-compiling for {tn}")
    } else if f.starts_with("http") || f.starts_with("net_") {
        format!("networking (sockets, the HTTP server and client) is not available when cross-compiling for {tn}")
    } else if f.starts_with("re_") || matches!(f, "gzip" | "gunzip" | "deflate" | "inflate") {
        format!("regular expressions and gzip/deflate are not available when cross-compiling for {tn} (build on the target OS)")
    } else if f.starts_with("db_pg_") {
        format!("PostgreSQL is not available when cross-compiling for {tn}")
    } else if f.starts_with("crypto_") {
        format!("the crypto/auth helpers (hashing, passwords, random tokens) are not available when cross-compiling for {tn}")
    } else if f.starts_with("db_") {
        format!("SQLite databases are not available when cross-compiling for {tn}")
    } else if f.starts_with("app_") {
        format!("the component UI (run_app) is not available when cross-compiling for {tn} (build on the target OS, or use --target wasm for the web)")
    } else if f.starts_with("gfx_") {
        format!("the game engine (run_game, textures, meshes) is not available when cross-compiling for {tn} (build on the target OS)")
    } else if f == "catch" || f == "panic_message" {
        format!("recovering from panics (__catch) is not available when cross-compiling for {tn}")
    } else {
        format!("the runtime function `{name}` is not available when cross-compiling for {tn}")
    }
}

fn idents(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|s| !s.is_empty())
}

fn check_runtime(c: &str, t: &Target) -> Result<(), String> {
    let have = implemented();
    let table: HashSet<&'static str> = firefly_rt::table().iter().map(|f| f.name).collect();
    let mut missing: Vec<String> = Vec::new();
    for line in c.lines() {
        if line.starts_with("extern ") {
            continue;
        }
        for name in idents(line) {
            if (name.starts_with("firefly_") || name.starts_with("__ui_")) && table.contains(name) && !have.contains(name) && !missing.iter().any(|m| m == name) {
                missing.push(name.to_string());
            }
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let mut reasons: Vec<String> = Vec::new();
    for m in &missing {
        let r = unsupported_reason(m, t);
        if !reasons.contains(&r) {
            reasons.push(r);
        }
    }
    Err(format!("error: this program cannot be built for {}: {} (uses {})", t.name, reasons.join("; "), missing.join(", ")))
}

/// libm functions replaced by the runtime's glibc-compatible versions (rt-c/fmath.c), so float
/// output matches host builds on musl, MinGW and macOS too.
const MATH_OVERRIDES: &[&str] = &["sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "exp", "log", "log10", "cbrt", "pow", "hypot"];

/// Adapt the C backend's output for a cross target.
pub fn rewrite(c: &str, prog: &Program, t: &Target) -> Result<String, String> {
    let c = c
        .lines()
        .map(|l| if l.starts_with("#define FF_POLL()") { "#define FF_POLL() do { } while (0)" } else { l })
        .collect::<Vec<_>>()
        .join("\n");
    check_runtime(&c, t)?;
    let libs: Vec<&String> = prog.links.iter().filter(|l| !matches!(l.as_str(), "m" | "c")).collect();
    if !libs.is_empty() {
        let l: Vec<String> = libs.iter().map(|l| format!("'{l}'")).collect();
        return Err(format!(
            "error: this program cannot be built for {}: it links the C librar{} {} (`link`), and no copy of {} for {} is available here; only libc and libm calls (`extern`) work when cross-compiling",
            t.name,
            if l.len() == 1 { "y" } else { "ies" },
            l.join(", "),
            if l.len() == 1 { "it" } else { "them" },
            t.name
        ));
    }
    let mut head = format!("/* --- cross target {} ({}) --- */\n", t.name, t.triple);
    for f in MATH_OVERRIDES {
        let two = matches!(*f, "pow" | "atan2" | "hypot");
        let _ = writeln!(head, "double ff_m_{f}(double{});\n#define {f} ff_m_{f}", if two { ", double" } else { "" });
    }
    let mut seen = HashSet::new();
    for x in &prog.externs {
        if !seen.insert(x.sym.clone()) {
            continue;
        }
        // C `int abs(int)` / `long labs(long)` declared as i64 -> i64: narrow explicitly
        // (`long` is 32-bit on Windows)
        if matches!(x.sym.as_str(), "abs" | "labs" | "llabs") && x.params.len() == 1 && !x.params[0].is_floatlike() && x.ret.is_intlike() {
            let narrow = match (x.sym.as_str(), t.os) {
                ("abs", _) | ("labs", Os::Windows) => "(i64)(int32_t)",
                _ => "",
            };
            let _ = writeln!(head, "#define {s} ff_libc_{s}\nstatic i64 ff_libc_{s}(i64 x) {{ i64 v = {narrow}x; return v < 0 ? (i64)(0 - (u64)v) : v; }}", s = x.sym);
        }
    }
    let mut out = String::with_capacity(c.len() + head.len() + 64);
    let mut inserted = false;
    for line in c.lines() {
        if !inserted && line.starts_with("extern ") {
            out.push_str(&head);
            inserted = true;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

// ------------------------------------------------------------------ building

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("firefly")
}

/// The runtime sources in a stable, content-addressed directory (so zig's cache hits).
fn runtime_dir() -> Result<PathBuf, String> {
    let files = rt_files();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (n, s) in &files {
        for b in n.bytes().chain(s.bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    let dir = cache_dir().join(format!("native-rt-{h:016x}"));
    if !dir.join(".complete").exists() {
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        for (n, s) in &files {
            std::fs::write(dir.join(n), s).map_err(|e| e.to_string())?;
        }
        let _ = std::fs::write(dir.join(".complete"), "");
    }
    Ok(dir)
}

/// The output path, with `.exe` added for Windows when there is no extension.
pub fn out_path(out: PathBuf, t: &Target) -> PathBuf {
    if t.os == Os::Windows && out.extension().is_none() {
        out.with_extension("exe")
    } else {
        out
    }
}

/// Build `prog` for `t` into `out` (the executable).
pub fn build(prog: &Program, out: &Path, t: &Target) -> Result<(), String> {
    let zig = crate::wasm::find_zig().ok_or(format!(
        "error: cross-compiling for {} needs zig as its C compiler and linker, and none was found.\n  install it (https://ziglang.org, or `pip install ziglang`) or set FIREFLY_ZIG to the zig command",
        t.name
    ))?;
    let c = crate::cgen::compile_c(prog)?;
    let c = rewrite(&c, prog, t)?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let rt = runtime_dir()?;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("firefly-cross-{}-{k}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let c_path = tmp.join("program.c");
    std::fs::write(&c_path, &c).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&zig[0]);
    cmd.args(&zig[1..]).arg("cc").args(["-target", t.triple, "-O2"]);
    cmd.args(["-fwrapv", "-fno-strict-aliasing", "-fno-math-errno", "-ffp-contract=off", "-w"]);
    if !crate::codegen::BOUNDS_CHECKS.load(std::sync::atomic::Ordering::Relaxed) {
        cmd.arg("-DFIREFLY_NO_CHECKS");
    }
    match t.os {
        Os::Linux => {
            cmd.args(["-static", "-Wl,--gc-sections", "-ffunction-sections", "-fdata-sections", "-s"]);
        }
        Os::Windows => {
            cmd.args(["-Wl,--gc-sections", "-ffunction-sections", "-fdata-sections", "-s", "-lshell32"]);
        }
        Os::Macos => {
            cmd.args(["-Wl,-dead_strip", "-s"]);
        }
    }
    if let Ok(extra) = std::env::var("FIREFLY_CROSS_CFLAGS") {
        cmd.args(extra.split_whitespace());
    }
    cmd.arg(format!("-I{}", rt.display()));
    cmd.arg(&c_path);
    for (n, _) in rt_files() {
        if n.ends_with(".c") {
            cmd.arg(rt.join(n));
        }
    }
    cmd.arg("-o").arg(out);
    let output = cmd.output().map_err(|e| format!("could not run zig ({}): {e}", zig.join(" ")))?;
    if std::env::var_os("FIREFLY_KEEP_C").is_some() {
        let _ = std::fs::copy(&c_path, out.with_extension("c"));
    }
    let _ = std::fs::remove_dir_all(&tmp);
    // zig leaves a .pdb next to Windows executables; it is debug info only
    if t.os == Os::Windows {
        let _ = std::fs::remove_file(out.with_extension("pdb"));
    }
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        if prog.uses_asm {
            return Err(format!(
                "error: this program cannot be built for {}: its inline assembly (`asm`) does not compile for {} (asm blocks are machine code for one architecture):\n{err}",
                t.name, t.arch
            ));
        }
        return Err(format!("compilation for {} failed:\n{err}", t.name));
    }
    Ok(())
}

/// For `firefly info`.
pub fn info_line() -> String {
    let names: Vec<&str> = TARGETS.iter().map(|x| x.name).collect();
    match crate::wasm::find_zig() {
        Some(_) => format!("cross targets: {} (via zig; C runtime, no threads/networking/SQLite/GUI)", names.join(", ")),
        None => format!("cross targets: {} — unavailable: zig not found (install zig, `pip install ziglang`, or set FIREFLY_ZIG)", names.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> String {
        match parse_target(s) {
            Ok(Selected::Host) => "host".into(),
            Ok(Selected::Cross(t)) => t.name.into(),
            Err(_) => "err".into(),
        }
    }

    #[test]
    fn target_names() {
        assert_eq!(name("windows"), "windows-x64");
        assert_eq!(name("windows-x64"), "windows-x64");
        assert_eq!(name("x86_64-windows-gnu"), "windows-x64");
        assert_eq!(name("win64"), "windows-x64");
        assert_eq!(name("macos"), "macos-arm64");
        assert_eq!(name("macos-x64"), "macos-x64");
        assert_eq!(name("x86_64-macos"), "macos-x64");
        assert_eq!(name("aarch64-linux-musl"), "linux-arm64");
        assert_eq!(name("linux-arm64"), if cfg!(all(target_os = "linux", target_arch = "aarch64")) { "host" } else { "linux-arm64" });
        assert_eq!(name("linux-x64-static"), "linux-x64");
        assert_eq!(name("x86_64-linux-musl"), "linux-x64");
        assert_eq!(name("native"), "host");
        assert_eq!(name("solaris"), "err");
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(name("linux-x64"), "host");
            assert_eq!(name("linux"), "host");
        }
    }
}
