//! `firefly setup`: makes the command `firefly` work in every new terminal (the installers call it).
//! `firefly uninstall`: takes away what the installer and this command have put on the computer.
//!
//! On Windows the installer itself changes the PATH; the uninstaller takes it back here.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Stands behind the line in the shell's settings, so that it is found again.
const MARK: &str = "# added by Firefly";

/// The folder Firefly is installed in: `<home>/bin/firefly` runs now.
fn installed() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    // (Windows writes `\\?\C:\...` here, which is not what the installer put into the PATH)
    let exe = exe.to_str().and_then(|e| e.strip_prefix(r"\\?\")).filter(|e| !e.starts_with("UNC")).map(PathBuf::from).unwrap_or(exe);
    let bin = exe.parent()?;
    let home = bin.parent()?;
    (bin.file_name()? == "bin" && home.join("lib").join("core.ffx").is_file()).then(|| home.to_path_buf())
}

/// The settings file of a shell, and the line that adds `bin` to its PATH.
fn shell_line(shell: &str, home: &Path, bin: &Path, mac: bool) -> (PathBuf, String) {
    // (inside double quotes these characters mean something to a shell)
    let quoted: String = bin.to_string_lossy().chars().flat_map(|c| ['\\'].into_iter().filter(move |_| matches!(c, '"' | '$' | '`' | '\\')).chain([c])).collect();
    let line = format!("export PATH=\"{quoted}:$PATH\"  {MARK}");
    match shell {
        "fish" => {
            let config = std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
            (config.join("fish/conf.d/firefly.fish"), format!("set -gx PATH \"{quoted}\" $PATH  {MARK}"))
        }
        "zsh" => (std::env::var_os("ZDOTDIR").map_or_else(|| home.to_path_buf(), PathBuf::from).join(".zshrc"), line),
        // a terminal on a Mac starts login shells, which read only the first of these
        "bash" if mac => {
            let login = [".bash_profile", ".bash_login", ".profile"].iter().map(|f| home.join(f)).find(|f| f.is_file());
            (login.unwrap_or_else(|| home.join(".bash_profile")), line)
        }
        "bash" => (home.join(".bashrc"), line),
        _ => (home.join(".profile"), line),
    }
}

/// Adds the line; false when it is there already.
fn add_line(file: &Path, line: &str) -> std::io::Result<bool> {
    let old = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    if String::from_utf8_lossy(&old).lines().any(|l| l.trim_end() == line) {
        return Ok(false);
    }
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let gap = if old.is_empty() || old.ends_with(b"\n") { "" } else { "\n" };
    std::fs::OpenOptions::new().create(true).append(true).open(file)?.write_all(format!("{gap}{line}\n").as_bytes())?;
    Ok(true)
}

/// Takes the marked line out again; the rest of the file stays as it is.
fn remove_line(file: &Path) -> std::io::Result<bool> {
    let Ok(old) = std::fs::read(file) else { return Ok(false) };
    let marked = |l: &[u8]| l.trim_ascii_end().ends_with(MARK.as_bytes());
    if !old.split(|b| *b == b'\n').any(marked) {
        return Ok(false);
    }
    let new: Vec<u8> = old.split_inclusive(|b| *b == b'\n').filter(|l| !marked(l)).flatten().copied().collect();
    if new.is_empty() && file.ends_with("fish/conf.d/firefly.fish") {
        std::fs::remove_file(file)?;
    } else {
        // (written in place: the file may be a link into a folder of settings)
        std::fs::write(file, new)?;
    }
    Ok(true)
}

/// The extension of this version, from the release, into the VS Code that is here.
fn vscode() -> Result<(), String> {
    let mac = ["Visual Studio Code.app", "VSCodium.app"].map(|a| format!("/Applications/{a}/Contents/Resources/app/bin/{}", if a.starts_with("VSC") { "codium" } else { "code" }));
    let names: &[&str] = if cfg!(windows) { &["code.cmd", "codium.cmd"] } else { &["code", "codium", &mac[0], &mac[1]] };
    let code = names.iter().find(|n| std::process::Command::new(n).arg("--version").output().is_ok_and(|o| o.status.success()));
    let code = code.ok_or("VS Code was not found: install it from https://code.visualstudio.com, open a new terminal and try again")?;
    let file = crate::selfupdate::extension()?;
    let dir = crate::scratch::folder("setup")?;
    let path = dir.join("firefly.vsix");
    std::fs::write(&path, file).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let done = std::process::Command::new(code).arg("--install-extension").arg(&path).arg("--force").output();
    let _ = std::fs::remove_dir_all(&dir);
    match done {
        Ok(o) if o.status.success() => println!("Firefly is in VS Code now. Restart it if it is open."),
        Ok(o) => return Err(format!("VS Code did not install the extension: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => return Err(format!("cannot start {code}: {e}")),
    }
    Ok(())
}

/// What Firefly keeps so that it needs not make or fetch it again. (Not `$FIREFLY_CACHE`: that folder is the user's.)
fn caches(home: &Path, user: &Path) -> Vec<PathBuf> {
    let mut v = vec![home.join("cache").join("lists"), home.join("cache").join("lsp"), home.join("cache").join("packages"), home.join("cache").join("zig"), user.join(".cache").join("firefly")];
    for var in ["XDG_CACHE_HOME", "LOCALAPPDATA"] {
        v.extend(std::env::var_os(var).filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("firefly")));
    }
    if cfg!(target_os = "macos") {
        v.push(user.join("Library/Caches/firefly"));
    }
    v.retain(|d| d.is_dir());
    v.sort();
    v.dedup();
    v
}

fn user_home() -> Result<PathBuf, String> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from).ok_or_else(|| "there is no home folder (HOME is not set)".into())
}

