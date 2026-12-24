//! Builds the Firefly runtime as a static library (with the C `main` entry point) so that
//! `firefly build` can link standalone executables without needing Rust at run time.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=rt/src");
    println!("cargo:rerun-if-changed=rt/Cargo.toml");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Windows gives a program 1 MB of stack: as much as elsewhere is needed for deeply nested code
        println!("cargo:rustc-link-arg-bins=/STACK:16777216");
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let target_dir = out.join("rt-target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(&cargo)
        .args(["rustc", "--release", "--locked", "--color", "never", "--manifest-path", "rt/Cargo.toml", "--features", "entry", "--message-format", "json-render-diagnostics", "--target-dir"])
        .arg(&target_dir)
        .args(["--crate-type", "staticlib", "--", "--print", "native-static-libs"])
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .expect("failed to run cargo to build the Firefly runtime");
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "building the Firefly runtime library failed:\n{messages}");
    // the system libraries (macOS: frameworks) a program must be linked with, as rustc knows them
    let libs = messages.lines().rev().find_map(|l| l.split_once("native-static-libs: ")).map(|x| x.1.trim()).unwrap_or("");
    println!("cargo:rustc-env=FIREFLY_RT_LINKS={libs}");
    // library file name differs by toolchain: libfirefly_rt.a (GNU/Unix) or firefly_rt.lib (MSVC)
    let rel = target_dir.join("release");
    let lib = ["libfirefly_rt.a", "firefly_rt.lib"]
        .iter()
        .map(|n| rel.join(n))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("runtime library not found in {}", rel.display()));
    let mut files = vec![lib];
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // crates bring import libraries of their own there (windows.0.52.0.lib), found nowhere else
        let paths = linked_paths(&String::from_utf8_lossy(&output.stdout));
        for l in libs.split_whitespace() {
            files.extend(paths.iter().map(|p| p.join(l)).find(|p| p.is_file()));
        }
        files.dedup();
    }
    // Embed it compressed: rustc needs many times the size of an embedded file in memory.
    let packed = out.join("firefly_rt.gz");
    let file = std::io::BufWriter::new(std::fs::File::create(&packed).expect("cannot create the packed runtime library"));
    let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::new(6));
    for f in &files {
        let mut input = std::fs::File::open(f).expect("cannot open the runtime library");
        let size = input.metadata().expect("cannot read the runtime library").len();
        writeln!(gz, "{} {size}", f.file_name().unwrap().to_string_lossy()).expect("cannot pack the runtime library");
        std::io::copy(&mut input, &mut gz).expect("cannot pack the runtime library");
    }
    gz.finish().and_then(|mut f| f.flush()).expect("cannot write the packed runtime library");
    println!("cargo:rustc-env=FIREFLY_RT_LIB={}", packed.display());
    base_program(&cargo, &target_dir, &out);
}

/// The ready-made executable for building without a C compiler (rt/src/program.rs), packed.
fn base_program(cargo: &str, target_dir: &Path, out: &Path) {
    let output = Command::new(cargo)
        .args(["build", "--release", "--color", "never", "--manifest-path", "rt/Cargo.toml", "--features", "base", "--bin", "firefly-base"])
        .args(["--config", "profile.release.strip=true", "--target-dir"])
        .arg(target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .expect("failed to run cargo to build the base program");
    assert!(output.status.success(), "building the base program failed:\n{}", String::from_utf8_lossy(&output.stderr));
    let exe = target_dir.join("release").join(format!("firefly-base{}", std::env::consts::EXE_SUFFIX));
    let packed = out.join("firefly_base.gz");
    let mut gz = flate2::write::GzEncoder::new(std::fs::File::create(&packed).expect("cannot create the packed base program"), flate2::Compression::new(9));
    std::io::copy(&mut std::fs::File::open(&exe).expect("cannot open the base program"), &mut gz).expect("cannot pack the base program");
    gz.finish().expect("cannot write the packed base program");
    println!("cargo:rustc-env=FIREFLY_BASE={}", packed.display());
}

/// The library folders that build scripts announced, from cargo's JSON messages.
fn linked_paths(messages: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for l in messages.lines() {
        let Some((_, rest)) = l.split_once("\"linked_paths\":[") else { continue };
        for p in rest.split(']').next().unwrap_or("").split(',') {
            let p = p.trim_matches('"').replace("\\\\", "\\");
            out.push(PathBuf::from(p.split_once('=').map_or(p.as_str(), |x| x.1)));
        }
    }
    out
}
