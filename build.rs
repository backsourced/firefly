//! Builds the Firefly runtime as a static library (with the C `main` entry point) so that
//! `firefly build` can link standalone executables without needing Rust at run time.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=rt/src");
    println!("cargo:rerun-if-changed=rt/Cargo.toml");
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let target_dir = out.join("rt-target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--release", "--manifest-path", "rt/Cargo.toml", "--features", "entry", "--target-dir"])
        .arg(&target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .expect("failed to run cargo to build the Firefly runtime");
    assert!(status.success(), "building the Firefly runtime library failed");
    // library file name differs by toolchain: libfirefly_rt.a (GNU/Unix) or firefly_rt.lib (MSVC)
    let rel = target_dir.join("release");
    let lib = ["libfirefly_rt.a", "firefly_rt.lib"]
        .iter()
        .map(|n| rel.join(n))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("runtime library not found in {}", rel.display()));
    println!("cargo:rustc-env=FIREFLY_RT_LIB={}", lib.display());
}
