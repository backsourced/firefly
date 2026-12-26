//! What a program may do on this computer: `firefly run --sandbox` and `--allow-…`.
//!
//! Without any of these options nothing is checked. With one, everything that is not allowed is
//! refused. Every place in the runtime that opens a file, a connection, a program or a variable
//! of the environment asks here first. What asks for a path goes on with the path it gets back:
//! that is the one that was checked, whatever happens to links and the current folder meanwhile.
//!
//! The rules are fixed before the program starts. A program with `unsafe` could write over them,
//! so the compiler refuses that (src/access.rs) unless `--allow-unsafe` is given.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Error, Result};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// Nothing, everything, or what is listed.
#[derive(Default, Clone, Debug, PartialEq)]
enum Set {
    #[default]
    No,
    All,
    Only(Vec<String>),
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Rules {
    read: Set,
    write: Set,
    net: Set,
    listen: Set,
    env: Set,
    run: bool,
    /// `unsafe`, `extern`, `link` and `asm`
    pub raw: bool,
}

/// How the rules reach a program that runs as a process of its own.
pub const VARIABLE: &str = "FIREFLY_ALLOW";

static RULES: OnceLock<Option<Rules>> = OnceLock::new();

/// The rules in force; None: everything is allowed.
fn rules() -> Option<&'static Rules> {
    RULES
        .get_or_init(|| {
            let v = std::env::var_os(VARIABLE)?;
            match Rules::from_text(&v.to_string_lossy()) {
                Ok(r) => Some(r),
                Err(e) => {
                    eprintln!("error: {VARIABLE}: {e}");
                    std::process::exit(2)
                }
            }
        })
        .as_ref()
}

/// Is anything refused at all?
pub fn limited() -> bool {
    rules().is_some()
}

/// May the program have `unsafe`, `extern`, `link` and `asm`?
pub fn raw() -> bool {
    rules().is_none_or(|r| r.raw)
}

/// Put `r` in force, for this process and those that Firefly starts for the program. Must come
/// before anything asks.
pub fn set(r: Rules) {
    std::env::set_var(VARIABLE, r.to_text());
    RULES.set(Some(r)).expect("the limits are set too late");
}

impl Rules {
    /// Take one option of the command line, such as `--allow-read=data`. False: not one of these.
    pub fn option(&mut self, a: &str) -> std::result::Result<bool, String> {
        let (name, list) = a.split_once('=').map_or((a, None), |(n, l)| (n, Some(l)));
        let Some(name) = name.strip_prefix("--") else { return Ok(false) };
        let set = match name {
            "allow-read" => &mut self.read,
            "allow-write" => &mut self.write,
            "allow-net" => &mut self.net,
            "allow-listen" => &mut self.listen,
            "allow-env" => &mut self.env,
            "sandbox" | "allow-run" | "allow-unsafe" => {
                if list.is_some() {
                    return Err(format!("--{name} takes no list"));
                }
                match name {
                    "allow-run" => self.run = true,
                    "allow-unsafe" => self.raw = true,
                    _ => {}
                }
                return Ok(true);
            }
            _ if name.starts_with("allow") => return Err(format!("there is no option --{name}; there are --allow-read, --allow-write, --allow-net, --allow-listen, --allow-env, --allow-run and --allow-unsafe")),
            _ => return Ok(false),
        };
        let Some(list) = list else {
            *set = Set::All;
            return Ok(true);
        };
        let items: Vec<&str> = list.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        if items.is_empty() {
            return Err(format!("--{name}= needs a list, such as --{name}={}", match name {
                "allow-net" => "example.com",
                "allow-listen" => "8080",
                "allow-env" => "HOME",
                _ => "data",
            }));
        }
        let mut new = Vec::new();
        for it in items {
            new.push(match name {
                "allow-read" | "allow-write" => {
                    let p = real(Path::new(it), true).map_err(|e| format!("--{name}: '{it}': {e}"))?;
                    p.to_str().ok_or(format!("--{name}: '{it}' is not a name in UTF-8"))?.to_string()
                }
                "allow-net" => {
                    if it.contains('/') {
                        return Err(format!("--{name} takes names of computers, such as example.com or example.com:443, not '{it}'"));
                    }
                    host_name(it)
                }
                "allow-listen" => it.parse::<u16>().map_err(|_| format!("--{name}: '{it}' is not a port (0 to 65535)"))?.to_string(),
                _ => it.to_string(),
            });
        }
        match set {
            Set::All => {}
            Set::Only(v) => v.append(&mut new),
            Set::No => *set = Set::Only(new),
        }
        Ok(true)
    }