fn on_path(bin: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == bin || std::fs::canonicalize(&d).is_ok_and(|d| d == bin)))
}

pub fn setup(args: &[String]) -> Result<(), String> {
    if let Some(a) = args.iter().find(|a| *a != "--vscode") {
        return Err(format!("unknown argument '{a}' (firefly setup [--vscode])"));
    }
    if !args.is_empty() {
        return vscode();
    }
    let home = installed().ok_or("this Firefly is not installed (it does not run from a folder `.firefly/bin`): use the installer")?;
    let bin = home.join("bin");
    if cfg!(windows) {
        println!("Open a new terminal to use the command `firefly`.");
        return Ok(());
    }
    if on_path(&bin) {
        println!("The command `firefly` is ready.");
        return Ok(());
    }
    let shell = std::env::var("SHELL").unwrap_or_default();
    let shell = shell.rsplit('/').next().unwrap_or("");
    let (file, line) = shell_line(shell, &user_home()?, &bin, cfg!(target_os = "macos"));
    let now = line.strip_suffix(MARK).unwrap_or(&line).trim_end();
    match add_line(&file, &line) {
        Ok(added) => {
            if added {
                println!("Added Firefly to your PATH in {}.", file.display());
            }
            println!("Open a new terminal to use the command `firefly`, or type this in the one you have:\n    {now}");
        }
        // (settings that another program manages, for example)
        Err(e) => println!("{} can't be changed ({e}). Add this line to the settings of your shell:\n    {now}", file.display()),
    }
    Ok(())
}

pub fn uninstall(args: &[String]) -> Result<(), String> {
    if let Some(a) = args.iter().find(|a| *a != "--yes") {
        return Err(format!("unknown argument '{a}' (firefly uninstall [--yes])"));
    }
    let home = installed().ok_or("this Firefly was not put here by the installer, so it can't remove itself: use what installed it, or delete the program")?;
    let user = user_home()?;
    let caches = caches(&home, &user);
    println!("This removes Firefly {} from {}", env!("CARGO_PKG_VERSION"), home.display());
    for c in caches.iter().filter(|c| !c.starts_with(&home)) {
        println!("and what it keeps in {}", c.display());
    }
    println!("Your own projects stay.");
    if !args.iter().any(|a| a == "--yes") {
        print!("Go on? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().lock().read_line(&mut answer);
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("Nothing was removed.");
            return Ok(());
        }
    }
    let bin = home.join("bin");
    let mut files: Vec<PathBuf> = [".bashrc", ".bash_profile", ".bash_login", ".profile"].iter().map(|f| user.join(f)).collect();
    files.extend(["zsh", "fish"].map(|s| shell_line(s, &user, &bin, false).0));
    let mut found = cfg!(windows);
    for file in files {
        found |= matches!(remove_line(&file), Ok(true)) && {
            println!("Took Firefly out of {}.", file.display());
            true
        };
    }
    if !found && on_path(&bin) {
        println!("Your PATH still names {}: if you added it to the settings of your shell, you can take that line out.", bin.display());
    }
    for c in caches {
        let _ = std::fs::remove_dir_all(c);
    }
    let _ = std::fs::remove_dir(home.join("cache"));
    // only what was installed: FIREFLY_HOME may be a folder with other things in it
    if let Ok(files) = std::fs::read_dir(home.join("lib")) {
        for f in files.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "ffx")) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let _ = std::fs::remove_dir(home.join("lib"));
    if cfg!(windows) {
        remove_on_windows(&home)?;
    } else {
        for f in ["firefly", "firefly.new"] {
            let f = bin.join(f);
            if f.exists() {
                std::fs::remove_file(&f).map_err(|e| format!("cannot remove {}: {e}", f.display()))?;
            }
        }
        let _ = std::fs::remove_dir(&bin);
        let _ = std::fs::remove_dir(&home);
    }
    println!("Firefly is removed.");
    if home.join("keys").is_dir() {
        println!("Your key for publishing packages is still in {}: without it you can't publish new versions.", home.join("keys").display());
    }
    if home.join("config").is_file() {
        println!("Your settings stay in {}.", home.join("config").display());
    }
    Ok(())
}

