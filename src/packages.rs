//! Packages: choosing versions, fetching them, `firefly.lock`, the package list and publishing.
//!
//! The package list is a branch of a git repository, without a server behind it. It holds a file
//! per published version, `packages/NAME/VERSION.json`, that says in which repository and commit
//! the package is and what its files hash to, and `advisories/ID.json` for known security holes.
//! Packages are fetched from their own repositories and checked against that hash.
//!
//! Each entry is signed by the author of the package, with a key that only they have. The first
//! install of a package writes its key into `firefly.lock`; from then on only versions by that key
//! are accepted, or by one that it named as its successor. So neither the list nor the repository
//! can bring something new into a project that already uses the package.
//!
//! What a project uses ends up in its `.firefly/deps/NAME`, one version of each package.

use crate::bundle::{hex, sha256};
use crate::minijson::{self as json, J};
use crate::project::{self, Manifest};
use crate::semver::{Req, Version};
use crate::signing::{self, Mine};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const LIST: &str = "https://github.com/backsourced/firefly#packages";
const LOCK_HEAD: &str = "# firefly.lock: what `firefly install` chose. Commit this file, so that everyone gets the same.\n";

type Res<T> = Result<T, String>;

// ----------------------------------------------------------------- git

fn git(dir: Option<&Path>, args: &[&str]) -> Res<Vec<u8>> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    // never wait for a password nobody can type
    c.args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    let out = c.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "packages need git, which is not installed here (https://git-scm.com)".to_string(),
        _ => format!("cannot run git: {e}"),
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
        return Err(format!("git {} failed: {}", args.iter().find(|a| !a.starts_with('-')).unwrap_or(&""), err.last().unwrap_or(&"no message")));
    }
    Ok(out.stdout)
}

fn git_text(dir: Option<&Path>, args: &[&str]) -> Res<String> {
    Ok(String::from_utf8_lossy(&git(dir, args)?).trim().to_string())
}

fn is_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A folder that is gone again when this is dropped.
struct Temp(PathBuf);

impl Temp {
    fn new(what: &str) -> Res<Temp> {
        Ok(Temp(crate::scratch::folder(what)?))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn check_url(url: &str) -> Res<()> {
    if url.starts_with('-') || url.contains("::") || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(format!("'{url}' is not the address of a git repository"));
    }
    Ok(())
}

/// The commit that a branch, tag or the default branch (`None`) of a repository is at.
fn find_commit(url: &str, rev: Option<&str>) -> Res<String> {
    check_url(url)?;
    if let Some(r) = rev.filter(|r| is_commit(r)) {
        return Ok(r.to_lowercase());
    }
    let list = git_text(None, &["ls-remote", "--", url])?;
    let refs: HashMap<&str, &str> = list.lines().filter_map(|l| l.split_once('\t')).map(|(c, r)| (r, c)).collect();
    let Some(rev) = rev else {
        return refs.get("HEAD").map(|c| c.to_string()).ok_or(format!("the repository {url} is empty"));
    };
    // (`^{}`: the commit that an annotated tag points to)
    for r in [format!("refs/tags/{rev}^{{}}"), format!("refs/tags/{rev}"), format!("refs/heads/{rev}"), rev.to_string()] {
        if let Some(c) = refs.get(r.as_str()) {
            return Ok(c.to_string());
        }
    }
    if rev.len() >= 7 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        let t = Temp::new("git")?;
        git(Some(&t.0), &["init", "-q", "--bare"])?;
        git(Some(&t.0), &["fetch", "-q", "--filter=blob:none", "--", url, "+refs/*:refs/*"])?;
        if let Ok(c) = git_text(Some(&t.0), &["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")]) {
            return Ok(c);
        }
    }
    Err(format!("the repository {url} has no branch, tag or commit '{rev}'"))
}

/// The files of a package, by path (with `/`).
type Files = BTreeMap<String, Vec<u8>>;

/// The files in folder `dir` of a commit. They are read from git itself, not from a working copy,
/// so that they are the same bytes on every system.
fn tree(repo: &Path, commit: &str, dir: &str) -> Res<Files> {
    let at = if dir.is_empty() { commit.to_string() } else { format!("{commit}:{dir}") };
    let list = git(Some(repo), &["ls-tree", "-r", "-z", "--full-tree", &at])?;
    let mut names = Vec::new();
    for e in list.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let e = String::from_utf8(e.to_vec()).map_err(|_| "a file name in the package is not UTF-8")?;
        let (info, path) = e.split_once('\t').ok_or("git ls-tree: cannot read its answer")?;
        let mut info = info.split(' ');
        let mode = info.next().unwrap_or("");
        let id = info.nth(1).unwrap_or("").to_string();
        // links could lead out of the package, and other repositories are not fetched
        if mode == "120000" || mode == "160000" {
            continue;
        }
        let odd = path.split('/').any(|p| p.is_empty() || p == "." || p == ".." || p.eq_ignore_ascii_case(".git") || p.ends_with(['.', ' ']));
        if odd || path.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) || path.chars().any(char::is_control) {
            return Err(format!("the package has a file with the name '{}', which is not possible on every system", path.escape_debug()));
        }
        names.push((path.to_string(), id));
    }
    let mut c = Command::new("git");
    c.arg("-C").arg(repo).args(["cat-file", "--batch"]).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    let mut to = child.stdin.take().unwrap();
    let ask: String = names.iter().map(|n| format!("{}\n", n.1)).collect();
    let writer = std::thread::spawn(move || std::io::Write::write_all(&mut to, ask.as_bytes()));
    let out = child.wait_with_output().map_err(|e| e.to_string())?.stdout;
    let _ = writer.join();
    // for each: `ID blob SIZE\n`, the bytes, `\n`
    let mut files = Files::new();
    let mut rest = &out[..];
    for (path, _) in names {
        let nl = rest.iter().position(|b| *b == b'\n').ok_or("git cat-file: its answer is cut off")?;
        let size: usize = std::str::from_utf8(&rest[..nl]).ok().and_then(|h| h.rsplit(' ').next()?.parse().ok()).ok_or(format!("git cannot read {path}"))?;
        let body = rest.get(nl + 1..nl + 1 + size).ok_or("git cat-file: its answer is cut off")?;
        files.insert(path, body.to_vec());
        rest = &rest[(nl + 2 + size).min(rest.len())..];
    }
    Ok(files)
}

fn fetch(url: &str, commit: &str, dir: &str) -> Res<Files> {
    check_url(url)?;
    let t = Temp::new("git")?;
    git(Some(&t.0), &["init", "-q", "--bare"])?;
    if git(Some(&t.0), &["fetch", "-q", "--depth", "1", "--", url, commit]).is_err() {
        // not every server gives out single commits
        git(Some(&t.0), &["fetch", "-q", "--", url, "+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"])?;
    }
    if git(Some(&t.0), &["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_err() {
        return Err(format!("the repository {url} no longer has the commit {commit}"));
    }
    tree(&t.0, commit, dir)
}

/// One number for all files: their names, sizes and contents.
fn checksum(files: &Files) -> String {
    let mut all = Vec::new();
    for (p, c) in files {
        all.extend_from_slice(format!("{} {}\n", p, c.len()).as_bytes());
        all.extend_from_slice(&sha256(c));
    }
    hex(&sha256(&all))
}

// ----------------------------------------------------------------- the package list

pub fn home() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("FIREFLY_HOME") {
        return Some(h.into());
    }
    let h = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(Path::new(&h).join(".firefly"))
}

/// The address of the list: `URL` or `URL#BRANCH`. From `FIREFLY_REGISTRY`, `registry = "..."` in
/// `~/.firefly/config`, or the public one.
fn list_url() -> String {
    if let Some(r) = std::env::var("FIREFLY_REGISTRY").ok().filter(|r| !r.is_empty()) {
        return r;
    }
    config("registry").unwrap_or_else(|| LIST.to_string())
}

/// A line `name = "value"` of `~/.firefly/config`.
fn config(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(home()?.join("config")).ok()?;
    text.lines().find_map(|l| l.trim().strip_prefix(name)?.trim().strip_prefix('=').map(|r| r.trim().trim_matches('"').to_string()))
}

/// Everything in the public list is signed. A list of one's own may do without, unless
/// `signed = true` in `~/.firefly/config` asks for it.
fn only_signed() -> bool {
    list_url() == LIST || config("signed").is_some_and(|v| v == "true")
}

fn split_branch(url: &str) -> (&str, Option<&str>) {
    match url.rsplit_once('#') {
        Some((u, b)) if !b.is_empty() && !b.contains('/') => (u, Some(b)),
        _ => (url, None),
    }
}

/// One published version.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub version: Version,
    pub url: String,
    pub commit: String,
    pub dir: String,
    pub sum: String,
    pub description: String,
    pub license: String,
    pub firefly: String,
    pub deps: Vec<(String, String)>,
    /// taken back by its author, with the reason: not chosen any more, but still there
    pub yanked: Option<String>,
    /// the author's signature for that
    pub yank_signature: String,
    /// `ed25519:...`, the author's public key; empty if the entry is not signed
    pub key: String,
    pub signature: String,
    /// the author's keys from before, newest first, each with its signature for the one after it
    pub earlier: Vec<(String, String)>,
}

