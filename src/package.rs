//! `firefly package [file] [--name N] [--version V] [--targets ...] [-o dist]`: ready-to-ship
//! files for a program.
//!
//! Targets (default `host,web,ffb`):
//! * `host`: a native build for this computer, packaged the way this OS expects:
//!   Linux: `name-ver-linux-arch.tar.gz` (executable, .desktop file, run script) and a `.deb`
//!   when `dpkg-deb` exists; macOS: `Name.app` zipped; Windows: a zip with `name.exe`.
//! * `web`: the WebAssembly build (`index.html` + js + wasm + assets) zipped for any web host.
//! * `ffb`: the portable single-file app (runs wherever Firefly is installed).
//! * a cross target (`linux-x64-static`, `linux-arm64`, `windows-x64`, `macos-arm64`, ...):
//!   cross-compiled and packaged like `host` for that OS (the cross runtime has no GPU,
//!   threads or networking; for those, run `firefly package` on that OS, e.g. in CI).
//!
//! Every target is built by running this same `firefly` (build, bundle), so packaging uses
//! exactly the normal build paths. A target that fails is reported and the others continue.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Opts {
    file: Option<String>,
    name: Option<String>,
    version: String,
    targets: Vec<String>,
    out: PathBuf,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { file: None, name: None, version: "1.0.0".into(), targets: vec!["host".into(), "web".into(), "ffb".into()], out: PathBuf::from("dist") };
    let mut i = 0;
    while i < args.len() {
        let next = || args.get(i + 1).cloned().ok_or(format!("{} needs a value", args[i]));
        match args[i].as_str() {
            "--name" => o.name = Some(next()?),
            "--version" => o.version = next()?,
            "--targets" | "-t" => o.targets = next()?.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            "-o" | "--out" => o.out = PathBuf::from(next()?),
            a if !a.starts_with('-') && o.file.is_none() => {
                o.file = Some(a.to_string());
                i += 1;
                continue;
            }
            a => return Err(format!("unknown option '{a}' (see `firefly help`)")),
        }
        i += 2;
    }
    Ok(o)
}

fn me() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("firefly"))
}

fn run_firefly(args: &[&str]) -> Result<(), String> {
    let out = Command::new(me()).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if msg.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { msg })
    }
}

