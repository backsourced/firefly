//! `firefly upgrade` without paths: fetch the newest Firefly from its GitHub repository and
//! install it over this one. (With paths it converts code, see upgrade.rs.)
//!
//! A release carries `version.txt`, and per system `firefly-<os>-<cpu>.tar.gz` with its
//! `.sha256`. The archive holds `bin/firefly` and `lib/*.ffx`, in one folder or at the top. The new
//! program is checked (checksum, and that it starts) before it takes the place of the old one.
//! `FIREFLY_UPGRADE_URL` replaces the address of the releases page (a mirror, tests).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const RELEASES: &str = "https://github.com/backsourced/firefly/releases";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

/// This system's name in the release files, e.g. `linux-x64`.
fn system() -> String {
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{cpu}", std::env::consts::OS)
}

/// The files `bin/firefly[.exe]` and `lib/*.ffx` of a `.tar.gz` archive, as (name, contents).
fn unpack(packed: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(packed).read_to_end(&mut tar).map_err(|e| format!("the download is damaged: {e}"))?;
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(head) = tar.get(at..at + 512) {
        if head.iter().all(|&b| b == 0) {
            break;
        }
        let field = |a: usize, n: usize| String::from_utf8_lossy(&head[a..a + n]).trim_matches(['\0', ' ']).to_string();
        let size = usize::from_str_radix(&field(124, 12), 8).map_err(|_| "the download is damaged: bad archive entry")?;
        let body = tar.get(at + 512..at + 512 + size).ok_or("the download is damaged: it ends too early")?;
        at += 512 + size.div_ceil(512) * 512;
        if !matches!(head[156], b'0' | 0) {
            continue; // folders and the like
        }
        // only the last two parts of the name count, so nothing can land outside the installation
        let name = field(0, 100);
        let mut parts = name.rsplit('/');
        let (file, dir) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let program = dir == "bin" && file == format!("firefly{}", std::env::consts::EXE_SUFFIX);
        if program || (dir == "lib" && file.ends_with(".ffx") && !file.contains('\\')) {
            out.push((format!("{dir}/{file}"), body.to_vec()));
        }
    }
    Ok(out)
}

/// Put the unpacked files in place. The program goes last: until then the old one keeps working.
fn install(files: &[(String, Vec<u8>)], exe: &Path, version: &str) -> Result<(), String> {
    let program = &files.iter().find(|f| f.0.starts_with("bin/")).ok_or("the download has no firefly program in it")?.1;
    let cannot = |p: &Path, e: std::io::Error| format!("cannot write {}: {e} (is Firefly installed for all users? then run this as administrator)", p.display());
    let new = exe.with_file_name(format!("firefly-new-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
    std::fs::write(&new, program).map_err(|e| cannot(&new, e))?;
    let r = swap(files, exe, &new, version, &cannot);
    if r.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    r
}

fn swap(files: &[(String, Vec<u8>)], exe: &Path, new: &Path, version: &str, cannot: &dyn Fn(&Path, std::io::Error) -> String) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o755)).map_err(|e| cannot(new, e))?;
    }
    let says = Command::new(new).arg("--version").output().map_err(|e| format!("Firefly {version} does not start on this system: {e}. Nothing was changed."))?;
    if !says.status.success() || String::from_utf8_lossy(&says.stdout).trim() != format!("firefly {version}") {
        return Err(format!("Firefly {version} does not start on this system: {}. Nothing was changed.", String::from_utf8_lossy(&says.stderr).trim()));
    }
    // the standard library's sources, when they are installed beside the program
    if let Some(lib) = exe.parent().and_then(|b| b.parent()).map(|h| h.join("lib")).filter(|l| l.join("core.ffx").is_file()) {
        for (name, body) in files.iter().filter(|f| f.0.starts_with("lib/")) {
            let p = lib.join(&name[4..]);
            std::fs::write(&p, body).map_err(|e| cannot(&p, e))?;
        }
    }
    if cfg!(windows) {
        // a running program cannot be replaced there, but it can be renamed
        let old = exe.with_extension("old");
        let _ = std::fs::remove_file(&old);
        // (a virus scanner may hold a new file for a moment)
        let rename = |from: &Path, to: &Path| {
            let mut r = std::fs::rename(from, to);
            for _ in 0..50 {
                if !r.as_ref().is_err_and(|e| matches!(e.raw_os_error(), Some(5 | 32))) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                r = std::fs::rename(from, to);
            }
            r
        };
        rename(exe, &old).map_err(|e| cannot(exe, e))?;
        if let Err(e) = rename(new, exe) {
            let _ = rename(&old, exe);
            return Err(cannot(exe, e));
        }
        return Ok(());
    }
    std::fs::rename(new, exe).map_err(|e| cannot(exe, e))
}

