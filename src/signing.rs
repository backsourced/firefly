//! Who made this? Signatures of Firefly's own downloads and of packages.
//!
//! A release holds `release.txt`, with the version and the checksum of every file, and its signature
//! `release.txt.minisig`. The secret key is not among the files, so whoever can only exchange those
//! can't make a release that `firefly upgrade` accepts (SECURITY.md says who holds the key). The format is minisign's, so that
//! everyone can check a download without Firefly (docs/security.md says how).
//!
//! Each author of packages has a key of their own, see `packages.rs`.

use firefly_rt::sign;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const RELEASE_KEYS: &str = include_str!("release-keys.txt");
const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(b: &[u8]) -> String {
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { DIGITS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// `None` unless it is exactly what `base64` writes.
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut n, mut bits) = (0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        n = n << 6 | DIGITS.iter().position(|d| *d == c)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
            n &= (1 << bits) - 1;
        }
    }
    (base64(&out) == s).then_some(out)
}

// ------------------------------------------------------------------ releases

/// A public key as minisign writes it: `Ed`, the key's number, the key.
struct Key([u8; 8], Vec<u8>);

fn key(line: &str) -> Option<Key> {
    let b = unbase64(line.trim()).filter(|b| b.len() == 42 && b.starts_with(b"Ed"))?;
    Some(Key(b[2..10].try_into().ok()?, b[10..].to_vec()))
}

fn keys(text: &str) -> Vec<Key> {
    text.lines().filter_map(key).collect()
}

/// The keys that this Firefly trusts. With a releases page of one's own (`FIREFLY_UPGRADE_URL`),
/// `FIREFLY_UPGRADE_KEY` is its key.
fn trusted() -> Vec<Key> {
    let mut k = keys(RELEASE_KEYS);
    if std::env::var_os("FIREFLY_UPGRADE_URL").is_some() {
        k.extend(std::env::var("FIREFLY_UPGRADE_KEY").ok().as_deref().and_then(key));
    }
    k
}

/// Is `signature` (the text of a `.minisig` file) by one of `keys`, for `text`?
fn signed_by(keys: &[Key], text: &[u8], signature: &str) -> Result<(), String> {
    let mut lines = signature.lines();
    let (first, second) = (lines.next().unwrap_or(""), lines.next().unwrap_or(""));
    let sig = unbase64(second.trim()).filter(|b| b.len() == 74 && first.starts_with("untrusted comment:")).ok_or("its signature is damaged")?;
    if &sig[..2] != b"Ed" {
        return Err("its signature is of a kind that Firefly does not know".into());
    }
    let key = keys.iter().find(|k| k.0 == sig[2..10]).ok_or("it is signed with a key that is not Firefly's")?;
    if !sign::verify(&key.1, text, &sig[10..]) {
        return Err("its signature does not fit: it was changed after it was signed".into());
    }
    Ok(())
}

/// What a signed `release.txt` says.
#[derive(Debug)]
pub struct Release {
    pub version: String,
    /// name -> SHA-256
    files: BTreeMap<String, String>,
}

impl Release {
    fn read(text: &str) -> Option<Release> {
        let mut lines = text.lines();
        let version = lines.next()?.strip_prefix("firefly ")?.to_string();
        lines.next()?.strip_prefix("commit ")?;
        let mut files = BTreeMap::new();
        for l in lines {
            let (sum, name) = l.split_once("  ")?;
            if sum.len() != 64 || !sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) || files.insert(name.to_string(), sum.to_string()).is_some() {
                return None;
            }
        }
        Some(Release { version, files })
    }

    pub fn open(text: &[u8], signature: &[u8]) -> Result<Release, String> {
        let keys = trusted();
        if keys.is_empty() {
            return Err("this Firefly was built without the keys of the releases, so it can't check who made it".into());
        }
        signed_by(&keys, text, &String::from_utf8_lossy(signature))?;
        std::str::from_utf8(text).ok().and_then(Release::read).ok_or("its list of files is damaged".to_string())
    }

    /// The checksum that a file has to have.
    pub fn sum(&self, file: &str) -> Option<&str> {
        self.files.get(file).map(String::as_str)
    }

    pub fn check(&self, file: &str, body: &[u8]) -> Result<(), String> {
        let got = crate::bundle::hex(&crate::bundle::sha256(body));
        if self.sum(file) != Some(&got) {
            return Err(format!("the download of {file} is not the file that was released: its checksum is another one. Nothing was installed"));
        }
        Ok(())
    }
}

// ------------------------------------------------------------- keys of authors

const PREFIX: &str = "ed25519:";

