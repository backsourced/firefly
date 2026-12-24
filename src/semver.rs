//! Versions (`1.4.2`, `2.0.0-beta.1`) and what a dependency accepts (`^1.2`, `~1.4`, `>=1.2, <3`).

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// the part behind the `-`: a version before the real one
    pub pre: Vec<String>,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre.join("."))?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        let n = |v: &Version| (v.major, v.minor, v.patch);
        n(self).cmp(&n(o)).then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => {
                for (a, b) in self.pre.iter().zip(&o.pre) {
                    let c = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        _ => a.cmp(b),
                    };
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                self.pre.len().cmp(&o.pre.len())
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

fn number(s: &str) -> Option<u64> {
    let plain = !s.is_empty() && s.len() < 16 && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    plain.then(|| s.parse().ok()).flatten()
}

/// `1`, `1.2`, `1.2.3-beta`: the version with zeros filled in, and how many numbers were given.
fn partial(s: &str) -> Option<(Version, usize)> {
    // (what follows a `+` says how it was built and does not count)
    let s = s.split('+').next().unwrap_or(s);
    let (nums, pre) = s.split_once('-').map_or((s, None), |(a, b)| (a, Some(b)));
    let n: Vec<u64> = nums.split('.').map(number).collect::<Option<_>>()?;
    let pre: Vec<String> = pre.map_or(vec![], |p| p.split('.').map(String::from).collect());
    let good = |p: &String| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if n.is_empty() || n.len() > 3 || !pre.iter().all(good) || (!pre.is_empty() && n.len() < 3) {
        return None;
    }
    let at = |i: usize| n.get(i).copied().unwrap_or(0);
    Some((Version { major: at(0), minor: at(1), patch: at(2), pre }, n.len()))
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        partial(s).filter(|p| p.1 == 3).map(|p| p.0)
    }
    fn plain(major: u64, minor: u64, patch: u64) -> Version {
        Version { major, minor, patch, pre: vec![] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Ge,
    Gt,
    Lt,
    Le,
}

/// All parts must hold.
#[derive(Clone, Debug)]
pub struct Req {
    text: String,
    parts: Vec<(Op, Version)>,
}

impl fmt::Display for Req {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Req {
    /// None: this is no version requirement (but perhaps a path).
    pub fn parse(s: &str) -> Option<Req> {
        let mut parts = Vec::new();
        for p in s.split(',') {
            let p = p.trim();
            let split = p.find(|c: char| !"^~=<>".contains(c)).unwrap_or(p.len());
            let (op, rest) = (&p[..split], p[split..].trim());
            if rest == "*" && op.is_empty() {
                continue;
            }
            let (rest, star) = match rest.strip_suffix(".*") {
                Some(r) if op.is_empty() => (r, true),
                _ => (rest, false),
            };
            let (v, given) = partial(rest)?;
            let next = |given: usize, v: &Version| match given {
                1 => Version::plain(v.major + 1, 0, 0),
                2 => Version::plain(v.major, v.minor + 1, 0),
                _ => Version::plain(v.major, v.minor, v.patch + 1),
            };
            match op {
                // `1.2.3` means `^1.2.3`: up to the next version that may break something
                "" if star => {
                    let below = next(given, &v);
                    parts.extend([(Op::Ge, v), (Op::Lt, below)]);
                }
                "" | "^" => {
                    let below = match (v.major, v.minor) {
                        (0, 0) if given == 3 => next(3, &v),
                        (0, _) if given > 1 => next(2, &v),
                        _ => next(1, &v),
                    };
                    parts.extend([(Op::Ge, v), (Op::Lt, below)]);
                }
                "~" => {
                    let below = next(given.min(2), &v);
                    parts.extend([(Op::Ge, v), (Op::Lt, below)]);
                }
                "=" if given == 3 => parts.extend([(Op::Ge, v.clone()), (Op::Le, v)]),
                "=" => {
                    let below = next(given, &v);
                    parts.extend([(Op::Ge, v), (Op::Lt, below)]);
                }
                ">=" => parts.push((Op::Ge, v)),
                ">" if given == 3 => parts.push((Op::Gt, v)),
                ">" => parts.push((Op::Ge, next(given, &v))),
                "<" => parts.push((Op::Lt, v)),
                "<=" if given == 3 => parts.push((Op::Le, v)),
                "<=" => parts.push((Op::Lt, next(given, &v))),
                _ => return None,
            }
        }
        Some(Req { text: s.trim().to_string(), parts })
    }

    pub fn matches(&self, v: &Version) -> bool {
        // a pre-release only when it is asked for: `>=2.0.0-beta` accepts 2.0.0-rc, `>=1` does not
        let asked = |r: &Version| !r.pre.is_empty() && (r.major, r.minor, r.patch) == (v.major, v.minor, v.patch);
        if !v.pre.is_empty() && !self.parts.iter().any(|p| asked(&p.1)) {
            return false;
        }
        self.parts.iter().all(|(op, r)| match op {
            Op::Ge => v >= r,
            Op::Gt => v > r,
            Op::Lt => v < r,
            Op::Le => v <= r,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements() {
        let yes = |r: &str, vs: &str| vs.split(' ').for_each(|v| assert!(Req::parse(r).unwrap().matches(&Version::parse(v).unwrap()), "{r} should accept {v}"));
        let no = |r: &str, vs: &str| vs.split(' ').for_each(|v| assert!(!Req::parse(r).unwrap().matches(&Version::parse(v).unwrap()), "{r} should refuse {v}"));
        yes("^1.2", "1.2.0 1.9.9");
        no("^1.2", "1.1.9 2.0.0 2.0.0-beta 1.3.0-beta");
        yes("1.2.3", "1.2.3 1.8.0");
        yes("^0.2.3", "0.2.3 0.2.9");
        no("^0.2.3", "0.3.0 0.2.2");
        yes("^0.0.3", "0.0.3");
        no("^0.0.3", "0.0.4");
        yes("^0", "0.0.1 0.9.0");
        no("^0", "1.0.0");
        yes("~1.2.3", "1.2.9");
        no("~1.2.3", "1.3.0");
        yes("~1", "1.9.0");
        yes("=1.2.3", "1.2.3");
        no("=1.2.3", "1.2.4");
        yes("1.2.*", "1.2.7");
        no("1.2.*", "1.3.0");
        yes("*", "0.1.0 7.0.0");
        yes(">=1.2, <3", "1.2.0 2.9.9");
        no(">=1.2, <3", "3.0.0 1.1.0");
        yes(">1.2", "1.3.0");
        no(">1.2", "1.2.5");
        yes("<=1.2", "1.2.5");
        yes(">=2.0.0-beta.2", "2.0.0-beta.10 2.0.0-rc 2.0.0 2.1.0");
        no(">=2.0.0-beta.2", "2.0.0-beta.1 2.1.0-beta");
        for bad in ["", "../lib", "git:x", "1.2.3.4", "v1", "01.2", "1.x", ">>1", "1.2-beta", "1..2"] {
            assert!(Req::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn order() {
        let all = ["1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta.2", "1.0.0-beta.11", "1.0.0-rc.1", "1.0.0", "1.0.1", "1.10.0"];
        for w in all.windows(2) {
            assert!(Version::parse(w[0]) < Version::parse(w[1]), "{} < {}", w[0], w[1]);
        }
    }
}