/// The newest version, or None if this one is the newest.
fn newer(base: &str) -> Result<Option<String>, String> {
    let url = format!("{base}/latest/download/version.txt");
    let (status, body) = firefly_rt::net::download(&url).map_err(|e| format!("cannot check for a new version: {e}"))?;
    if status == 404 {
        return Err(format!("cannot check for a new version: no release has been published at {base}"));
    }
    if status != 200 {
        return Err(format!("cannot check for a new version: {url} answered with status {status}"));
    }
    let text = String::from_utf8_lossy(&body).trim().trim_start_matches('v').to_string();
    let v = parse_version(&text).ok_or_else(|| format!("cannot check for a new version: {url} does not hold a version number"))?;
    Ok((v > parse_version(VERSION).unwrap_or_default()).then_some(text))
}

fn fetch(base: &str, version: &str) -> Result<Vec<u8>, String> {
    let name = format!("firefly-{}.tar.gz", system());
    let url = format!("{base}/download/v{version}/{name}");
    let (status, sum) = firefly_rt::net::download(&format!("{url}.sha256"))?;
    if status == 404 {
        return Err(format!("Firefly {version} has no ready-to-run download for this system ({}). Build it from source: {base}/tag/v{version}", system()));
    }
    let want = String::from_utf8_lossy(&sum).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if status != 200 || want.len() != 64 {
        return Err(format!("cannot read the checksum of {name} (status {status})"));
    }
    let (status, packed) = firefly_rt::net::download(&url)?;
    if status != 200 {
        return Err(format!("cannot download {url} (status {status})"));
    }
    let got: String = crate::bundle::sha256(&packed).iter().map(|b| format!("{b:02x}")).collect();
    if got != want {
        return Err(format!("the download does not match its checksum, so it was not installed ({url})"));
    }
    Ok(packed)
}

/// The VS Code extension of this version.
pub fn extension() -> Result<Vec<u8>, String> {
    let base = std::env::var("FIREFLY_UPGRADE_URL").unwrap_or_else(|_| RELEASES.into());
    let url = format!("{}/download/v{VERSION}/firefly-lang-{VERSION}.vsix", base.trim_end_matches('/'));
    match firefly_rt::net::download(&url)? {
        (200, file) => Ok(file),
        (status, _) => Err(format!("cannot download {url} (status {status})")),
    }
}

/// Is this program part of a source folder's build rather than an installation?
fn is_build_output(exe: &Path) -> bool {
    let up = |n: usize| exe.ancestors().nth(n).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    matches!(up(1).as_str(), "release" | "debug") && exe.ancestors().skip(2).any(|p| p.join(".rustc_info.json").is_file())
}

/// `firefly upgrade [--check]`. True if nothing is left to do.
pub fn run(check: bool) -> Result<bool, String> {
    let base = std::env::var("FIREFLY_UPGRADE_URL").unwrap_or_else(|_| RELEASES.into());
    let base = base.trim_end_matches('/');
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|e| format!("cannot find the installed program: {e}"))?;
    if cfg!(windows) {
        let _ = std::fs::remove_file(exe.with_extension("old")); // from the last upgrade
    }
    let mut program = exe.clone();
    match newer(base)? {
        None => println!("Firefly {VERSION} is the newest version."),
        Some(v) if check => println!("Firefly {v} is available (this is {VERSION}). Run `firefly upgrade` to install it."),
        Some(v) => {
            if is_build_output(&exe) {
                return Err(format!("Firefly {v} is available, but {} was built in a source folder. Get the new source and run ./install.sh there.", exe.display()));
            }
            println!("Downloading Firefly {v}...");
            install(&unpack(&fetch(base, &v)?)?, &exe, &v)?;
            println!("Updated Firefly from {VERSION} to {v} ({}).\nWhat changed: {base}/tag/v{v}", exe.display());
            program = PathBuf::from(&exe);
        }
    }
    // in a project: does its code need converting for this version? (the new program knows)
    let Some((root, _)) = std::env::current_dir().ok().and_then(|d| crate::project::find_project(&d)) else { return Ok(true) };
    let out = Command::new(&program).args(["upgrade", "--check"]).arg(&root).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(true);
    }
    print!("\nThis project has code for an older Firefly:\n{}", String::from_utf8_lossy(&out.stdout));
    println!("Run `firefly upgrade {}` to convert it.", if std::env::current_dir().and_then(|d| crate::driver::canonical(&d)).is_ok_and(|d| d == root) { ".".into() } else { format!("\"{}\"", root.display()) });
    Ok(!check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.8.0\n"), Some((0, 8, 0)));
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        for bad in ["", "0.8", "0.8.0.1", "0.8.x", "<html>"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn damaged_archives_are_errors() {
        assert!(unpack(b"not a gzip file").is_err());
        assert!(unpack(&[]).is_err());
    }
}