impl Entry {
    fn read(text: &str) -> Res<Entry> {
        let j = json::parse(text)?;
        let s = |k: &str| j.get(k).str().unwrap_or("").to_string();
        let version = Version::parse(&s("version")).ok_or(format!("'{}' is not a version like 1.2.0", s("version")))?;
        let deps = match j.get("dependencies") {
            J::Obj(m) => m.iter().map(|(k, v)| (k.clone(), v.str().unwrap_or("").to_string())).collect(),
            _ => vec![],
        };
        let e = Entry {
            name: s("name"),
            version,
            url: s("repository"),
            commit: s("commit"),
            dir: s("directory"),
            sum: s("checksum"),
            description: s("description"),
            license: s("license"),
            firefly: s("firefly"),
            deps,
            yanked: j.get("yanked").str().map(String::from),
            yank_signature: s("yank_signature"),
            key: s("key"),
            signature: s("signature"),
            earlier: match j.get("earlier_keys") {
                J::Arr(a) => a.iter().map(|x| (x.get("key").str().unwrap_or("").to_string(), x.get("signature").str().unwrap_or("").to_string())).collect(),
                _ => vec![],
            },
        };
        valid_name(&e.name)?;
        check_url(&e.url)?;
        if !is_commit(&e.commit) || e.sum.len() != 64 || !e.sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("its commit or checksum is not complete".into());
        }
        Ok(e)
    }

    fn write(&self) -> String {
        let q = |s: &str| J::Str(s.to_string()).dump();
        let mut t = String::from("{\n");
        let mut field = |k: &str, v: &str| {
            if !v.is_empty() {
                t.push_str(&format!("  {}: {},\n", q(k), q(v)));
            }
        };
        field("name", &self.name);
        field("version", &self.version.to_string());
        field("description", &self.description);
        field("license", &self.license);
        field("firefly", &self.firefly);
        field("repository", &self.url);
        field("directory", &self.dir);
        field("commit", &self.commit);
        field("checksum", &self.sum);
        field("yanked", self.yanked.as_deref().unwrap_or(""));
        field("yank_signature", &self.yank_signature);
        field("key", &self.key);
        field("signature", &self.signature);
        if !self.earlier.is_empty() {
            let old: Vec<String> = self.earlier.iter().map(|(k, s)| format!("    {{ \"key\": {}, \"signature\": {} }}", q(k), q(s))).collect();
            t.push_str(&format!("  \"earlier_keys\": [\n{}\n  ],\n", old.join(",\n")));
        }
        let deps: Vec<String> = self.deps.iter().map(|(n, r)| format!("    {}: {}", q(n), q(r))).collect();
        t.push_str(&if deps.is_empty() { "  \"dependencies\": {}\n}\n".to_string() } else { format!("  \"dependencies\": {{\n{}\n  }}\n}}\n", deps.join(",\n")) });
        t
    }
}

/// What a signature is made for: each part with its length in front, so that no two entries have the
/// same text. It must never change; a new form would get another first part.
fn signed_text(parts: &[&str]) -> String {
    parts.iter().map(|p| format!("{}:{p}\n", p.len())).collect()
}

impl Entry {
    /// An entry that says nothing but a name and a version.
    fn bare(name: &str, version: Version) -> Entry {
        let no = String::new;
        Entry { name: name.into(), version, url: no(), commit: no(), dir: no(), sum: no(), description: no(), license: no(), firefly: no(), deps: vec![], yanked: None, yank_signature: no(), key: no(), signature: no(), earlier: vec![] }
    }

    /// Everything the entry says except that it was taken back, which comes later.
    fn text(&self) -> String {
        let (version, deps, old) = (self.version.to_string(), self.deps.iter().collect::<BTreeSet<_>>(), self.earlier.len().to_string());
        let count = deps.len().to_string();
        let mut p = vec!["firefly-package-1", &self.name, &version, &self.url, &self.dir, &self.commit, &self.sum, &self.description, &self.license, &self.firefly, &self.key, &old];
        p.extend(self.earlier.iter().map(|e| e.0.as_str()));
        p.push(&count);
        p.extend(deps.iter().flat_map(|d| [d.0.as_str(), d.1.as_str()]));
        signed_text(&p)
    }

    fn yank_text(&self) -> String {
        signed_text(&["firefly-yank-1", &self.name, &self.version.to_string(), self.yanked.as_deref().unwrap_or("")])
    }

    fn sign(&mut self, me: &Mine) {
        self.key = me.public();
        self.earlier = me.earlier();
        self.signature = me.sign(&self.text());
    }

    /// Is it signed? An error if it is signed wrongly.
    fn check(&self) -> Res<bool> {
        if self.key.is_empty() && self.signature.is_empty() && self.earlier.is_empty() {
            return Ok(false);
        }
        if !signing::verify(&self.key, &self.text(), &self.signature) {
            return Err(format!("the entry of {} {} in the package list was changed after its author signed it", self.name, self.version));
        }
        if !signing::good_chain(&self.key, &self.earlier) {
            return Err(format!("the entry of {} {} in the package list names earlier keys that did not agree to the new one", self.name, self.version));
        }
        Ok(true)
    }

    /// Its key is `key`, or takes the place of it. Only for entries that passed `check`.
    fn follows(&self, key: &str) -> bool {
        self.key == key || self.earlier.iter().any(|e| e.0 == key)
    }
}

/// May `e` come into a project whose lock file has `had`? `list`: the package's other versions.
fn trust(e: &Entry, had: Option<&Locked>, list: &[Entry], only_signed: bool, accept: bool) -> Res<()> {
    let (name, v) = (&e.name, &e.version);
    let signed = e.check().map_err(|x| format!("{x}. Nothing was installed"))?;
    if !signed && only_signed {
        return Err(format!("{name} {v} is not signed by its author, so it could be from anyone. Nothing was installed"));
    }
    let Some(had) = had.filter(|h| h.version.is_some()) else { return Ok(()) };
    let old = had.version.as_ref().unwrap();
    if old == v && had.sum != e.sum {
        return Err(format!("{name} {v} is not what it was when this project began to use it: firefly.lock has another checksum than the package list, and a published version never changes. Nothing was installed.\nIf you know why, take the line of '{name}' out of firefly.lock"));
    }
    if had.key.is_empty() || accept || e.follows(&had.key) {
        return Ok(());
    }
    // a version from before the key was replaced
    if v < old && signed && list.iter().any(|o| o.key == had.key && o.follows(&e.key) && o.check() == Ok(true)) {
        return Ok(());
    }
    let what = if signed { format!("is signed with another key than {old}, which this project uses") } else { format!("is not signed, but {old}, which this project uses, is") };
    Err(format!(
        "{name} {v} {what}. Nothing was installed.\n  key in firefly.lock: {}\n  key of {v}: {}\nSomebody may have taken over the package. Its author can also have lost the old key: ask them, not the package list or the repository.\nIf the new key is right, `firefly update {name} --accept-key` uses it from now on",
        had.key,
        if signed { &e.key } else { "none" }
    ))
}

fn valid_name(n: &str) -> Res<()> {
    let good = n.len() >= 2 && n.len() <= 40 && n.starts_with(|c: char| c.is_ascii_lowercase()) && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !good {
        return Err(format!("'{n}' can't be the name of a package: 2 to 40 small letters, digits and `_`, starting with a letter (programs write `import {}`)", if n.is_empty() { "name".into() } else { n.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_") }));
    }
    if ["std", "firefly", "lib", "main", "src", "tests", "core"].contains(&n) {
        return Err(format!("'{n}' can't be the name of a package, because it means something else in Firefly"));
    }
    Ok(())
}

struct List {
    dir: PathBuf,
}

impl List {
    /// The newest state of the list.
    fn open() -> Res<List> {
        let whole = list_url();
        let (url, branch) = split_branch(&whole);
        check_url(url)?;
        let base = home().ok_or("there is no home folder to keep the package list in: set FIREFLY_HOME")?.join("cache").join("lists");
        let dir = base.join(&hex(&sha256(whole.as_bytes()))[..16]);
        let what = branch.map_or("HEAD".to_string(), |b| format!("refs/heads/{b}"));
        if !dir.join(".git").exists() {
            std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make the folder '{}': {e}", dir.display()))?;
            git(Some(&dir), &["init", "-q"])?;
        }
        let got = git(Some(&dir), &["fetch", "-q", "--depth", "1", "--", url, &what]);
        if let Err(e) = got {
            // without a network the last known state has to do
            if git(Some(&dir), &["rev-parse", "--verify", "-q", "HEAD"]).is_ok() {
                eprintln!("note: the package list could not be updated ({e}); using what was there before");
                return Ok(List { dir });
            }
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("cannot get the package list from {url}: {e}"));
        }
        git(Some(&dir), &["-c", "core.autocrlf=false", "reset", "-q", "--hard", "FETCH_HEAD"])?;
        Ok(List { dir })
    }

    /// Every version of a package, newest first.
    fn versions(&self, name: &str) -> Res<Vec<Entry>> {
        let mut v = Vec::new();
        if valid_name(name).is_ok() {
            for f in std::fs::read_dir(self.dir.join("packages").join(name)).into_iter().flatten().flatten() {
                let p = f.path();
                if p.extension().is_some_and(|e| e == "json") {
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    match Entry::read(&text) {
                        Ok(e) if e.name == name => v.push(e),
                        Ok(e) => return Err(format!("the package list is damaged: {} is about '{}'", p.display(), e.name)),
                        Err(e) => return Err(format!("the package list is damaged: {}: {e}", p.display())),
                    }
                }
            }
        }
        v.sort_by(|a, b| b.version.cmp(&a.version));
        Ok(v)
    }

    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.dir.join("packages")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| valid_name(n).is_ok()).collect();
        v.sort();
        v
    }

    fn missing(&self, name: &str) -> String {
        let near = self.names().into_iter().map(|n| (distance(&n, name), n)).filter(|x| x.0 <= 2).min();
        match near {
            Some((_, n)) => format!("there is no package '{name}' in the list (did you mean '{n}'?)"),
            None => format!("there is no package '{name}' in the list (`firefly search WORD` looks for one)"),
        }
    }

    fn advisories(&self) -> Vec<Advisory> {
        let mut v = Vec::new();
        for f in std::fs::read_dir(self.dir.join("advisories")).into_iter().flatten().flatten() {
            let Some(j) = std::fs::read_to_string(f.path()).ok().and_then(|t| json::parse(&t).ok()) else { continue };
            let s = |k: &str| j.get(k).str().unwrap_or("").to_string();
            let affected = match j.get("affected") {
                J::Arr(a) => a.iter().filter_map(|x| Req::parse(x.str()?)).collect(),
                _ => vec![],
            };
            v.push(Advisory { id: s("id"), package: s("package"), affected, fixed: s("fixed"), severity: s("severity"), title: s("title"), url: s("url") });
        }
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
}

struct Advisory {
    id: String,
    package: String,
    affected: Vec<Req>,
    fixed: String,
    severity: String,
    title: String,
    url: String,
}

/// How many letters to add, drop or change to get from one word to the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut last = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let d = (last + (x != *y) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            last = std::mem::replace(&mut row[j + 1], d);
        }
    }
    row[b.len()]
}

// ----------------------------------------------------------------- firefly.lock