    fn to_text(&self) -> String {
        let mut v = vec!["sandbox".to_string()];
        for (n, s) in [("allow-read", &self.read), ("allow-write", &self.write), ("allow-net", &self.net), ("allow-listen", &self.listen), ("allow-env", &self.env)] {
            match s {
                Set::No => {}
                Set::All => v.push(n.into()),
                Set::Only(l) => v.extend(l.iter().map(|x| format!("{n}={x}"))),
            }
        }
        v.extend([(self.run, "allow-run"), (self.raw, "allow-unsafe")].iter().filter(|x| x.0).map(|x| x.1.to_string()));
        v.join("\n")
    }

    fn from_text(t: &str) -> std::result::Result<Rules, String> {
        let mut r = Rules::default();
        for l in t.lines().filter(|l| !l.is_empty()) {
            if !r.option(&format!("--{l}"))? {
                return Err(format!("'{l}' is not known"));
            }
        }
        Ok(r)
    }
}

fn refused(option: &str, what: &str) -> String {
    format!("not allowed; `firefly run {option}={what}` would allow it")
}

// ------------------------------------------------------------------ files

/// The place that `p` leads to, with every link followed; also when (the rest of) it does not
/// exist yet. `last`: follow a link at the very end, too.
fn real(p: &Path, last: bool) -> Result<PathBuf> {
    if cfg!(windows) {
        let s = p.to_string_lossy();
        // another computer, or a device; asking whether it exists would already reach it
        if s.starts_with(['\\', '/']) && s[1..].starts_with(['\\', '/']) && !is_drive(s.strip_prefix(r"\\?\").unwrap_or("")) {
            return Ok(p.to_path_buf());
        }
        // Windows drops dots and spaces at the end of a name, and reads `a:b` as a part of `a`
        let odd = |c: Component| matches!(c, Component::Normal(n) if { let n = n.to_string_lossy(); n.ends_with(['.', ' ']) || n.contains(':') });
        if p.components().any(odd) {
            return Err(Error::other("such a file name is not allowed here"));
        }
    }
    let whole = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir()?.join(p) };
    let mut todo: VecDeque<Option<OsString>> = VecDeque::new(); // None: one up
    let mut out = PathBuf::new();
    let split = |p: &Path, out: &mut PathBuf| -> Vec<Option<OsString>> {
        let mut v = Vec::new();
        for c in p.components() {
            match c {
                Component::Prefix(_) | Component::RootDir => out.push(c),
                Component::CurDir => {}
                // (Windows goes up before it follows links)
                Component::ParentDir if cfg!(windows) && v.last().is_some_and(Option::is_some) => {
                    v.pop();
                }
                Component::ParentDir => v.push(None),
                Component::Normal(n) => v.push(Some(n.to_os_string())),
            }
        }
        v
    };
    todo.extend(split(&whole, &mut out));
    let mut links = 0;
    while let Some(next) = todo.pop_front() {
        let Some(name) = next else {
            out.pop();
            continue;
        };
        let here = out.join(&name);
        if let Some(to) = std::fs::read_link(&here).ok().filter(|_| last || !todo.is_empty()) {
            links += 1;
            if links > 40 {
                return Err(Error::other("too many links"));
            }
            for c in split(&to, &mut out).into_iter().rev() {
                todo.push_front(c);
            }
        } else {
            out = match long_name(&here) {
                Some(n) => out.join(n),
                None => here,
            };
        }
    }
    Ok(out)
}

