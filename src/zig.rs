//! zig, the C compiler for WebAssembly and for other systems. When the computer has none, Firefly
//! fetches it once (about 100 MB) from the Python package index, where zig's makers publish it for every
//! system under a fixed address, checks it and keeps it in `~/.firefly/cache/zig`.
//! `FIREFLY_NO_DOWNLOAD=1` turns this off.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "0.17.1";

/// The file for this system: its address and SHA-256.
fn source() -> Option<(&'static str, &'static str)> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "https://files.pythonhosted.org/packages/59/e3/2a34676370a11c36b7cd04ffb2439c1089c0530cf4b01408c77cf7f8d9c3/ziglang-0.17.1-py3-none-manylinux_2_12_x86_64.manylinux2010_x86_64.musllinux_1_1_x86_64.whl",
            "ea6cc5d87b033cf0aedfbc8f9549a908cae6c50ac31f1698188fa48a74524b54",
        ),
        ("linux", "aarch64") => (
            "https://files.pythonhosted.org/packages/91/72/bb7c4f098ba3e535fa2ebefd9f26327ba63fb0672562959255cb5dd37aff/ziglang-0.17.1-py3-none-manylinux_2_17_aarch64.manylinux2014_aarch64.musllinux_1_1_aarch64.whl",
            "b7c5f02fccd40f89b999ee16a1f5ddced56e6182370f8affe494bcf8a28cf07e",
        ),
        ("macos", "aarch64") => (
            "https://files.pythonhosted.org/packages/ea/e1/4a9a97324fcf2d292c14a2e0121ea0df86c01d0c307ea24fa35aebaccd15/ziglang-0.17.1-py3-none-macosx_13_0_arm64.whl",
            "09953b6af7f64168b915180a42774f520f92d86ef6331b28e33915c7e1f0bb23",
        ),
        ("macos", "x86_64") => (
            "https://files.pythonhosted.org/packages/17/f6/f4dfc8cf0e510980fda251a8edf99823b9446f5d7a2a6a24801e55e09c28/ziglang-0.17.1-py3-none-macosx_13_0_x86_64.whl",
            "4e0b4b9c02b8d0d220e9948010f860b62ff11d96abb39762eca5fa2ef3f7bc97",
        ),
        ("windows", _) => (
            "https://files.pythonhosted.org/packages/c8/6c/2013114fa780f0cf490cdc98bdd5bf7dce706a5dbd86e50ec4132cf7d4b1/ziglang-0.17.1-py3-none-win_amd64.whl",
            "69c3dfc3aff6a297ec4017aa904782c0e450eb988982d7f675d83edce27526fb",
        ),
        _ => return None,
    })
}

fn folder() -> Option<PathBuf> {
    crate::packages::home().map(|h| h.join("cache").join("zig").join(VERSION))
}

fn program(dir: &Path) -> PathBuf {
    dir.join(format!("zig{}", std::env::consts::EXE_SUFFIX))
}

/// The zig fetched earlier.
pub fn fetched() -> Option<String> {
    folder().map(|d| program(&d)).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned())
}

/// The command that runs zig; fetches it when there is none. `what` needs it.
pub fn get(what: &str) -> Result<Vec<String>, String> {
    if let Some(z) = crate::wasm::find_zig() {
        return Ok(z);
    }
    let by_hand = "install it (https://ziglang.org, or `pip install ziglang`) or set FIREFLY_ZIG to the zig command";
    let off = std::env::var("FIREFLY_NO_DOWNLOAD").is_ok_and(|v| !v.is_empty() && v != "0");
    let (Some((url, sum)), Some(dir), false) = (source(), folder(), off) else {
        return Err(format!("error: {what} needs zig as its C compiler, and none was found.\n  {by_hand}"));
    };
    eprintln!("{what} needs the C compiler zig. Fetching it once (about 100 MB)...");
    install(url, sum, &dir).map_err(|e| format!("error: {what} needs zig as its C compiler, and fetching it failed: {e}\n  {by_hand}"))?;
    Ok(vec![program(&dir).to_string_lossy().into_owned()])
}

fn install(url: &str, sum: &str, dir: &Path) -> Result<(), String> {
    let (status, file) = firefly_rt::net::download(url)?;
    if status != 200 {
        return Err(format!("{url} answered with status {status}"));
    }
    let got: String = crate::bundle::sha256(&file).iter().map(|b| format!("{b:02x}")).collect();
    if got != sum {
        return Err("the download does not match its checksum".into());
    }
    // beside its place, then moved there: nobody sees half of it
    let fresh = dir.with_extension(format!("tmp{}", std::process::id()));
    let made = unzip(&file, "ziglang/", &fresh).and_then(|()| {
        let zig = program(&fresh);
        #[cfg(unix)]
        std::fs::set_permissions(&zig, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
        let out = Command::new(&zig).arg("version").output().map_err(|e| format!("it does not start on this system: {e}"))?;
        if !out.status.success() {
            return Err(format!("it does not start on this system: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        match std::fs::rename(&fresh, dir) {
            Err(_) if program(dir).is_file() => Ok(()), // another build was faster
            r => r.map_err(|e| format!("cannot write {}: {e}", dir.display())),
        }
    });
    let _ = std::fs::remove_dir_all(&fresh);
    made
}

/// Unpacks what a zip archive holds below `prefix` into the folder `to`.
fn unzip(zip: &[u8], prefix: &str, to: &Path) -> Result<(), String> {
    let bad = || "the download is damaged".to_string();
    let num = |at: usize, n: usize| zip.get(at..at + n).map(|b| b.iter().rev().fold(0usize, |a, &x| a << 8 | x as usize)).ok_or_else(bad);
    // the list of files stands at the end, and behind it where it begins
    let end = (0..=zip.len().saturating_sub(22)).rev().take(1 << 16).find(|&i| zip[i..].starts_with(b"PK\x05\x06")).ok_or_else(bad)?;
    let mut at = num(end + 16, 4)?;
    for _ in 0..num(end + 10, 2)? {
        if num(at, 4)? != 0x0201_4b50 {
            return Err(bad());
        }
        let (method, packed, size) = (num(at + 10, 2)?, num(at + 20, 4)?, num(at + 24, 4)?);
        let (name_len, extra, comment, head) = (num(at + 28, 2)?, num(at + 30, 2)?, num(at + 32, 2)?, num(at + 42, 4)?);
        let name = zip.get(at + 46..at + 46 + name_len).and_then(|b| std::str::from_utf8(b).ok()).ok_or_else(bad)?;
        at += 46 + name_len + extra + comment;
        let Some(name) = name.strip_prefix(prefix).filter(|n| !n.is_empty() && !n.ends_with('/')) else { continue };
        if name.contains(['\\', ':']) || name.split('/').any(|p| matches!(p, "" | "." | "..")) {
            return Err(bad());
        }
        let body = head + 30 + num(head + 26, 2)? + num(head + 28, 2)?;
        let body = zip.get(body..body + packed).ok_or_else(bad)?;
        let mut data = Vec::with_capacity(size);
        match method {
            0 => data.extend_from_slice(body),
            8 => drop(flate2::read::DeflateDecoder::new(body).take(size as u64 + 1).read_to_end(&mut data).map_err(|_| bad())?),
            _ => return Err(bad()),
        }
        if data.len() != size {
            return Err(bad());
        }
        let file = to.join(name);
        let made = std::fs::create_dir_all(file.parent().unwrap_or(to)).and_then(|()| std::fs::write(&file, data));
        made.map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    Ok(())
}