/// What was chosen for one dependency. In the file: `name = "VERSION URL COMMIT sha256:SUM DIR"`,
/// with `git` as the version of a dependency on a repository. The key of a signed one has a line of
/// its own, `name.key = "ed25519:..."`, which Firefly before 1.3 passes over.
#[derive(Clone, Debug, PartialEq)]
pub struct Locked {
    pub version: Option<Version>,
    pub url: String,
    pub commit: String,
    pub sum: String,
    pub dir: String,
    /// the key of its author, or empty
    pub key: String,
}

impl Locked {
    fn read(s: &str) -> Option<Locked> {
        let p: Vec<&str> = s.splitn(5, ' ').collect();
        if p.len() < 4 || !is_commit(p[2]) {
            return None;
        }
        let version = if p[0] == "git" { None } else { Some(Version::parse(p[0])?) };
        let sum = p[3].strip_prefix("sha256:")?;
        if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) || check_url(p[1]).is_err() {
            return None;
        }
        Some(Locked { version, url: p[1].into(), commit: p[2].into(), sum: sum.into(), dir: p.get(4).unwrap_or(&"").to_string(), key: String::new() })
    }
    fn write(&self) -> String {
        let v = self.version.as_ref().map_or("git".to_string(), |v| v.to_string());
        format!("{v} {} {} sha256:{} {}", self.url, self.commit, self.sum, self.dir).trim_end().to_string()
    }
    fn of(e: &Entry) -> Locked {
        Locked { version: Some(e.version.clone()), url: e.url.clone(), commit: e.commit.clone(), sum: e.sum.clone(), dir: e.dir.clone(), key: e.key.clone() }
    }
}

type Lock = BTreeMap<String, Locked>;

/// The lock file, and the commits of one written by Firefly before 1.0.
fn read_lock(root: &Path) -> (Lock, HashMap<String, String>) {
    let (mut m, mut old, mut keys) = (Lock::new(), HashMap::new(), vec![]);
    let text = std::fs::read_to_string(root.join("firefly.lock")).unwrap_or_default();
    for l in text.lines() {
        let l = project::strip_comment(l).trim();
        let Some((k, v)) = l.split_once('=') else { continue };
        let (k, v) = (k.trim().to_string(), v.trim().trim_matches('"'));
        if let Some(x) = Locked::read(v) {
            if project::check_dep_name(&k).is_ok() {
                m.insert(k, x);
            }
        } else if let Some(name) = k.strip_suffix(".key") {
            keys.push((name.to_string(), v.to_string()));
        } else if is_commit(v) && project::check_dep_name(&k).is_ok() {
            old.insert(k, v.to_string());
        }
    }
    for (name, key) in keys {
        if let Some(l) = m.get_mut(&name) {
            l.key = key;
        }
    }
    (m, old)
}

fn write_lock(root: &Path, lock: &Lock) -> Res<()> {
    let mut t = String::from(LOCK_HEAD);
    for (k, v) in lock {
        t.push_str(&format!("{k} = \"{}\"\n", v.write()));
        if !v.key.is_empty() {
            t.push_str(&format!("{k}.key = \"{}\"\n", v.key));
        }
    }
    let p = root.join("firefly.lock");
    if std::fs::read_to_string(&p).is_ok_and(|old| old == t) {
        return Ok(());
    }
    std::fs::write(&p, t).map_err(|e| format!("cannot write '{}': {e}", p.display()))
}

// ----------------------------------------------------------------- installing

const MARK: &str = ".installed";

fn folder(root: &Path, name: &str) -> PathBuf {
    root.join(".firefly").join("deps").join(name)
}

fn write_files(dir: &Path, files: &Files) -> Res<()> {
    for (p, c) in files {
        let to = dir.join(p);
        std::fs::create_dir_all(to.parent().unwrap()).and_then(|_| std::fs::write(&to, c)).map_err(|e| format!("cannot write '{}': {e}", to.display()))?;
    }
    Ok(())
}

fn read_files(dir: &Path, at: &str, out: &mut Files) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = format!("{at}{}", e.file_name().to_string_lossy());
        if e.path().is_dir() {
            read_files(&e.path(), &format!("{name}/"), out);
        } else if let Ok(b) = std::fs::read(e.path()) {
            out.insert(name, b);
        }
    }
}

/// Replace folder `to` by one with these files, at once.
fn put(to: &Path, files: &Files, mark: Option<&str>) -> Res<()> {
    let base = to.parent().unwrap();
    let tmp = base.join(format!(".new-{}-{}", to.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("cannot make the folder '{}': {e}", tmp.display()))?;
    write_files(&tmp, files)?;
    if let Some(m) = mark {
        let _ = std::fs::write(tmp.join(MARK), m);
    }
    let _ = std::fs::remove_dir_all(to);
    std::fs::rename(&tmp, to).or_else(|e| {
        let _ = std::fs::remove_dir_all(&tmp);
        // another process may have been faster
        if to.join("firefly.toml").exists() { Ok(()) } else { Err(format!("cannot make the folder '{}': {e}", to.display())) }
    })
}

thread_local! {
    /// Say what new packages can reach, and ask when there is somebody to ask.
    static SHOW: std::cell::Cell<Option<Ask>> = const { std::cell::Cell::new(None) };
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    /// `--yes`: only say it
    No,
    Yes,
}

/// Before the files of a package come into the project: what can it reach that the version there
/// before (`old`, empty for none) could not?
fn present(name: &str, version: &str, new: &Files, old: &Files) -> Res<()> {
    use crate::access;
    use std::io::IsTerminal;
    let Some(ask) = SHOW.get() else { return Ok(()) };
    let (uses, had) = (access::of_package(new.iter()), access::kinds(&access::of_package(old.iter())));
    let more = access::kinds(&uses) & !had;
    let what = format!("{name} {version}");
    if more == 0 {
        if old.is_empty() {
            println!("{what} reaches nothing outside the program");
        }
        return Ok(());
    }
    print!("{what} can {}reach\n{}", if had != 0 || !old.is_empty() { "now also " } else { "" }, access::show(&uses, more, false));
    if ask == Ask::Yes && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        print!("use it? [y/N] ");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut a = String::new();
        let _ = std::io::stdin().read_line(&mut a);
        if !matches!(a.trim().to_lowercase().as_str(), "y" | "yes") {
            return Err(format!("{what} was not installed (`firefly inspect {name}` shows more)"));
        }
    }
    Ok(())
}

/// `firefly inspect NAME[@VERSION]`, `git:URL[#REV]` or a folder: what a package can reach,
/// without putting it into a project.
pub fn inspect(args: &[String]) -> Res<()> {
    use crate::access;
    let [what] = args else { return Err("usage: firefly inspect NAME[@VERSION] | git:URL[#TAG] | FOLDER".into()) };
    let mut files = Files::new();
    let from;
    if let Some((url, rev)) = git_spec(what) {
        let commit = find_commit(url, rev)?;
        files = fetch(url, &commit, "")?;
        from = format!("{url} at {}", &commit[..12]);
    } else if what.contains(['/', '\\', '.']) && !what.contains('@') {
        let dir = Path::new(what);
        if !dir.join("firefly.toml").is_file() {
            return Err(format!("there is no package in '{what}' (no firefly.toml)"));
        }
        for part in ["src", "firefly.toml"] {
            let p = dir.join(part);
            if p.is_dir() {
                read_files(&p, &format!("{part}/"), &mut files);
            } else if let Ok(b) = std::fs::read(&p) {
                files.insert(part.into(), b);
            }
        }
        from = what.clone();
    } else {
        let (name, req) = what.split_once('@').map_or((what.as_str(), None), |(n, r)| (n, Some(r)));
        let list = List::open()?;
        let all = list.versions(name)?;
        if all.is_empty() {
            return Err(list.missing(name));
        }
        let e = match req {
            Some(r) => {
                let r = Req::parse(r).ok_or(format!("'{r}' is not a version (examples: 1.2, ^1.2.3, ~1.4, =2.0.1)"))?;
                all.iter().find(|e| r.matches(&e.version)).ok_or(format!("there is no such version of '{name}'"))?
            }
            None => all.iter().find(|e| e.yanked.is_none() && e.version.pre.is_empty()).unwrap_or(&all[0]),
        };
        files = fetch(&e.url, &e.commit, &e.dir)?;
        if checksum(&files) != e.sum {
            return Err(format!("the package '{name}' at {} is not what was published: its files do not have the checksum in the list", e.url));
        }
        from = if e.key.is_empty() { format!("{}, not signed", e.url) } else { format!("{}, signed with {}", e.url, e.key) };
        if let Some(y) = &e.yanked {
            println!("taken back by its author: {y}");
        }
    }
    let toml = files.get("firefly.toml").map(|t| String::from_utf8_lossy(t).into_owned()).ok_or("the package has no firefly.toml")?;
    let m = project::parse_manifest(&toml)?;
    let uses = access::of_package(files.iter());
    println!("{} {}, from {from}", m.name, m.version);
    if uses.is_empty() {
        println!("reaches nothing outside the program");
    } else {
        print!("can reach\n{}", access::show(&uses, !0, true));
    }
    if !m.deps.is_empty() {
        println!("needs {} (to look at as well)", m.deps.iter().map(|d| format!("{} {}", d.0, d.1)).collect::<Vec<_>>().join(", "));
    }
    Ok(())
}