/// `tar -czf out -C dir name` (tar ships with Linux, macOS and Windows 10+).
fn tar_gz(dir: &Path, name: &str, out: &Path) -> Result<(), String> {
    let st = Command::new("tar").arg("-czf").arg(out).arg("-C").arg(dir).arg(name).status().map_err(|e| format!("tar: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err("tar failed".into())
    }
}

// ---------------------------------------------------------------- a minimal zip writer (stored)

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn files_under(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut es: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    es.sort();
    for p in es {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if p.is_dir() {
            files_under(&p, &r, out);
        } else {
            out.push((r, p));
        }
    }
}

/// A zip of `dir` (entries relative to `dir`'s parent, so the folder itself is the top entry).
/// Files are stored uncompressed; `exec` names files that get Unix execute permission.
fn zip_dir(dir: &Path, out: &Path, exec: &[&str]) -> Result<(), String> {
    let top = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut files = Vec::new();
    files_under(dir, &top, &mut files);
    let mut z: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    for (name, path) in &files {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let crc = crc32(&data);
        let off = z.len() as u32;
        le32(&mut z, 0x0403_4b50);
        le16(&mut z, 20);
        le16(&mut z, 0x0800); // UTF-8 names
        le16(&mut z, 0); // stored
        le16(&mut z, 0);
        le16(&mut z, 0x21); // 1980-01-01
        le32(&mut z, crc);
        le32(&mut z, data.len() as u32);
        le32(&mut z, data.len() as u32);
        le16(&mut z, name.len() as u16);
        le16(&mut z, 0);
        z.extend_from_slice(name.as_bytes());
        z.extend_from_slice(&data);
        let mode: u32 = if exec.iter().any(|e| name.ends_with(e)) { 0o100755 } else { 0o100644 };
        le32(&mut central, 0x0201_4b50);
        le16(&mut central, 0x0314); // made by: Unix, 2.0
        le16(&mut central, 20);
        le16(&mut central, 0x0800);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le16(&mut central, 0x21);
        le32(&mut central, crc);
        le32(&mut central, data.len() as u32);
        le32(&mut central, data.len() as u32);
        le16(&mut central, name.len() as u16);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le32(&mut central, mode << 16);
        le32(&mut central, off);
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = z.len() as u32;
    let cd_len = central.len() as u32;
    z.extend_from_slice(&central);
    le32(&mut z, 0x0605_4b50);
    le16(&mut z, 0);
    le16(&mut z, 0);
    le16(&mut z, files.len() as u16);
    le16(&mut z, files.len() as u16);
    le32(&mut z, cd_len);
    le32(&mut z, cd_off);
    le16(&mut z, 0);
    std::fs::write(out, z).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- per-OS layouts

fn title_case(s: &str) -> String {
    s.split(|c: char| c == '-' || c == '_' || c == ' ').filter(|w| !w.is_empty()).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect::<Vec<_>>().join(" ")
}

fn package_linux(exe: &Path, name: &str, ver: &str, arch: &str, out: &Path, made: &mut Vec<PathBuf>) -> Result<(), String> {
    let stage = std::env::temp_dir().join(format!("firefly-pkg-{}", std::process::id()));
    let folder = format!("{name}-{ver}-linux-{arch}");
    let root = stage.join(&folder);
    std::fs::create_dir_all(root.join("bin")).map_err(|e| e.to_string())?;
    std::fs::copy(exe, root.join("bin").join(name)).map_err(|e| e.to_string())?;
    let _ = Command::new("strip").arg(root.join("bin").join(name)).status();
    std::fs::write(root.join(name), format!("#!/bin/sh\nexec \"$(dirname \"$0\")/bin/{name}\" \"$@\"\n")).map_err(|e| e.to_string())?;
    std::fs::write(root.join(format!("{name}.desktop")), format!("[Desktop Entry]\nType=Application\nName={}\nExec={name}\nTerminal=false\nCategories=Utility;\n", title_case(name))).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(0o755));
    }
    let tgz = out.join(format!("{folder}.tar.gz"));
    tar_gz(&stage, &folder, &tgz)?;
    made.push(tgz);
    // a .deb when dpkg-deb is available
    if Command::new("dpkg-deb").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        let deb_root = stage.join("deb");
        let deb_arch = if arch == "arm64" { "arm64" } else { "amd64" };
        std::fs::create_dir_all(deb_root.join("usr/bin")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(deb_root.join("usr/share/applications")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(deb_root.join("DEBIAN")).map_err(|e| e.to_string())?;
        std::fs::copy(root.join("bin").join(name), deb_root.join("usr/bin").join(name)).map_err(|e| e.to_string())?;
        std::fs::copy(root.join(format!("{name}.desktop")), deb_root.join("usr/share/applications").join(format!("{name}.desktop"))).map_err(|e| e.to_string())?;
        let pkg: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '-' }).collect();
        std::fs::write(deb_root.join("DEBIAN/control"), format!("Package: {pkg}\nVersion: {ver}\nArchitecture: {deb_arch}\nMaintainer: {name} <nobody@localhost>\nDescription: {}\n built with Firefly\n", title_case(name))).map_err(|e| e.to_string())?;
        let deb = out.join(format!("{pkg}_{ver}_{deb_arch}.deb"));
        let st = Command::new("dpkg-deb").arg("--build").arg("--root-owner-group").arg(&deb_root).arg(&deb).output().map_err(|e| e.to_string())?;
        if st.status.success() {
            made.push(deb);
        }
    }
    let _ = std::fs::remove_dir_all(&stage);
    Ok(())
}