pub fn key_text(public: &[u8]) -> String {
    format!("{PREFIX}{}", base64(public))
}

pub fn read_key(s: &str) -> Option<Vec<u8>> {
    unbase64(s.strip_prefix(PREFIX)?).filter(|b| b.len() == 32)
}

/// Is `signature` (base64) by `key` (`ed25519:...`), for `text`?
pub fn verify(key: &str, text: &str, signature: &str) -> bool {
    let (Some(k), Some(s)) = (read_key(key), unbase64(signature)) else { return false };
    sign::verify(&k, text.as_bytes(), &s)
}

/// What an old key signs about the one that takes its place.
fn replaces(new: &str) -> String {
    format!("firefly-key-1\nis replaced by {new}\n")
}

/// Does every one of `earlier` vouch for the key after it, up to `key`?
pub fn good_chain(key: &str, earlier: &[(String, String)]) -> bool {
    let mut new = key;
    earlier.iter().all(|(old, sig)| verify(old, &replaces(std::mem::replace(&mut new, old)), sig))
}

/// The secret keys of the person who publishes from here, the one in use first.
pub struct Mine {
    pub at: PathBuf,
    keys: Vec<[u8; 32]>,
}

const HEAD: &str = "# Your key for `firefly publish`. Whoever has this file can publish new versions of your packages.\n# Keep a copy in a safe place, and never put it into a repository.\n";

impl Mine {
    pub fn place() -> Result<PathBuf, String> {
        if let Some(p) = std::env::var_os("FIREFLY_PUBLISH_KEY").filter(|p| !p.is_empty()) {
            return Ok(p.into());
        }
        Ok(crate::packages::home().ok_or("there is no home folder to keep your key in: set FIREFLY_HOME")?.join("keys").join("publish.key"))
    }

    pub fn load() -> Result<Option<Mine>, String> {
        let at = Mine::place()?;
        let text = match std::fs::read_to_string(&at) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read your key '{}': {e}", at.display())),
        };
        let mut keys = Vec::new();
        for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            keys.push(unbase64(l).and_then(|k| k.try_into().ok()).ok_or(format!("your key '{}' is damaged; put your copy of it there", at.display()))?);
        }
        if keys.is_empty() {
            return Err(format!("your key '{}' is empty; put your copy of it there", at.display()));
        }
        Ok(Some(Mine { at, keys }))
    }

    /// A new key. Those from before stay in the file, to vouch for it.
    pub fn renew(old: Option<Mine>) -> Result<Mine, String> {
        let mut m = match old {
            Some(m) => m,
            None => Mine { at: Mine::place()?, keys: vec![] },
        };
        m.keys.insert(0, sign::new_key()?);
        let mut text = HEAD.to_string();
        for k in &m.keys {
            text.push_str(&base64(k));
            text.push('\n');
        }
        write_private(&m.at, &text).map_err(|e| format!("cannot write your key '{}': {e}", m.at.display()))?;
        Ok(m)
    }

    pub fn public(&self) -> String {
        key_text(&sign::public(&self.keys[0]))
    }

    pub fn sign(&self, text: &str) -> String {
        base64(&sign::sign(&self.keys[0], text.as_bytes()))
    }

    /// Signed with the key `public`: the one in use, or one from before.
    pub fn sign_as(&self, public: &str, text: &str) -> Option<String> {
        let k = self.keys.iter().find(|k| key_text(&sign::public(k)) == public)?;
        Some(base64(&sign::sign(k, text.as_bytes())))
    }

    /// The keys from before, newest first, each with its signature for the key that replaced it.
    pub fn earlier(&self) -> Vec<(String, String)> {
        let text = |k| key_text(&sign::public(k));
        self.keys.windows(2).map(|w| (text(&w[1]), base64(&sign::sign(&w[1], replaces(&text(&w[0])).as_bytes())))).collect()
    }

    /// The public key and a signature as minisign writes them, for a releases page of one's own.
    fn minisign(&self, text: &[u8]) -> (String, String) {
        let public = sign::public(&self.keys[0]);
        let part = |rest: &[u8]| base64(&[b"Ed", &public[..8], rest].concat());
        let sig = sign::sign(&self.keys[0], text);
        let all = sign::sign(&self.keys[0], &[&sig[..], b"firefly"].concat());
        (part(&public), format!("untrusted comment: firefly\n{}\ntrusted comment: firefly\n{}\n", part(&sig), base64(&all)))
    }
}