/// Bring one package into the project. Kept in `~/.firefly/cache/packages` for the next project.
fn bring(root: &Path, name: &str, l: &mut Locked) -> Res<Manifest> {
    let dir = folder(root, name);
    let read = || -> Res<Manifest> {
        let t = std::fs::read_to_string(dir.join("firefly.toml")).map_err(|_| format!("the package '{name}' has no firefly.toml ({})", l_url(&dir)))?;
        project::parse_manifest(&t).map_err(|e| format!("package '{name}': {e}"))
    };
    if !l.sum.is_empty() && std::fs::read_to_string(dir.join(MARK)).is_ok_and(|m| m == l.write()) {
        return read();
    }
    let cached = |sum: &str| home().map(|h| h.join("cache").join("packages").join(format!("{name}-{}", &sum[..24])));
    let mut files = Files::new();
    if !l.sum.is_empty() {
        if let Some(c) = cached(&l.sum) {
            read_files(&c, "", &mut files);
        }
    }
    if files.is_empty() || checksum(&files) != l.sum {
        eprintln!("fetching {name}{}", l.version.as_ref().map_or(String::new(), |v| format!(" {v}")));
        files = fetch(&l.url, &l.commit, &l.dir).map_err(|e| format!("cannot get the package '{name}': {e}"))?;
        let sum = checksum(&files);
        if l.sum.is_empty() {
            l.sum = sum;
        } else if l.sum != sum {
            return Err(format!("the package '{name}' at {} is not what was published: its files do not have the checksum in the list. Nothing was installed", l.url));
        }
        if let Some(c) = cached(&l.sum) {
            let _ = std::fs::create_dir_all(c.parent().unwrap());
            let _ = put(&c, &files, None);
        }
    }
    if SHOW.get().is_some() {
        let mut old = Files::new();
        read_files(&dir, "", &mut old);
        present(name, &l.version.as_ref().map_or(l.commit[..12].to_string(), |v| v.to_string()), &files, &old)?;
    }
    std::fs::create_dir_all(dir.parent().unwrap()).map_err(|e| format!("cannot make the folder '{}': {e}", dir.display()))?;
    put(&dir, &files, Some(&l.write()))?;
    read()
}

fn l_url(d: &Path) -> String {
    d.display().to_string()
}

/// `git:<url>` or `git:<url>#<rev>` (rev = tag, branch or commit).
fn git_spec(spec: &str) -> Option<(&str, Option<&str>)> {
    spec.strip_prefix("git:").map(split_branch)
}

/// Somebody (`by`) needs a version of `name`.
#[derive(Clone, Debug)]
struct Need {
    name: String,
    req: Req,
    by: String,
}

/// Which dependencies may get a newer version than the lock file has.
#[derive(Clone, PartialEq)]
pub enum Update {
    Nothing,
    All,
    Only(String),
    /// like `Only`, and its new key is all right
    Accept(String),
}

impl Update {
    fn covers(&self, name: &str) -> bool {
        match self {
            Update::Nothing => false,
            Update::All => true,
            Update::Only(n) | Update::Accept(n) => n == name,
        }
    }
}

fn too_new(firefly: &str) -> bool {
    let (Some(r), Some(v)) = (Req::parse(&format!(">={firefly}")), Version::parse(env!("CARGO_PKG_VERSION"))) else { return false };
    !firefly.is_empty() && !r.matches(&v)
}

/// Choose a version for every need, the newest that all of them accept. `prefer`: versions to
/// keep if possible.
struct Solver<'a> {
    list: &'a List,
    prefer: &'a Lock,
    seen: HashMap<String, Vec<Entry>>,
    steps: usize,
    /// the first dead end, for the message
    trouble: Option<String>,
}

impl Solver<'_> {
    fn versions(&mut self, name: &str) -> Res<Vec<Entry>> {
        if let Some(v) = self.seen.get(name) {
            return Ok(v.clone());
        }
        let mut v = self.list.versions(name)?;
        if v.is_empty() {
            return Err(self.list.missing(name));
        }
        if let Some(l) = self.prefer.get(name) {
            if let Some(i) = v.iter().position(|e| Some(&e.version) == l.version.as_ref()) {
                let e = v.remove(i);
                v.insert(0, e);
            }
        }
        self.seen.insert(name.to_string(), v.clone());
        Ok(v)
    }

    /// `needs[at..]` are still open. `None`: impossible.
    fn solve(&mut self, needs: &[Need], at: usize, chosen: &BTreeMap<String, Entry>) -> Res<Option<BTreeMap<String, Entry>>> {
        self.steps += 1;
        if self.steps > 50_000 {
            return Err("the dependencies are too entangled to find versions that fit together; asking for more exact versions in firefly.toml helps".into());
        }
        let Some(n) = needs.get(at) else { return Ok(Some(chosen.clone())) };
        let of = |name: &str| needs.iter().filter(|x| x.name == name).map(|x| format!("  {} needs {} {}", x.by, x.name, x.req)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("\n");
        if let Some(e) = chosen.get(&n.name) {
            if n.req.matches(&e.version) {
                return self.solve(needs, at + 1, chosen);
            }
            self.trouble.get_or_insert(format!("no version of '{}' fits everything that needs it:\n{}", n.name, of(&n.name)));
            return Ok(None);
        }
        let all = self.versions(&n.name)?;
        let wanted: Vec<&Need> = needs.iter().filter(|x| x.name == n.name).collect();
        let keep = self.prefer.get(&n.name).and_then(|l| l.version.clone());
        let fits: Vec<&Entry> = all.iter().filter(|e| wanted.iter().all(|w| w.req.matches(&e.version))).collect();
        let usable: Vec<&Entry> = fits.iter().filter(|e| (e.yanked.is_none() || keep.as_ref() == Some(&e.version)) && !too_new(&e.firefly)).copied().collect();
        if usable.is_empty() {
            let have = all.iter().take(8).map(|e| e.version.to_string()).collect::<Vec<_>>().join(", ");
            let msg = if let Some(e) = fits.iter().find(|e| too_new(&e.firefly)) {
                format!("{} {} needs Firefly {} or newer, this is {} (`firefly upgrade` gets the newest)", n.name, e.version, e.firefly, env!("CARGO_PKG_VERSION"))
            } else if let Some(e) = fits.first() {
                format!("{} {} was taken back by its author: {}", n.name, e.version, e.yanked.as_deref().unwrap_or(""))
            } else {
                format!("no version of '{}' fits:\n{}\n  there are: {have}", n.name, of(&n.name))
            };
            self.trouble.get_or_insert(msg);
            return Ok(None);
        }
        for e in usable {
            let mut next = chosen.clone();
            next.insert(n.name.clone(), e.clone());
            let mut needs = needs.to_vec();
            for (d, r) in &e.deps {
                let req = Req::parse(r).ok_or(format!("the package list is damaged: {} {} needs {d} '{r}'", e.name, e.version))?;
                needs.push(Need { name: d.clone(), req, by: format!("{} {}", e.name, e.version) });
            }
            if let Some(done) = self.solve(&needs, at + 1, &next)? {
                return Ok(Some(done));
            }
        }
        Ok(None)
    }
}

/// Everything that is not in the list: folders and repositories, with what they need in turn.
struct Direct {
    /// name -> what it is (its version requirement is then not looked at)
    fixed: BTreeMap<String, String>,
    git: Lock,
    needs: Vec<Need>,
}

fn direct(root: &Path, m: &Manifest, lock: &Lock, old: &HashMap<String, String>, update: &Update) -> Res<Direct> {
    let mut d = Direct { fixed: BTreeMap::new(), git: Lock::new(), needs: vec![] };
    let first: Vec<(String, String)> = m.deps.iter().chain(&m.dev_deps).cloned().collect();
    let mut queue = vec![(root.to_path_buf(), m.name.clone(), first)];
    let mut next = 0;
    while next < queue.len() {
        let (of, by, deps) = queue[next].clone();
        next += 1;
        for (name, spec) in deps {
            if let Some((url, rev)) = git_spec(&spec) {
                if let Some(have) = d.fixed.get(&name) {
                    if *have != spec && !(of != root && !have.starts_with("git:")) {
                        return Err(format!("'{name}' is needed from two places: {have} and {spec} (by {by}). Writing one of them into your own firefly.toml decides it"));
                    }
                    continue;
                }
                let kept = lock.get(&name).filter(|l| l.version.is_none() && l.url == url && !update.covers(&name) && rev.is_none_or(|r| !is_commit(r) || r == l.commit));
                let mut l = match (kept, old.get(&name)) {
                    (Some(l), _) => l.clone(),
                    (None, Some(c)) if !update.covers(&name) => Locked { version: None, url: url.into(), commit: c.clone(), sum: String::new(), dir: String::new(), key: String::new() },
                    _ => Locked { version: None, url: url.into(), commit: find_commit(url, rev).map_err(|e| format!("dependency '{name}': {e}"))?, sum: String::new(), dir: String::new(), key: String::new() },
                };
                let m = bring(root, &name, &mut l)?;
                d.fixed.insert(name.clone(), spec.clone());
                d.git.insert(name.clone(), l);
                queue.push((folder(root, &name), name.clone(), m.deps));
            } else if let Some(req) = Req::parse(&spec) {
                d.needs.push(Need { name, req, by: by.clone() });
            } else {
                if d.fixed.contains_key(&name) {
                    continue;
                }
                let p = of.join(&spec);
                let text = std::fs::read_to_string(p.join("firefly.toml"));
                if !p.is_dir() {
                    return Err(format!("dependency '{name}' of {by}: there is no folder {} (a version looks like `^1.2`)", p.display()));
                }
                d.fixed.insert(name.clone(), spec.clone());
                if let Ok(t) = text {
                    let m = project::parse_manifest(&t).map_err(|e| format!("{}: {e}", p.display()))?;
                    queue.push((p, name.clone(), m.deps));
                }
            }
        }
    }
    let fixed = &d.fixed;
    d.needs.retain(|n| !fixed.contains_key(&n.name));
    Ok(d)
}

/// The lock file already answers every need.
fn from_lock(root: &Path, needs: &[Need], lock: &Lock, fixed: &BTreeMap<String, String>, update: &Update) -> Res<Option<Lock>> {
    let mut out = Lock::new();
    let mut needs = needs.to_vec();
    let mut i = 0;
    while i < needs.len() {
        let n = needs[i].clone();
        i += 1;
        if fixed.contains_key(&n.name) {
            continue;
        }
        let Some(l) = lock.get(&n.name).filter(|l| l.version.as_ref().is_some_and(|v| n.req.matches(v)) && !update.covers(&n.name)) else { return Ok(None) };
        if out.contains_key(&n.name) {
            continue;
        }
        let mut l = l.clone();
        let m = bring(root, &n.name, &mut l)?;
        for (name, spec) in &m.deps {
            let Some(req) = Req::parse(spec) else { continue };
            needs.push(Need { name: name.clone(), req, by: n.name.clone() });
        }
        out.insert(n.name, l);
    }
    Ok(Some(out))
}