fn package_macos(exe: &Path, name: &str, ver: &str, arch: &str, out: &Path, made: &mut Vec<PathBuf>) -> Result<(), String> {
    let stage = std::env::temp_dir().join(format!("firefly-pkg-mac-{}", std::process::id()));
    let app_name = title_case(name);
    let app = stage.join(format!("{app_name}.app"));
    std::fs::create_dir_all(app.join("Contents/MacOS")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(app.join("Contents/Resources")).map_err(|e| e.to_string())?;
    std::fs::copy(exe, app.join("Contents/MacOS").join(name)).map_err(|e| e.to_string())?;
    let id: String = name.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>CFBundleName</key><string>{app_name}</string>\n<key>CFBundleExecutable</key><string>{name}</string>\n<key>CFBundleIdentifier</key><string>app.firefly.{id}</string>\n<key>CFBundleVersion</key><string>{ver}</string>\n<key>CFBundleShortVersionString</key><string>{ver}</string>\n<key>CFBundlePackageType</key><string>APPL</string>\n<key>NSHighResolutionCapable</key><true/>\n</dict></plist>\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    let z = out.join(format!("{name}-{ver}-macos-{arch}.zip"));
    zip_dir(&app, &z, &[&format!("MacOS/{name}")])?;
    made.push(z);
    let _ = std::fs::remove_dir_all(&stage);
    Ok(())
}

fn package_windows(exe: &Path, name: &str, ver: &str, arch: &str, out: &Path, made: &mut Vec<PathBuf>) -> Result<(), String> {
    let stage = std::env::temp_dir().join(format!("firefly-pkg-win-{}", std::process::id()));
    let folder = stage.join(format!("{name}-{ver}-windows-{arch}"));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    std::fs::copy(exe, folder.join(format!("{name}.exe"))).map_err(|e| e.to_string())?;
    let z = out.join(format!("{name}-{ver}-windows-{arch}.zip"));
    zip_dir(&folder, &z, &[])?;
    made.push(z);
    let _ = std::fs::remove_dir_all(&stage);
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let input = match &o.file {
        Some(f) => PathBuf::from(f),
        None => crate::project::project_main(Path::new("."))?,
    };
    let input_s = input.to_string_lossy().into_owned();
    let name = o.name.clone().unwrap_or_else(|| {
        // a project's folder name, or the file name
        let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into());
        if stem == "main" {
            std::fs::canonicalize(&input).ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).and_then(|d| {
                let d = if d.file_name().is_some_and(|n| n == "src") { d.parent().map(|x| x.to_path_buf()).unwrap_or(d) } else { d };
                d.file_name().map(|n| n.to_string_lossy().into_owned())
            }).unwrap_or(stem)
        } else {
            stem
        }
    });
    std::fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    let work = std::env::temp_dir().join(format!("firefly-package-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let mut made: Vec<PathBuf> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    for t in &o.targets {
        let r: Result<(), String> = match t.as_str() {
            "ffb" => {
                let f = o.out.join(format!("{name}.ffb"));
                run_firefly(&["bundle", &input_s, "-o", &f.to_string_lossy()]).map(|()| made.push(f))
            }
            "web" => {
                let dir = work.join(format!("{name}-{}-web", o.version));
                let _ = std::fs::create_dir_all(&dir);
                let base = dir.join(&name);
                run_firefly(&["build", "--target", "wasm", &input_s, "-o", &base.to_string_lossy()]).and_then(|()| {
                    let html = dir.join(format!("{name}.html"));
                    if html.is_file() {
                        let _ = std::fs::rename(&html, dir.join("index.html"));
                    }
                    let z = o.out.join(format!("{name}-{}-web.zip", o.version));
                    zip_dir(&dir, &z, &[]).map(|()| made.push(z))
                })
            }
            "host" => {
                let exe = crate::driver::exe_path(work.join(&name));
                run_firefly(&["build", &input_s, "-o", &exe.to_string_lossy()]).and_then(|()| {
                    if cfg!(target_os = "macos") {
                        package_macos(&exe, &name, &o.version, arch, &o.out, &mut made)
                    } else if cfg!(windows) {
                        package_windows(&exe, &name, &o.version, arch, &o.out, &mut made)
                    } else {
                        package_linux(&exe, &name, &o.version, arch, &o.out, &mut made)
                    }
                })
            }
            cross_t => {
                let exe = work.join(format!("{name}-{cross_t}"));
                run_firefly(&["build", "--target", cross_t, &input_s, "-o", &exe.to_string_lossy()]).and_then(|()| {
                    // the cross build may add .exe
                    let exe = if exe.is_file() { exe.clone() } else { exe.with_extension("exe") };
                    let a = if cross_t.contains("arm64") { "arm64" } else { "x64" };
                    if cross_t.starts_with("windows") {
                        package_windows(&exe, &name, &o.version, a, &o.out, &mut made)
                    } else if cross_t.starts_with("macos") {
                        package_macos(&exe, &name, &o.version, a, &o.out, &mut made)
                    } else {
                        package_linux(&exe, &name, &o.version, a, &o.out, &mut made)
                    }
                })
            }
        };
        if let Err(e) = r {
            failed.push((t.clone(), e));
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    for f in &made {
        let kb = std::fs::metadata(f).map(|m| m.len() / 1024).unwrap_or(0);
        println!("  {}  ({} KB)", f.display(), kb);
    }
    for (t, e) in &failed {
        let first = e.lines().find(|l| !l.trim().is_empty()).unwrap_or(e);
        println!("  {t}: not packaged: {first}");
    }
    if made.is_empty() {
        return Err("nothing was packaged".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc32_known() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF4_3926);
    }
}