/// Windows has a second, short name for many files: `RUNNER~1` for `runneradmin`. The same place
/// has to look the same in the list and in the question. (`p` itself is no link.)
fn long_name(p: &Path) -> Option<OsString> {
    if !cfg!(windows) || !p.file_name()?.to_string_lossy().contains('~') {
        return None;
    }
    p.canonicalize().ok()?.file_name().map(|n| n.to_os_string())
}

/// Does `p` name its place without any link on the way? Then it is safe to give to code that opens
/// it by itself. The links that macOS has at the top are fine: only the system can change them.
fn direct(p: &Path) -> bool {
    let system = |d: &Path| cfg!(target_os = "macos") && ["/var", "/tmp", "/etc"].iter().any(|s| d == Path::new(s));
    p.is_absolute() && !p.components().any(|c| c == Component::ParentDir) && p.ancestors().all(|d| system(d) || std::fs::read_link(d).is_err())
}

/// May SQLite open this file for a statement, which names it itself?
pub fn attach(name: &str) -> bool {
    matches!(name, "" | ":memory:") || (!name.starts_with("file:") && direct(Path::new(name)) && read_write(name).is_ok())
}

fn is_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Places that are not files on a disk: through them a program could reach its own memory, its
/// environment, other programs or another computer. Allowed only when they are listed themselves.
fn special(p: &Path) -> bool {
    if cfg!(windows) {
        let s = p.to_string_lossy();
        return s.starts_with(['\\', '/']) && !is_drive(s.strip_prefix(r"\\?\").unwrap_or(""));
    }
    let harmless = ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];
    ["/proc", "/sys", "/dev"].iter().any(|d| p.starts_with(d)) && !harmless.iter().any(|h| p == Path::new(h))
}

fn covers(set: &Set, p: &Path) -> bool {
    let inside = |dir: &Path| {
        if cfg!(windows) {
            let low = |p: &Path| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase());
            low(p).starts_with(low(dir))
        } else {
            p.starts_with(dir)
        }
    };
    let odd = special(p);
    match set {
        Set::No => false,
        Set::All => !odd,
        Set::Only(v) => v.iter().map(Path::new).any(|d| inside(d) && (!odd || special(d))),
    }
}

fn path_for(p: &Path, read: bool, write: bool, last: bool) -> Result<PathBuf> {
    let Some(r) = rules() else { return Ok(p.to_path_buf()) };
    if p.as_os_str().is_empty() {
        return Ok(p.to_path_buf()); // (the system has its own message)
    }
    let at = real(p, last)?;
    for (needed, set, option) in [(read, &r.read, "--allow-read"), (write, &r.write, "--allow-write")] {
        if needed && !covers(set, &at) {
            return Err(Error::other(refused(option, &at.to_string_lossy())));
        }
    }
    Ok(at)
}

/// The path to read from instead of `p`, or why not.
pub fn read(p: impl AsRef<Path>) -> Result<PathBuf> {
    path_for(p.as_ref(), true, false, true)
}
pub fn write(p: impl AsRef<Path>) -> Result<PathBuf> {
    path_for(p.as_ref(), false, true, true)
}
pub fn read_write(p: impl AsRef<Path>) -> Result<PathBuf> {
    path_for(p.as_ref(), true, true, true)
}
/// For what concerns a link itself and not what it leads to.
pub fn entry(p: impl AsRef<Path>, read: bool, write: bool) -> Result<PathBuf> {
    path_for(p.as_ref(), read, write, false)
}