/// Choose versions, fetch what is missing and write `firefly.lock`. `locked`: fail instead of
/// changing it. Returns what is installed now.
pub fn install(root: &Path, m: &Manifest, update: &Update, locked: bool) -> Res<Lock> {
    if too_new(&m.firefly) {
        return Err(format!("this project needs Firefly {} or newer, this is {} (`firefly upgrade` gets the newest)", m.firefly, env!("CARGO_PKG_VERSION")));
    }
    let (lock, old) = read_lock(root);
    let d = direct(root, m, &lock, &old, update)?;
    let mut all = match from_lock(root, &d.needs, &lock, &d.fixed, update)? {
        Some(l) => l,
        None if locked => return Err("firefly.lock does not fit firefly.toml; run `firefly install` and commit firefly.lock".into()),
        None => {
            let list = List::open()?;
            let mut prefer = lock.clone();
            prefer.retain(|n, _| !update.covers(n));
            let mut s = Solver { list: &list, prefer: &prefer, seen: HashMap::new(), steps: 0, trouble: None };
            // packages from the list may need one that this project has from elsewhere
            for (name, _) in &d.fixed {
                let v = project_version(root, m, name);
                let e = Entry::bare(name, v);
                s.seen.insert(name.clone(), vec![e]);
            }
            let got = s.solve(&d.needs, 0, &BTreeMap::new())?;
            let chosen = got.ok_or_else(|| s.trouble.take().unwrap_or_default())?;
            let mut out = Lock::new();
            let chosen: Vec<_> = chosen.into_iter().filter(|c| !d.fixed.contains_key(&c.0)).collect();
            let only_signed = only_signed();
            for (name, e) in &chosen {
                trust(e, lock.get(name), &s.versions(name)?, only_signed, *update == Update::Accept(name.clone()))?;
            }
            for (name, e) in chosen {
                let mut l = Locked::of(&e);
                bring(root, &name, &mut l)?;
                out.insert(name, l);
            }
            warn(&list, &out);
            out
        }
    };
    all.extend(d.git);
    if locked && all != lock {
        return Err("firefly.lock does not fit firefly.toml; run `firefly install` and commit firefly.lock".into());
    }
    if !(all.is_empty() && !root.join("firefly.lock").exists()) {
        write_lock(root, &all)?;
    }
    // what is not needed any more
    for e in std::fs::read_dir(root.join(".firefly").join("deps")).into_iter().flatten().flatten() {
        if !all.contains_key(&*e.file_name().to_string_lossy()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    Ok(all)
}

/// The version that a folder or repository says it has.
fn project_version(root: &Path, m: &Manifest, name: &str) -> Version {
    let d = project::reachable(root, m).into_iter().find(|x| x.0 == name).map(|x| x.1);
    let text = d.and_then(|d| std::fs::read_to_string(d.join("firefly.toml")).ok()).unwrap_or_default();
    project::parse_manifest(&text).ok().and_then(|m| Version::parse(&m.version)).unwrap_or(Version { major: 0, minor: 0, patch: 0, pre: vec![] })
}

/// Fetch what the project around `file` needs, unless it is all there. Called before compiling.
pub fn ensure(file: &Path) -> Res<()> {
    let Some((root, m)) = project::find_project(file) else { return Ok(()) };
    if too_new(&m.firefly) {
        return Err(format!("this project needs Firefly {} or newer, this is {} (`firefly upgrade` gets the newest)", m.firefly, env!("CARGO_PKG_VERSION")));
    }
    let (lock, _) = read_lock(&root);
    let ready = |of: &str, deps: &[(String, String)]| -> bool {
        deps.iter().all(|(n, s)| {
            if project::is_path(s) {
                return true;
            }
            let Some(l) = lock.get(n) else { return false };
            let fits = match (git_spec(s), Req::parse(s), &l.version) {
                (Some((url, _)), _, None) => url == l.url,
                (None, Some(r), Some(v)) => r.matches(v),
                // (a package may ask for a version of what the project has from a repository)
                _ => of != m.name,
            };
            fits && std::fs::read_to_string(folder(&root, n).join(MARK)).is_ok_and(|x| x == l.write())
        })
    };
    let mut fine = ready(&m.name, &m.deps) && ready(&m.name, &m.dev_deps);
    for (n, d) in if fine { project::reachable(&root, &m) } else { vec![] } {
        let deps = std::fs::read_to_string(d.join("firefly.toml")).ok().and_then(|t| project::parse_manifest(&t).ok()).map_or(vec![], |m| m.deps);
        // (one that the project has as a folder of its own needs nothing here)
        let own: BTreeSet<String> = m.deps.iter().chain(&m.dev_deps).filter(|x| project::is_path(&x.1)).map(|x| x.0.clone()).collect();
        let deps: Vec<_> = deps.into_iter().filter(|x| !own.contains(&x.0)).collect();
        fine = fine && ready(&n, &deps);
    }
    if fine {
        return Ok(());
    }
    install(&root, &m, &Update::Nothing, false).map(|_| ())
}

// ----------------------------------------------------------------- commands

fn here() -> Res<(PathBuf, Manifest)> {
    let at = project::find_project(Path::new(".")).map(|p| p.0);
    let root = at.or_else(|| Path::new("firefly.toml").is_file().then(|| PathBuf::from("."))).ok_or("not inside a project (no firefly.toml)")?;
    let text = std::fs::read_to_string(root.join("firefly.toml")).map_err(|e| format!("cannot read firefly.toml: {e}"))?;
    Ok((root, project::parse_manifest(&text)?))
}

/// Set (or with `None` remove) a line of a section in firefly.toml, leaving the rest as it is.
fn set_dep(text: &str, section: &str, name: &str, spec: Option<&str>) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let head = format!("[{section}]");
    let clean = |l: &str| project::strip_comment(l).trim().to_string();
    let start = lines.iter().position(|l| clean(l) == head);
    let line = spec.map(|s| format!("{name} = \"{s}\""));
    let Some(start) = start else {
        if let Some(l) = line {
            if lines.last().is_some_and(|l| !l.is_empty()) {
                lines.push(String::new());
            }
            lines.extend([head, l]);
        }
        return lines.join("\n") + "\n";
    };
    let end = (start + 1..lines.len()).find(|&i| clean(&lines[i]).starts_with('[')).unwrap_or(lines.len());
    let at = (start + 1..end).find(|&i| clean(&lines[i]).split_once('=').is_some_and(|(k, _)| k.trim() == name));
    match (at, line) {
        (Some(i), Some(l)) => lines[i] = l,
        (Some(i), None) => {
            lines.remove(i);
        }
        (None, Some(l)) => {
            let last = (start..end).rev().find(|&i| !lines[i].trim().is_empty()).unwrap_or(start);
            lines.insert(last + 1, l);
        }
        (None, None) => {}
    }
    lines.join("\n") + "\n"
}

fn change(root: &Path, f: impl Fn(&str) -> String) -> Res<()> {
    let p = root.join("firefly.toml");
    let before = std::fs::read_to_string(&p).map_err(|e| format!("cannot read '{}': {e}", p.display()))?;
    std::fs::write(&p, f(&before)).map_err(|e| format!("cannot write '{}': {e}", p.display()))?;
    let m = project::parse_manifest(&std::fs::read_to_string(&p).unwrap_or_default());
    m.and_then(|m| install(root, &m, &Update::Nothing, false)).map(|_| ()).inspect_err(|_| {
        let _ = std::fs::write(&p, &before);
    })
}

/// `firefly add NAME[@VERSION]`, `add NAME PATH`, `add NAME git:URL[#REV]`; `--dev`.
pub fn add(args: &[String]) -> Res<()> {
    let dev = args.iter().any(|a| a == "--dev");
    SHOW.set(Some(if args.iter().any(|a| a == "--yes") { Ask::No } else { Ask::Yes }));
    let args: Vec<&String> = args.iter().filter(|a| *a != "--dev" && *a != "--yes").collect();
    let section = if dev { "dev-dependencies" } else { "dependencies" };
    let (root, _) = here()?;
    let (name, spec) = match args[..] {
        [one] => {
            let (name, req) = one.split_once('@').map_or((one.as_str(), None), |(n, r)| (n, Some(r)));
            let list = List::open()?;
            let all = list.versions(name)?;
            if all.is_empty() {
                return Err(list.missing(name));
            }
            let spec = match req {
                Some(r) => Req::parse(r).ok_or(format!("'{r}' is not a version (examples: 1.2, ^1.2.3, ~1.4, =2.0.1)"))?.to_string(),
                None => {
                    let ok: Vec<&Entry> = all.iter().filter(|e| e.yanked.is_none() && !too_new(&e.firefly)).collect();
                    let e = ok.iter().find(|e| e.version.pre.is_empty()).or(ok.first()).ok_or(format!("no version of '{name}' works with this Firefly ({}); `firefly upgrade` gets the newest", env!("CARGO_PKG_VERSION")))?;
                    // before 1.0, and for versions like 2.0.0-beta, the whole number matters
                    if e.version.major == 0 || !e.version.pre.is_empty() { format!("^{}", e.version) } else { format!("^{}.{}", e.version.major, e.version.minor) }
                }
            };
            (name.to_string(), spec)
        }
        [name, spec] => {
            let there = Path::new(".").join(spec);
            let spec = if spec.starts_with("git:") || Req::parse(spec).is_some() {
                spec.to_string()
            } else if there.is_dir() {
                // relative to the project, wherever this was typed
                match std::env::current_dir().ok().filter(|d| crate::driver::canonical(d).ok() == crate::driver::canonical(&root).ok()) {
                    Some(_) => spec.to_string(),
                    None => crate::driver::display_path(&crate::driver::canonical(&there).unwrap_or(there)),
                }
            } else {
                return Err(format!("there is no folder '{spec}' (a repository is written `git:URL`, a version `^1.2`)"));
            };
            (name.to_string(), spec.replace('\\', "/"))
        }
        _ => return Err("usage: firefly add NAME[@VERSION] | NAME PATH | NAME git:URL[#TAG]   [--dev] [--yes]".into()),
    };
    let good = name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !good {
        return Err(format!("'{name}' can't be used in an `import`: letters, digits and `_`, starting with a letter"));
    }
    change(&root, |t| set_dep(t, section, &name, Some(&spec)))?;
    println!("added {name} {spec}; use it with `import {name}`");
    Ok(())
}

pub fn remove(name: &str) -> Res<()> {
    let (root, m) = here()?;
    if !m.deps.iter().chain(&m.dev_deps).any(|d| d.0 == name) {
        return Err(format!("this project has no dependency '{name}'"));
    }
    change(&root, |t| set_dep(&set_dep(t, "dependencies", name, None), "dev-dependencies", name, None))?;
    println!("removed {name}");
    Ok(())
}

pub fn install_command(args: &[String], update: bool) -> Res<()> {
    let (root, m) = here()?;
    let locked = args.iter().any(|a| a == "--locked");
    let names: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let accept = args.iter().any(|a| a == "--accept-key");
    if accept && !(update && names.len() == 1) {
        return Err("a new key is accepted for one package at a time: firefly update NAME --accept-key".into());
    }
    let what = match (update, names.first()) {
        (false, None) => Update::Nothing,
        (false, Some(n)) => return Err(format!("`firefly install` installs what firefly.toml says; to add a package, write `firefly add {n}`")),
        (true, None) => Update::All,
        (true, Some(n)) if accept => Update::Accept(n.to_string()),
        (true, Some(n)) => Update::Only(n.to_string()),
    };
    let (before, _) = read_lock(&root);
    if let Update::Only(n) | Update::Accept(n) = &what {
        if !before.contains_key(n) && !m.deps.iter().chain(&m.dev_deps).any(|d| d.0 == *n) {
            return Err(format!("this project does not use '{n}'"));
        }
    }
    if update {
        SHOW.set(Some(if args.iter().any(|a| a == "--yes") { Ask::No } else { Ask::Yes }));
    }
    let after = install(&root, &m, &what, locked && !update)?;
    let show = |l: &Locked| l.version.as_ref().map_or(l.commit[..12].to_string(), |v| v.to_string());
    for (n, l) in &after {
        match before.get(n) {
            Some(b) if b == l => {}
            Some(b) => println!("  {n} {} (was {}){}", show(l), show(b), if b.key.is_empty() || b.key == l.key { "" } else { ", with a new key of its author" }),
            None => println!("  {n} {}", show(l)),
        }
    }
    for n in before.keys().filter(|n| !after.contains_key(*n)) {
        println!("  {n} is no longer used");
    }
    let folders = m.deps.iter().chain(&m.dev_deps).filter(|d| project::is_path(&d.1)).count();
    let n = after.len() + folders;
    println!("{n} package{} ready", if n == 1 { "" } else { "s" });
    Ok(())
}

/// Newer versions than the ones in use.
pub fn outdated() -> Res<()> {
    let (root, m) = here()?;
    install(&root, &m, &Update::Nothing, false)?;
    let (lock, _) = read_lock(&root);
    let list = List::open()?;
    let mut n = 0;
    for (name, l) in &lock {
        let Some(have) = &l.version else { continue };
        let all: Vec<Entry> = list.versions(name)?.into_iter().filter(|e| e.yanked.is_none() && e.version.pre.is_empty()).collect();
        let Some(newest) = all.first().filter(|e| e.version > *have) else { continue };
        let own = m.deps.iter().chain(&m.dev_deps).find(|d| d.0 == *name).and_then(|d| Req::parse(&d.1));
        let fits = all.iter().find(|e| own.as_ref().is_none_or(|r| r.matches(&e.version))).filter(|e| e.version > *have);
        n += 1;
        println!("{name} {have}: {} is out{}", newest.version, match (fits, own) {
            (_, None) => " (other packages of this project need it and decide which version)".to_string(),
            (Some(f), Some(_)) if f.version == newest.version => " (`firefly update` gets it)".to_string(),
            (Some(f), Some(r)) => format!(", {} fits \"{r}\" in firefly.toml (`firefly update` gets that one)", f.version),
            (_, Some(r)) => format!(", but firefly.toml asks for \"{r}\""),
        });
    }
    if n == 0 {
        println!("everything is up to date");
    }
    Ok(())
}

/// What needs what.
pub fn show_tree() -> Res<()> {
    let (root, m) = here()?;
    let lock = install(&root, &m, &Update::Nothing, false)?;
    let dirs: HashMap<String, PathBuf> = project::reachable(&root, &m).into_iter().collect();
    println!("{} {}", m.name, m.version);
    struct Show<'a> {
        lock: &'a Lock,
        dirs: &'a HashMap<String, PathBuf>,
        seen: BTreeSet<String>,
    }
    impl Show<'_> {
        fn deps(&mut self, deps: &[(String, String)], before: &str, note: &str) {
            for (i, (n, spec)) in deps.iter().enumerate() {
                let last = i + 1 == deps.len();
                let what = match self.lock.get(n) {
                    Some(l) => l.version.as_ref().map_or(format!("{} @ {}", l.url, &l.commit[..12]), |v| v.to_string()),
                    None => spec.clone(),
                };
                let again = !self.seen.insert(n.clone());
                let text = self.dirs.get(n).and_then(|d| std::fs::read_to_string(d.join("firefly.toml")).ok()).unwrap_or_default();
                let next = project::parse_manifest(&text).map_or(vec![], |m| m.deps);
                println!("{before}{} {n} {what}{note}{}", if last { "└─" } else { "├─" }, if again && !next.is_empty() { " (see above)" } else { "" });
                if !again {
                    self.deps(&next, &format!("{before}{}", if last { "   " } else { "│  " }), "");
                }
            }
        }
    }
    let mut s = Show { lock: &lock, dirs: &dirs, seen: BTreeSet::new() };
    s.deps(&m.deps, "", "");
    s.deps(&m.dev_deps, "", " (for tests)");
    Ok(())
}

