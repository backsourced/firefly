//! `firefly upgrade` without paths: fetch the newest Firefly from its GitHub repository and
//! install it over this one. (With paths it converts code, see upgrade.rs.)
//!
//! A release carries `release.txt`, which names its version and the checksum of every file, the
//! signature of that text (see signing.rs), and per system `firefly-<os>-<cpu>.tar.gz`. The archive
//! holds `bin/firefly` and `lib/*.ffx`, in one folder or at the top. The new program is checked
//! (signature, checksum, and that it starts) before it takes the place of the old one.
//! `FIREFLY_UPGRADE_URL` replaces the address of the releases page (a mirror, tests), and
//! `FIREFLY_UPGRADE_KEY` is the public key of a page that signs with its own. `version.txt` and the
//! `.sha256` files of a release are for the installers and for Firefly before 1.3.

use crate::semver::Version;
use crate::signing::Release;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const RELEASES: &str = "https://github.com/backsourced/firefly/releases";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn parse_version(s: &str) -> Option<Version> {
    Version::parse(s.trim().trim_start_matches('v'))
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

fn releases() -> String {
    let base = std::env::var("FIREFLY_UPGRADE_URL").unwrap_or_else(|_| RELEASES.into());
    base.trim_end_matches('/').to_string()
}

/// The signed list of files at `at`, a folder of the releases page. None: there is no such release.
fn signed(at: &str) -> Result<Option<Release>, String> {
    let url = format!("{at}/release.txt");
    let get = |url: &str| match firefly_rt::net::download(url)? {
        (200, body) => Ok(Some(body)),
        (404, _) => Ok(None),
        (status, _) => Err(format!("{url} answered with status {status}")),
    };
    let Some(text) = get(&url)? else {
        // (releases before 1.3 were not signed)
        return match get(&format!("{at}/version.txt"))? {
            Some(_) => Err(format!("the release at {at} is not signed. Nothing was changed")),
            None => Ok(None),
        };
    };
    let refuse = |why: String| format!("the release at {at} can't be trusted: {why}. Nothing was changed");
    let sig = get(&format!("{url}.minisig"))?.ok_or_else(|| refuse("its signature is missing".into()))?;
    Release::open(&text, &sig).map(Some).map_err(refuse)
}

/// The newest release, or None if this version is the newest.
fn newer(base: &str) -> Result<Option<Release>, String> {
    let cannot = |e: String| format!("cannot check for a new version: {e}");
    let r = signed(&format!("{base}/latest/download")).map_err(cannot)?.ok_or_else(|| cannot(format!("no release has been published at {base}")))?;
    let v = parse_version(&r.version).ok_or_else(|| cannot(format!("'{}' is not a version number", r.version)))?;
    let mine = parse_version(VERSION).ok_or_else(|| cannot(format!("this is '{VERSION}'")))?;
    Ok((v > mine).then_some(r))
}

/// A file of the release, exactly as it was signed.
fn fetch(base: &str, r: &Release, name: &str) -> Result<Vec<u8>, String> {
    let url = format!("{base}/download/v{}/{name}", r.version);
    match firefly_rt::net::download(&url)? {
        (200, body) => r.check(name, &body).map(|_| body),
        (status, _) => Err(format!("cannot download {url} (status {status})")),
    }
}

/// The VS Code extension of this version.
pub fn extension() -> Result<Vec<u8>, String> {
    let base = releases();
    let at = format!("{base}/download/v{VERSION}");
    let r = signed(&at)?.ok_or_else(|| format!("there is no release of Firefly {VERSION} at {base}"))?;
    if r.version != VERSION {
        return Err(format!("the release at {at} is Firefly {}, not {VERSION}", r.version));
    }
    fetch(&base, &r, &format!("firefly-lang-{VERSION}.vsix"))
}

/// Is this program part of a source folder's build rather than an installation?
fn is_build_output(exe: &Path) -> bool {
    let up = |n: usize| exe.ancestors().nth(n).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    matches!(up(1).as_str(), "release" | "debug") && exe.ancestors().skip(2).any(|p| p.join(".rustc_info.json").is_file())
}

/// `firefly upgrade [--check]`. True if nothing is left to do.
pub fn run(check: bool) -> Result<bool, String> {
    let base = releases();
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|e| format!("cannot find the installed program: {e}"))?;
    if cfg!(windows) {
        let _ = std::fs::remove_file(exe.with_extension("old")); // from the last upgrade
    }
    let mut program = exe.clone();
    match newer(&base)? {
        None => println!("Firefly {VERSION} is the newest version."),
        Some(r) if check => println!("Firefly {} is available (this is {VERSION}). Run `firefly upgrade` to install it.", r.version),
        Some(r) => {
            let v = &r.version;
            if is_build_output(&exe) {
                return Err(format!("Firefly {v} is available, but {} was built in a source folder. Get the new source and run ./install.sh there.", exe.display()));
            }
            let name = format!("firefly-{}.tar.gz", system());
            if r.sum(&name).is_none() {
                return Err(format!("Firefly {v} has no ready-to-run download for this system ({}). Build it from source: {base}/tag/v{v}", system()));
            }
            println!("Downloading Firefly {v}...");
            install(&unpack(&fetch(&base, &r, &name)?)?, &exe, v)?;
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
        assert_eq!(parse_version("v0.8.0\n"), Version::parse("0.8.0"));
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        // a trial version is older than the real one and newer than those before
        assert!(parse_version("2.0.1-rc.1") > parse_version("2.0.0") && parse_version("2.0.1-rc.1") < parse_version("2.0.1"));
        assert!(parse_version(VERSION).is_some());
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