/// A new link could lead out of the folders that are allowed.
pub fn link() -> Result<()> {
    match rules() {
        Some(r) if r.read != Set::All || r.write != Set::All => Err(Error::other("not allowed; making links needs --allow-read and --allow-write without a list")),
        _ => Ok(()),
    }
}

/// `p`, when it may be read; for places that tell the program nothing but "there is none".
pub fn readable(p: &Path) -> bool {
    !limited() || read(p).is_ok()
}

// ------------------------------------------------------------------ network, programs, environment

/// "Example.COM.:80" as "example.com:80"
fn host_name(h: &str) -> String {
    let (name, port) = split_port(h);
    let name = name.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase();
    match port {
        Some(p) if name.contains(':') => format!("[{name}]:{p}"),
        Some(p) => format!("{name}:{p}"),
        None => name,
    }
}

fn split_port(h: &str) -> (&str, Option<&str>) {
    match h.rsplit_once(':') {
        // (an IPv6 address has many of them)
        Some((n, p)) if (!n.contains(':') || n.ends_with(']')) && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (n, Some(p)),
        _ => (h, None),
    }
}

fn may_connect(r: &Rules, host: &str, port: Option<u16>) -> bool {
    let host = host_name(&if host.contains(':') { format!("[{host}]") } else { host.to_string() });
    match &r.net {
        Set::No => false,
        Set::All => true,
        Set::Only(v) => v.iter().any(|e| {
            let (name, p) = split_port(e);
            let name = name.trim_start_matches('[').trim_end_matches(']');
            let fits = match name.strip_prefix("*.") {
                Some(end) => host.strip_suffix(end).is_some_and(|h| h.ends_with('.')),
                None => name == host,
            };
            fits && (p.is_none() || port.is_none() || p == port.map(|p| p.to_string()).as_deref())
        }),
    }
}

/// May the program connect to this computer? `port`: None to only look up its address.
pub fn connect(host: &str, port: Option<u16>) -> std::result::Result<(), String> {
    match rules() {
        Some(r) if !may_connect(r, host, port) => {
            let at = match port {
                Some(p) if host.contains(':') => format!("[{host}]:{p}"),
                Some(p) => format!("{host}:{p}"),
                None => host.to_string(),
            };
            Err(format!("cannot connect to {at}: {}", refused("--allow-net", host)))
        }
        _ => Ok(()),
    }
}

/// May the program wait for connections, or for messages, on this port? 0 is any free port.
pub fn listen(port: u16, messages: bool) -> std::result::Result<(), String> {
    let Some(r) = rules() else { return Ok(()) };
    let ok = match &r.listen {
        Set::All => true,
        Set::Only(v) => v.contains(&port.to_string()),
        Set::No => r.net == Set::All,
    };
    // (to send a message, a program needs a port of its own for the answer)
    if ok || (messages && port == 0 && r.net != Set::No) {
        return Ok(());
    }
    Err(refused("--allow-listen", &port.to_string()))
}

pub fn run() -> Result<()> {
    match rules() {
        Some(r) if !r.run => Err(Error::other("not allowed; `firefly run --allow-run` would allow it (a program started this way can do everything)")),
        _ => Ok(()),
    }
}