pub fn search(term: &str) -> Res<()> {
    let list = List::open()?;
    let t = term.to_lowercase();
    let mut found = 0;
    for n in list.names() {
        let Some(e) = list.versions(&n)?.into_iter().find(|e| e.yanked.is_none()) else { continue };
        if n.contains(&t) || e.description.to_lowercase().contains(&t) {
            println!("{n:20} {:10} {}\n{:31} {}", e.version.to_string(), e.description, "", e.url);
            found += 1;
        }
    }
    if found == 0 {
        println!("no package has '{term}' in its name or description");
    }
    Ok(())
}

// ----------------------------------------------------------------- known holes, bill of materials

/// The advisories about what is in `lock`.
fn holes<'a>(all: &'a [Advisory], lock: &Lock) -> Vec<(&'a Advisory, Version)> {
    let mut v = Vec::new();
    for a in all {
        if let Some(ver) = lock.get(&a.package).and_then(|l| l.version.clone()) {
            // (a pre-release of an affected version is affected, too)
            let plain = Version { pre: vec![], ..ver.clone() };
            if a.affected.iter().any(|r| r.matches(&ver) || r.matches(&plain)) {
                v.push((a, ver));
            }
        }
    }
    v
}

fn describe(a: &Advisory, v: &Version) -> String {
    let fix = if a.fixed.is_empty() { "there is no fixed version yet".to_string() } else { format!("fixed in {}", a.fixed) };
    format!("{} {v}: {}{} ({}; {fix})\n  {}", a.package, a.title, if a.severity.is_empty() { String::new() } else { format!(" [{}]", a.severity) }, a.id, a.url)
}

fn warn(list: &List, lock: &Lock) {
    let all = list.advisories();
    for (a, v) in holes(&all, lock) {
        eprintln!("warning: known security hole in {}", describe(a, &v));
    }
}

/// `firefly audit`: true if nothing the project uses has a known hole.
pub fn audit() -> Res<bool> {
    let (root, m) = here()?;
    let lock = install(&root, &m, &Update::Nothing, false)?;
    let list = List::open()?;
    let all = list.advisories();
    let found = holes(&all, &lock);
    for (a, v) in &found {
        println!("{}", describe(a, v));
    }
    let n = lock.values().filter(|l| l.version.is_some()).count();
    let other = lock.len() - n;
    println!("{n} package{} checked, {} known security hole{}", if n == 1 { "" } else { "s" }, found.len(), if found.len() == 1 { "" } else { "s" });
    if other > 0 {
        println!("not checked: {other} from git repositories, which are not in the list");
    }
    for (name, l) in &lock {
        if let Some(e) = l.version.as_ref().and_then(|v| list.versions(name).ok()?.into_iter().find(|e| e.version == *v)).filter(|e| e.yanked.is_some()) {
            println!("note: {name} {} was taken back by its author: {}", e.version, e.yanked.unwrap_or_default());
        }
    }
    Ok(found.is_empty())
}

/// The Rust libraries inside Firefly's runtime: (name, version), from its lock file.
fn runtime_parts() -> Vec<(String, String)> {
    let mut v = Vec::new();
    for p in include_str!("../rt/Cargo.lock").split("[[package]]").skip(1) {
        let get = |k: &str| p.lines().find_map(|l| l.strip_prefix(k)?.trim().strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string());
        if let (Some(n), Some(ver), Some(_)) = (get("name"), get("version"), get("source")) {
            v.push((n, ver));
        }
    }
    v
}