/// The PATH and the `.ffb` files, and the program, which Windows keeps until it has ended.
fn remove_on_windows(home: &Path) -> Result<(), String> {
    let script = r#"
$ErrorActionPreference = "SilentlyContinue"
$bin = Join-Path $env:FIREFLY_GONE "bin"
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
$path = $key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
if ($path -split ";" | Where-Object { $_ -eq $bin }) {
    $key.SetValue("Path", (($path -split ";" | Where-Object { $_ -ne $bin }) -join ";"), $key.GetValueKind("Path"))
    [Environment]::SetEnvironmentVariable("FIREFLY_PATH_CHANGED", $null, "User")
}
$key.Close()
Remove-Item -Recurse -Force "HKCU:\Software\Classes\Firefly.App"
if ((Get-Item "HKCU:\Software\Classes\.ffb").GetValue("") -eq "Firefly.App") { Remove-Item -Recurse -Force "HKCU:\Software\Classes\.ffb" }
"#;
    let later = r#"
Wait-Process -Id $env:FIREFLY_PID -ErrorAction SilentlyContinue
$bin = Join-Path $env:FIREFLY_GONE "bin"
# (a virus scanner may hold the program for a while)
foreach ($n in 1..60) {
    $left = "firefly.exe", "firefly.old", "firefly.new" | ForEach-Object { Join-Path $bin $_ } | Where-Object { Test-Path -LiteralPath $_ }
    if (-not $left) { break }
    $left | ForEach-Object { Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $_ }
    Start-Sleep -Milliseconds 500
}
foreach ($d in $bin, $env:FIREFLY_GONE) { if ((Test-Path -LiteralPath $d) -and -not (Get-ChildItem -Force -LiteralPath $d)) { Remove-Item -Force -LiteralPath $d } }
"#;
    let shell = |text: &str| {
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", text]).env("FIREFLY_GONE", home).env("FIREFLY_PID", std::process::id().to_string());
        // (the folder that goes away can't be the one it works in)
        c.current_dir(std::env::temp_dir()).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c
    };
    shell(script).status().map_err(|e| format!("cannot start PowerShell: {e}"))?;
    shell(later).spawn().map_err(|e| format!("cannot start PowerShell: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_comes_and_goes() {
        let d = std::env::temp_dir().join(format!("firefly-setup-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (shell, mac) in [("bash", false), ("bash", true), ("zsh", false), ("fish", false), ("dash", false)] {
            let (_, line) = shell_line(shell, &d, Path::new("/home/a \"b\" $c/bin"), mac);
            assert!(line.contains("a \\\"b\\\" \\$c/bin"), "{line}");
            for before in ["", "alias a=b\n", "no line end", "# añadido\n\n"] {
                let f = d.join(format!("rc-{shell}-{mac}"));
                std::fs::write(&f, before).unwrap();
                assert!(add_line(&f, &line).unwrap());
                assert!(!add_line(&f, &line).unwrap());
                assert!(remove_line(&f).unwrap());
                assert!(!remove_line(&f).unwrap());
                let after = std::fs::read_to_string(&f).unwrap();
                assert_eq!(after.trim_end_matches('\n'), before.trim_end_matches('\n'));
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