pub fn env(name: &str) -> std::result::Result<(), String> {
    let Some(r) = rules() else { return Ok(()) };
    let same = |a: &String| if cfg!(windows) { a.eq_ignore_ascii_case(name) } else { a == name };
    // (the standard library asks for these itself, and they are no secret)
    let ok = ["FIREFLY_LOG", "FIREFLY_RELOAD", "FIREFLY_TEST_ONLY", "FIREFLY_DEV"].contains(&name)
        || match &r.env {
            Set::No => false,
            Set::All => true,
            Set::Only(v) => v.iter().any(same),
        };
    if ok { Ok(()) } else { Err(format!("cannot read the environment variable '{name}': {}", refused("--allow-env", name))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(options: &[&str]) -> Rules {
        let mut r = Rules::default();
        for o in options {
            assert!(r.option(o).unwrap(), "{o}");
        }
        r
    }

    #[test]
    fn hosts() {
        let r = rules(&["--allow-net=Example.com,*.test.org:443,[::1]:80,127.0.0.1"]);
        for (h, p, ok) in [
            ("example.com", 80, true),
            ("EXAMPLE.com.", 443, true),
            ("www.example.com", 443, false),
            ("badexample.com", 443, false),
            ("a.test.org", 443, true),
            ("a.b.test.org", 443, true),
            ("a.test.org", 80, false),
            ("test.org", 443, false),
            ("eviltest.org", 443, false),
            ("::1", 80, true),
            ("::1", 81, false),
            ("127.0.0.1", 9, true),
            ("127.0.0.2", 9, false),
        ] {
            assert_eq!(may_connect(&r, h, Some(p)), ok, "{h}:{p}");
        }
        assert!(rules(&["--allow-net"]).net == Set::All);
        assert!(!may_connect(&rules(&["--sandbox"]), "example.com", Some(80)));
    }

    #[test]
    fn options() {
        let mut r = Rules::default();
        assert_eq!(r.option("--time"), Ok(false));
        assert_eq!(r.option("file.ffx"), Ok(false));
        assert!(r.option("--allow-reed").is_err());
        assert!(r.option("--allow-read=").is_err());
        assert!(r.option("--allow-listen=http").is_err());
        assert!(r.option("--allow-net=https://x.org").is_err());
        assert!(r.option("--allow-run=git").is_err());
        let r = rules(&["--allow-read=a,b", "--allow-env=HOME", "--allow-run", "--allow-net", "--allow-net=x"]);
        assert_eq!(Rules::from_text(&r.to_text()), Ok(r));
        assert!(Rules::from_text("allow-everything").is_err());
        assert!(Rules::from_text("nonsense").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn paths() {
        let d = std::env::temp_dir().join(format!("firefly-allow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("in/sub")).unwrap();
        std::fs::create_dir_all(d.join("out")).unwrap();
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, d.join(at)).unwrap();
        link("../out", "in/away");
        link("../out/not-there", "in/dangling");
        link("loop", "in/loop");
        link("in", "door");
        let d = d.canonicalize().unwrap();
        let r = rules(&[&format!("--allow-read={}/in", d.display())]);
        let ok = |p: &str| real(&d.join(p), true).is_ok_and(|p| covers(&r.read, &p));
        assert!(ok("in") && ok("in/sub/new/file") && ok("door/x") && ok("in/away/../in/x") && ok("in/sub/../x"));
        assert!(!ok("out") && !ok("in/away") && !ok("in/away/x") && !ok("in/dangling") && !ok("in/loop") && !ok("in/../out"));
        assert!(!ok("in/sub/../../out") && !ok("in2") && !ok("in/none/../../out/x"));
        assert!(direct(&d.join("in/sub/new")) && direct(&d.join("out")));
        assert!(!direct(&d.join("in/away/x")) && !direct(&d.join("in/dangling")) && !direct(&d.join("door/x")) && !direct(&d.join("in/../out")) && !direct(Path::new("in")));
        // a link itself is where it is
        assert_eq!(real(&d.join("in/away"), false).unwrap(), d.join("in/away"));
        let _ = std::fs::remove_dir_all(&d);

        let all = rules(&["--allow-read", "--allow-write=/"]);
        for p in ["/proc/self/mem", "/proc/self/environ", "/sys/power/state", "/dev/sda"] {
            assert!(!covers(&all.read, Path::new(p)) && !covers(&all.write, Path::new(p)), "{p}");
        }
        assert!(covers(&all.read, Path::new("/dev/null")) && covers(&all.read, Path::new("/etc/hosts")));
        assert!(covers(&rules(&["--allow-read=/proc/cpuinfo"]).read, Path::new("/proc/cpuinfo")));
    }
}