/// `firefly sbom`: what a program is made of, as CycloneDX JSON.
pub fn sbom(args: &[String]) -> Res<()> {
    let (root, m) = here()?;
    let lock = install(&root, &m, &Update::Nothing, false)?;
    let s = |t: &str| J::Str(t.to_string());
    let id = |n: &str, v: &str| format!("pkg:generic/{n}@{v}");
    let mut parts = Vec::new();
    let mut depends: Vec<(String, Vec<String>)> = Vec::new();
    let dirs = project::reachable(&root, &m);
    let mut ids: HashMap<String, String> = HashMap::new();
    let manifest = |d: &Path| std::fs::read_to_string(d.join("firefly.toml")).ok().and_then(|t| project::parse_manifest(&t).ok()).unwrap_or_default();
    for (n, d) in &dirs {
        let pm = manifest(d);
        let v = lock.get(n).map_or(pm.version.clone(), |l| l.version.as_ref().map_or(l.commit.clone(), |v| v.to_string()));
        ids.insert(n.clone(), id(n, &v));
        let mut c = vec![("type", s("library")), ("bom-ref", s(&id(n, &v))), ("name", s(n)), ("version", s(&v)), ("purl", s(&id(n, &v)))];
        if !pm.description.is_empty() {
            c.push(("description", s(&pm.description)));
        }
        if !pm.license.is_empty() {
            c.push(("licenses", J::Arr(vec![json::obj(vec![("expression", s(&pm.license))])])));
        }
        if let Some(l) = lock.get(n) {
            c.push(("externalReferences", J::Arr(vec![json::obj(vec![("type", s("vcs")), ("url", s(&l.url)), ("comment", s(&format!("commit {}, sha256 of all files {}", l.commit, l.sum)))])])));
        }
        parts.push(json::obj(c));
    }
    let of = |deps: &[(String, String)]| deps.iter().filter_map(|d| ids.get(&d.0).cloned()).collect::<Vec<_>>();
    for (n, d) in &dirs {
        depends.push((ids[n].clone(), of(&manifest(d).deps)));
    }
    let own = id(&m.name, &m.version);
    let runtime = id("firefly", env!("CARGO_PKG_VERSION"));
    let mut mine = of(&m.deps);
    mine.push(runtime.clone());
    depends.insert(0, (own.clone(), mine));
    parts.push(json::obj(vec![("type", s("framework")), ("bom-ref", s(&runtime)), ("name", s("firefly")), ("version", s(env!("CARGO_PKG_VERSION"))), ("purl", s(&runtime))]));
    let mut inside = Vec::new();
    for (n, v) in runtime_parts() {
        let p = format!("pkg:cargo/{n}@{v}");
        inside.push(p.clone());
        parts.push(json::obj(vec![("type", s("library")), ("bom-ref", s(&p)), ("name", s(&n)), ("version", s(&v)), ("purl", s(&p)), ("scope", s("optional"))]));
    }
    depends.push((runtime, inside));
    let tool = json::obj(vec![("type", s("application")), ("name", s("firefly")), ("version", s(env!("CARGO_PKG_VERSION")))]);
    let meta = json::obj(vec![
        ("tools", json::obj(vec![("components", J::Arr(vec![tool]))])),
        ("component", json::obj(vec![("type", s("application")), ("bom-ref", s(&own)), ("name", s(&m.name)), ("version", s(&m.version))])),
    ]);
    let depends = depends.into_iter().map(|(r, d)| json::obj(vec![("ref", s(&r)), ("dependsOn", J::Arr(d.iter().map(|x| s(x)).collect()))])).collect();
    let bom = json::obj(vec![("bomFormat", s("CycloneDX")), ("specVersion", s("1.5")), ("version", json::n(1.0)), ("metadata", meta), ("components", J::Arr(parts)), ("dependencies", J::Arr(depends))]);
    match args {
        [] => println!("{}", bom.dump()),
        [o, f] if o == "-o" => std::fs::write(f, bom.dump() + "\n").map_err(|e| format!("cannot write '{f}': {e}"))?,
        _ => return Err("usage: firefly sbom [-o FILE]".into()),
    }
    Ok(())
}

// ----------------------------------------------------------------- publishing

pub const PUBLISH_HELP: &str = "\
firefly publish [--dry-run] [--push] [--no-test]
firefly publish --yank VERSION REASON [--push]
  Checks this package, signs its version with your key and announces it in the package list. The
  files stay in your own git repository; the list only says where they are. Prints a link that opens
  the finished entry on GitHub, to be proposed there with one click.
  The first time it makes your key (`firefly key` shows it). Keep a copy of that file in a safe place.

  --dry-run   only check
  --push      write to the list directly (for a list of your own, or its maintainers)
  --no-test   do not run the tests first
  --yank      take a version back: it stays there for those who use it, but is not chosen any more
  --lost-key  publish with another key than before, because you lost the old one; everybody who uses
              the package is asked whether that is right
";

pub const KEY_HELP: &str = "\
firefly key          show the public key that you publish packages with, and where its file is
firefly key new      replace it, for example because somebody else may have seen the file. The old key
                     signs the new one, so projects that use your packages accept it by themselves
";

/// `firefly key [new]`
pub fn key(args: &[String]) -> Res<()> {
    let have = Mine::load()?;
    let me = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => have.ok_or("you have no key yet; the first `firefly publish` makes one (`firefly key new` does, too)")?,
        ["new"] => Mine::renew(have)?,
        ["--help" | "-h"] => {
            print!("{KEY_HELP}");
            return Ok(());
        }
        _ => return Err(format!("usage:\n{KEY_HELP}")),
    };
    println!("{}\nThe secret half is in {}. Keep a copy of that file in a safe place, and give it to nobody.", me.public(), me.at.display());
    Ok(())
}

/// Before `e` joins the list: is it by the author of the versions that are there?
fn same_author(e: &Entry, others: &[Entry]) -> Res<()> {
    match others.iter().find(|o| !o.key.is_empty() && o.version != e.version && !(e.follows(&o.key) || e.yanked.is_some() && o.follows(&e.key))) {
        Some(o) => Err(format!("{} {} was signed with another key ({})", o.name, o.version, o.key)),
        None => Ok(()),
    }
}

/// Something that can be imported under the package's name.
fn has_entry(files: &Files, name: &str) -> bool {
    ["src/lib.ffx".to_string(), format!("src/{name}.ffx"), "lib.ffx".into(), format!("{name}.ffx")].iter().any(|f| files.contains_key(f))
}

/// What every published version has to fulfil; `files` are those of its commit.
fn check_entry(e: &Entry, files: &Files) -> Res<()> {
    let toml = files.get("firefly.toml").ok_or("the commit has no firefly.toml")?;
    let m = project::parse_manifest(&String::from_utf8_lossy(toml))?;
    for (what, a, b) in [("name", &m.name, &e.name), ("version", &m.version, &e.version.to_string()), ("license", &m.license, &e.license), ("description", &m.description, &e.description), ("firefly", &m.firefly, &e.firefly)] {
        if a != b {
            return Err(format!("the {what} in firefly.toml of that commit is '{a}', not '{b}'"));
        }
    }
    let sorted = |d: &[(String, String)]| d.iter().cloned().collect::<BTreeMap<_, _>>();
    if sorted(&m.deps) != sorted(&e.deps) {
        return Err("the dependencies in firefly.toml of that commit are others".into());
    }
    if e.description.is_empty() || e.license.is_empty() {
        return Err("a published package needs `description = \"...\"` and `license = \"...\"` (like \"MIT\") under [package] in firefly.toml".into());
    }
    if e.description.chars().count() > 200 || e.description.chars().any(char::is_control) {
        return Err("the description should be one line of at most 200 characters".into());
    }
    if let Some((n, s)) = e.deps.iter().find(|d| Req::parse(&d.1).is_none()) {
        return Err(format!("a published package can only need other published packages, by version: '{n}' is '{s}'"));
    }
    if !e.firefly.is_empty() && Req::parse(&format!(">={}", e.firefly)).is_none() {
        return Err(format!("`firefly = \"{}\"` should be the oldest version it works with, like \"1.0\"", e.firefly));
    }
    if !has_entry(files, &e.name) {
        return Err(format!("nobody could `import {}`: it needs a src/lib.ffx or src/{}.ffx", e.name, e.name));
    }
    let size: usize = files.values().map(|f| f.len()).sum();
    if size > 50_000_000 {
        return Err(format!("it has {} MB of files; 50 MB is the limit", size / 1_000_000));
    }
    Ok(())
}

/// `git@github.com:me/x.git` as `https://github.com/me/x`.
fn public_url(u: &str) -> String {
    let u = u.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    if let Some((host, path)) = u.strip_prefix("git@").and_then(|r| r.split_once(':')) {
        return format!("https://{host}/{path}");
    }
    match u.strip_prefix("ssh://git@") {
        Some(r) => format!("https://{r}"),
        None => u.to_string(),
    }
}

fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn publish(args: &[String]) -> Res<()> {
    if let Some(i) = args.iter().position(|a| a == "--yank") {
        let mut rest = args.to_vec();
        rest.remove(i);
        let push = rest.iter().position(|a| a == "--push").map(|i| rest.remove(i)).is_some();
        let [version, reason] = &rest[..] else { return Err(format!("usage: firefly publish --yank VERSION \"REASON\"\n{PUBLISH_HELP}")) };
        return yank(version, reason, push);
    }
    let mut on = [false; 4];
    for a in args {
        match a.as_str() {
            "--dry-run" => on[0] = true,
            "--push" => on[1] = true,
            "--no-test" => on[2] = true,
            "--lost-key" => on[3] = true,
            _ => return Err(format!("unknown option {a}\n{PUBLISH_HELP}")),
        }
    }
    let [dry, push, no_test, lost] = on;
    let (root, m) = here()?;
    valid_name(&m.name)?;
    let version = Version::parse(&m.version).ok_or(format!("`version = \"{}\"` in firefly.toml should have three numbers, like 1.2.0", m.version))?;
    if git(Some(&root), &["rev-parse", "HEAD"]).is_err() {
        return Err("a package is published from a git repository, and this folder has no commit yet".into());
    }
    let dirty = git_text(Some(&root), &["status", "--porcelain", "--", "."])?;
    if !dirty.is_empty() {
        return Err(format!("these files are not committed yet:\n{dirty}"));
    }
    let commit = git_text(Some(&root), &["rev-parse", "HEAD"])?;
    let dir = git_text(Some(&root), &["rev-parse", "--show-prefix"])?.trim_end_matches('/').to_string();
    let url = if m.repository.is_empty() {
        git_text(Some(&root), &["remote", "get-url", "origin"]).map_err(|_| "where can others get this package? Add a git remote named origin, or `repository = \"https://...\"` under [package]".to_string())?
    } else {
        m.repository.clone()
    };
    let url = public_url(&url);
    let files = tree(&root, &commit, &dir)?;
    let mut e = Entry { url, commit, dir, sum: checksum(&files), description: m.description.clone(), license: m.license.clone(), firefly: m.firefly.clone(), deps: m.deps.clone(), ..Entry::bare(&m.name, version) };
    check_entry(&e, &files)?;
    let whole = list_url();
    let own_list = std::env::var_os("FIREFLY_REGISTRY").is_some();
    if !e.url.starts_with("https://") && !own_list {
        return Err(format!("others can't get it from {}: the repository needs an https address", e.url));
    }
    let list = List::open()?;
    let others = list.versions(&e.name)?;
    if others.iter().any(|o| o.version == e.version) {
        return Err(format!("{} {} is already published, and a published version never changes; raise `version` in firefly.toml", e.name, e.version));
    }
    // (a dry run makes no key)
    let mut me = Mine::load()?;
    let first = me.is_none() && !dry;
    if first {
        if let Some(o) = others.iter().find(|o| !o.key.is_empty()).filter(|_| !lost) {
            return Err(format!("{} {} is signed with the key {}, and there is no key here. {}", o.name, o.version, o.key, no_key(&e.name)?));
        }
    }
    if let Some(k) = &me {
        e.sign(k);
        if let Err(x) = same_author(&e, &others) {
            if !lost {
                return Err(format!("{x}, and yours is {}. {}", e.key, no_key(&e.name)?));
            }
            eprintln!("warning: {x}. Everybody who uses '{}' will be asked whether the new key is right, and the list's maintainers decide whether they take it", e.name);
        }
    }
    if let Some(o) = others.first().filter(|o| o.url != e.url) {
        eprintln!("warning: '{}' was published from {} before. If that is not yours, choose another name", e.name, o.url);
    }
    // what everyone will get is what is here
    eprintln!("checking {} at {}", &e.commit[..12], e.url);
    let there = fetch(&e.url, &e.commit, &e.dir).map_err(|x| format!("{x}\nIs this commit pushed, and is the repository public?"))?;
    if checksum(&there) != e.sum {
        return Err("the files there are not the same as here".into());
    }
    if !no_test {
        eprintln!("running the tests");
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let ok = Command::new(me).arg("test").current_dir(&root).stdin(Stdio::null()).stdout(Stdio::inherit()).status().map_err(|e| e.to_string())?;
        if !ok.success() {
            return Err("the tests fail; nothing was published".into());
        }
    }
    if first {
        let k = Mine::renew(None)?;
        eprintln!("made your key for publishing: {}\n  Keep a copy of it in a safe place. New versions of this package are only accepted with it.", k.at.display());
        e.sign(&k);
        me = Some(k);
    }
    drop(me);
    let path = format!("packages/{}/{}.json", e.name, e.version);
    if dry {
        println!("{} {} is ready to be published. Its entry, {path}:\n{}", e.name, e.version, e.write());
        return Ok(());
    }
    if push {
        push_entry(&whole, &path, &e, &format!("{} {}", e.name, e.version))?;
        println!("published {} {}; `firefly add {}` gets it", e.name, e.version, e.name);
        return Ok(());
    }
    let (web, branch) = on_github(&whole, &path, &e)?;
    println!("{} {} is ready. This link opens its entry on GitHub; choose \"Propose new file\" there (\"Commit changes\" if the list is your own):\n\n{web}/new/{branch}?filename={}&value={}\n", e.name, e.version, percent(&path), percent(&e.write()));
    println!("It is checked automatically, and `firefly add {}` finds it once it is accepted.", e.name);
    Ok(())
}