/// `firefly __sign-release FILE`: writes FILE.minisig with the key for `firefly publish` and prints
/// the public key. For the tests and for a mirror with a key of its own; Firefly's own releases are
/// signed by packaging/sign.sh.
pub fn sign_release(file: &str) -> Result<(), String> {
    let text = std::fs::read(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let me = Mine::load()?.map_or_else(|| Mine::renew(None), Ok)?;
    let (key, sig) = me.minisign(&text);
    std::fs::write(format!("{file}.minisig"), sig).map_err(|e| format!("cannot write {file}.minisig: {e}"))?;
    println!("{key}");
    Ok(())
}

/// Only its owner can read the file, from the first moment on, and it is whole or not there.
fn write_private(at: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = at.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let new = at.with_extension(format!("new-{}", std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let r = o.open(&new).and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all())).and_then(|_| std::fs::rename(&new, at));
    if r.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_there_and_back() {
        for n in 0..70 {
            let b: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(unbase64(&base64(&b)), Some(b));
        }
        assert_eq!(base64(b"fire"), "ZmlyZQ==");
        for bad in ["Zm=y", "ZmlyZQ", "ZmlyZR==", "Z", "Zm ly", "ZmlyZQ==="] {
            assert_eq!(unbase64(bad), None, "{bad}");
        }
    }

    // made with minisign itself
    const KEY: &str = "RWT+wFkH+Uv/aH4NsvK70md7qGG1StIomPilT114SNAWBw1ey4QxiVjm";
    const TEXT: &str = "firefly 9.9.9\ncommit 0123456789012345678901234567890123456789\n2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae  foo\n";
    const SIG: &str = "untrusted comment: signature from minisign secret key\nRWT+wFkH+Uv/aLpfju3R4W1bIIebpS2ws1IsI22YyUEOJNd/dS2EGKdQqVxR4Ss734/+2cH0NiaPM3DgknbstQbHtvu+2rMgwAU=\ntrusted comment: firefly 9.9.9\nxuTmz5KQPCtywa2kWgvGTgbh8dz21MctslbIzZwsisKKa+o0e+xWLryb4exPgrPyk9qdVFFt8JHCzyUtZBrbCw==\n";

    #[test]
    fn a_signature_by_minisign() {
        let k = keys(KEY);
        assert_eq!(k.len(), 1);
        assert_eq!(signed_by(&k, TEXT.as_bytes(), SIG), Ok(()));
        let r = Release::read(TEXT).unwrap();
        assert_eq!(r.version, "9.9.9");
        assert!(r.check("foo", b"foo").is_ok() && r.check("foo", b"fo").is_err() && r.check("bar", b"foo").is_err());
    }

    #[test]
    fn everything_else_is_refused() {
        let k = keys(KEY);
        assert!(signed_by(&k, TEXT.replace("9.9.9", "9.9.8").as_bytes(), SIG).is_err());
        assert!(signed_by(&[], TEXT.as_bytes(), SIG).is_err());
        assert!(signed_by(&k, TEXT.as_bytes(), "").is_err());
        let line = SIG.lines().nth(1).unwrap();
        // every single byte of the signature counts
        let raw = unbase64(line).unwrap();
        for i in 0..raw.len() {
            let mut b = raw.clone();
            b[i] ^= 1;
            assert!(signed_by(&k, TEXT.as_bytes(), &SIG.replace(line, &base64(&b))).is_err(), "byte {i}");
        }
    }

    #[test]
    fn damaged_lists_of_files() {
        for bad in ["", "firefly 1.0.0\n", "firefly 1.0.0\ncommit x\nabc  foo\n", &format!("{TEXT}{}\n", TEXT.lines().last().unwrap())] {
            assert!(Release::read(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_key_that_replaces_another() {
        let m = Mine { at: PathBuf::new(), keys: vec![[3; 32], [2; 32], [1; 32]] };
        let e = m.earlier();
        assert_eq!(e.len(), 2);
        assert!(good_chain(&m.public(), &e) && good_chain(&m.public(), &e[..1]) && good_chain(&m.public(), &[]));
        assert!(!good_chain(&m.public(), &e[1..]), "a link is missing");
        let other = Mine { at: PathBuf::new(), keys: vec![[9; 32]] };
        assert!(!good_chain(&other.public(), &e));
        assert!(verify(&m.public(), "x", &m.sign("x")) && !verify(&m.public(), "y", &m.sign("x")) && !verify(&other.public(), "x", &m.sign("x")));
    }

    #[test]
    fn the_release_keys_are_two_or_not_there_yet() {
        let lines = RELEASE_KEYS.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).count();
        assert_eq!(keys(RELEASE_KEYS).len(), lines);
        assert_ne!(lines, 1, "one key alone can't be replaced when it is lost");
    }
}