/// What to do when the key of a package is not here.
fn no_key(name: &str) -> Res<String> {
    let at = Mine::place()?;
    Ok(format!("If '{name}' is yours, put your copy of the key at {}; if you lost it, see `firefly publish --help`. If it is not yours, choose another name", at.display()))
}

fn push_entry(list: &str, path: &str, e: &Entry, what: &str) -> Res<()> {
    let (list_repo, branch) = split_branch(list);
    let t = Temp::new("list")?;
    let to = t.0.join("list");
    let to_text = to.display().to_string();
    let mut clone = vec!["clone", "-q"];
    if let Some(b) = branch {
        clone.extend(["--branch", b]);
    }
    clone.extend(["--", list_repo, &to_text]);
    git(None, &clone)?;
    std::fs::create_dir_all(to.join(path).parent().unwrap()).and_then(|_| std::fs::write(to.join(path), e.write())).map_err(|x| x.to_string())?;
    git(Some(&to), &["add", "--", path])?;
    git(Some(&to), &["commit", "-q", "-m", what])?;
    git(Some(&to), &["push", "-q", "origin", "HEAD"])?;
    Ok(())
}

/// The list's address on GitHub and its branch, for a proposal.
fn on_github<'a>(list: &'a str, path: &str, e: &Entry) -> Res<(String, &'a str)> {
    let (list_repo, branch) = split_branch(list);
    let web = public_url(list_repo);
    if !web.starts_with("https://github.com/") {
        return Err(format!("this list is not on GitHub; publish with --push, or write {path} in {list_repo} yourself:\n{}", e.write()));
    }
    Ok((web, branch.unwrap_or("main")))
}

/// `firefly publish --yank VERSION REASON`
fn yank(version: &str, reason: &str, push: bool) -> Res<()> {
    let (_, m) = here()?;
    let v = Version::parse(version).ok_or(format!("'{version}' is not a version like 1.2.0"))?;
    if reason.trim().is_empty() || reason.chars().count() > 200 || reason.chars().any(char::is_control) {
        return Err("say in one line of at most 200 characters why the version is taken back".into());
    }
    let mut e = List::open()?.versions(&m.name)?.into_iter().find(|e| e.version == v).ok_or(format!("{} {v} was never published", m.name))?;
    if let Some(why) = &e.yanked {
        return Err(format!("{} {v} was already taken back: {why}", m.name));
    }
    e.yanked = Some(reason.to_string());
    if e.check()? {
        let me = Mine::load()?.filter(|me| me.public() == e.key || me.earlier().iter().any(|k| k.0 == e.key));
        let me = me.ok_or(format!("{} {v} is signed with the key {}, which is not here. {}", e.name, e.key, no_key(&e.name)?))?;
        e.yank_signature = me.sign_as(&e.key, &e.yank_text()).unwrap_or_default();
    }
    let path = format!("packages/{}/{v}.json", e.name);
    let whole = list_url();
    if push {
        push_entry(&whole, &path, &e, &format!("{} {v} taken back", e.name))?;
        println!("took back {} {v}: projects that use it keep it, and nobody else gets it", e.name);
        return Ok(());
    }
    let (web, branch) = on_github(&whole, &path, &e)?;
    println!("Open {web}/edit/{branch}/{path}, replace the whole text there by this one, and choose \"Propose changes\":\n\n{}", e.write());
    Ok(())
}

/// `firefly check-list DIR FILES...`: what the package list's own automatic check runs for the
/// files that a proposal adds. The entries are read as data; no code of the package is run.
pub fn check_list(args: &[String]) -> Res<()> {
    let (dir, files) = args.split_first().ok_or("usage: firefly check-list DIR FILES...")?;
    let list = List { dir: dir.into() };
    let mut bad = 0;
    for f in files {
        let one = || -> Res<()> {
            let text = std::fs::read_to_string(list.dir.join(f)).map_err(|e| format!("cannot read it: {e}"))?;
            if f.starts_with("advisories/") {
                let j = json::parse(&text)?;
                for k in ["id", "package", "title", "url"] {
                    j.get(k).str().filter(|s| !s.is_empty()).ok_or(format!("`{k}` is missing"))?;
                }
                let J::Arr(a) = j.get("affected") else { return Err("`affected` should be a list of versions like [\"<1.2.3\"]".into()) };
                if a.is_empty() || a.iter().any(|x| x.str().is_none_or(|x| Req::parse(x).is_none())) {
                    return Err("`affected` should be a list of versions like [\"<1.2.3\"]".into());
                }
                return Ok(());
            }
            let e = Entry::read(&text)?;
            if *f != format!("packages/{}/{}.json", e.name, e.version) {
                return Err(format!("it should be packages/{}/{}.json", e.name, e.version));
            }
            if !e.url.starts_with("https://") && std::env::var_os("FIREFLY_REGISTRY").is_none() {
                return Err("the repository needs an https address".into());
            }
            if let Some(o) = list.versions(&e.name)?.iter().find(|o| o.url != e.url) {
                return Err(format!("'{}' belongs to {}", e.name, o.url));
            }
            if !e.check()? && only_signed() {
                return Err("it is not signed; `firefly publish` of Firefly 1.3 or newer signs it".into());
            }
            same_author(&e, &list.versions(&e.name)?)?;
            if e.yanked.is_some() && !e.key.is_empty() && !signing::verify(&e.key, &e.yank_text(), &e.yank_signature) {
                return Err("only its author can take it back: the signature for that is missing or wrong".into());
            }
            let files = fetch(&e.url, &e.commit, &e.dir)?;
            if checksum(&files) != e.sum {
                return Err("the files at that commit have another checksum".into());
            }
            check_entry(&e, &files)
        };
        match one() {
            Ok(()) => println!("ok    {f}"),
            Err(e) => {
                bad += 1;
                println!("FAIL  {f}: {e}");
            }
        }
    }
    if bad > 0 { Err(format!("{bad} of {} files can't be accepted", files.len())) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_the_manifest() {
        let t = "[package]\nname = \"a\"\n\n[dependencies]\n# mine\nx = \"^1\"  # why\n\n[web]\nport = 1\n";
        let added = set_dep(t, "dependencies", "y", Some("^2.0"));
        assert_eq!(added, "[package]\nname = \"a\"\n\n[dependencies]\n# mine\nx = \"^1\"  # why\ny = \"^2.0\"\n\n[web]\nport = 1\n");
        assert_eq!(set_dep(&added, "dependencies", "y", None), t);
        assert!(set_dep(t, "dependencies", "x", Some("../x")).contains("\nx = \"../x\"\n"));
        assert!(set_dep(t, "dev-dependencies", "z", Some("*")).ends_with("port = 1\n\n[dev-dependencies]\nz = \"*\"\n"));
    }

    #[test]
    fn urls() {
        assert_eq!(public_url("git@github.com:me/x.git"), "https://github.com/me/x");
        assert_eq!(public_url("ssh://git@codeberg.org/me/x"), "https://codeberg.org/me/x");
        assert_eq!(public_url("https://github.com/me/x.git/"), "https://github.com/me/x");
        assert!(check_url("--upload-pack=x").is_err() && check_url("ext::sh -c x").is_err());
    }

    #[test]
    fn lock_lines() {
        let sum = "ab".repeat(32);
        let l = format!("1.2.0 https://x.org/a 0123456789012345678901234567890123456789 sha256:{sum} sub/dir");
        assert_eq!(Locked::read(&l).unwrap().write(), l);
        // a damaged or hostile line is refused, not used
        assert!(Locked::read(&l.replace(&sum, "../../x")).is_none());
        assert!(Locked::read(&l.replace("https://x.org/a", "--upload-pack=x")).is_none());
        assert!(Locked::read("0123456789012345678901234567890123456789").is_none());
    }
}
