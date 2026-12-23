//! HPACK (RFC 7541), the header compression of HTTP/2. The encoder uses the static table and
//! remembers nothing, so an answer costs no memory per connection.

use std::collections::VecDeque;
use std::sync::OnceLock;

/// Code and number of bits of each byte, then of the end mark (RFC 7541, appendix B).
#[rustfmt::skip]
const HUFFMAN: [(u32, u8); 257] = [
    (0x1ff8, 13), (0x7fffd8, 23), (0xfffffe2, 28), (0xfffffe3, 28), (0xfffffe4, 28), (0xfffffe5, 28), (0xfffffe6, 28), (0xfffffe7, 28),
    (0xfffffe8, 28), (0xffffea, 24), (0x3ffffffc, 30), (0xfffffe9, 28), (0xfffffea, 28), (0x3ffffffd, 30), (0xfffffeb, 28), (0xfffffec, 28),
    (0xfffffed, 28), (0xfffffee, 28), (0xfffffef, 28), (0xffffff0, 28), (0xffffff1, 28), (0xffffff2, 28), (0x3ffffffe, 30), (0xffffff3, 28),
    (0xffffff4, 28), (0xffffff5, 28), (0xffffff6, 28), (0xffffff7, 28), (0xffffff8, 28), (0xffffff9, 28), (0xffffffa, 28), (0xffffffb, 28),
    (0x14, 6), (0x3f8, 10), (0x3f9, 10), (0xffa, 12), (0x1ff9, 13), (0x15, 6), (0xf8, 8), (0x7fa, 11),
    (0x3fa, 10), (0x3fb, 10), (0xf9, 8), (0x7fb, 11), (0xfa, 8), (0x16, 6), (0x17, 6), (0x18, 6),
    (0x0, 5), (0x1, 5), (0x2, 5), (0x19, 6), (0x1a, 6), (0x1b, 6), (0x1c, 6), (0x1d, 6),
    (0x1e, 6), (0x1f, 6), (0x5c, 7), (0xfb, 8), (0x7ffc, 15), (0x20, 6), (0xffb, 12), (0x3fc, 10),
    (0x1ffa, 13), (0x21, 6), (0x5d, 7), (0x5e, 7), (0x5f, 7), (0x60, 7), (0x61, 7), (0x62, 7),
    (0x63, 7), (0x64, 7), (0x65, 7), (0x66, 7), (0x67, 7), (0x68, 7), (0x69, 7), (0x6a, 7),
    (0x6b, 7), (0x6c, 7), (0x6d, 7), (0x6e, 7), (0x6f, 7), (0x70, 7), (0x71, 7), (0x72, 7),
    (0xfc, 8), (0x73, 7), (0xfd, 8), (0x1ffb, 13), (0x7fff0, 19), (0x1ffc, 13), (0x3ffc, 14), (0x22, 6),
    (0x7ffd, 15), (0x3, 5), (0x23, 6), (0x4, 5), (0x24, 6), (0x5, 5), (0x25, 6), (0x26, 6),
    (0x27, 6), (0x6, 5), (0x74, 7), (0x75, 7), (0x28, 6), (0x29, 6), (0x2a, 6), (0x7, 5),
    (0x2b, 6), (0x76, 7), (0x2c, 6), (0x8, 5), (0x9, 5), (0x2d, 6), (0x77, 7), (0x78, 7),
    (0x79, 7), (0x7a, 7), (0x7b, 7), (0x7ffe, 15), (0x7fc, 11), (0x3ffd, 14), (0x1ffd, 13), (0xffffffc, 28),
    (0xfffe6, 20), (0x3fffd2, 22), (0xfffe7, 20), (0xfffe8, 20), (0x3fffd3, 22), (0x3fffd4, 22), (0x3fffd5, 22), (0x7fffd9, 23),
    (0x3fffd6, 22), (0x7fffda, 23), (0x7fffdb, 23), (0x7fffdc, 23), (0x7fffdd, 23), (0x7fffde, 23), (0xffffeb, 24), (0x7fffdf, 23),
    (0xffffec, 24), (0xffffed, 24), (0x3fffd7, 22), (0x7fffe0, 23), (0xffffee, 24), (0x7fffe1, 23), (0x7fffe2, 23), (0x7fffe3, 23),
    (0x7fffe4, 23), (0x1fffdc, 21), (0x3fffd8, 22), (0x7fffe5, 23), (0x3fffd9, 22), (0x7fffe6, 23), (0x7fffe7, 23), (0xffffef, 24),
    (0x3fffda, 22), (0x1fffdd, 21), (0xfffe9, 20), (0x3fffdb, 22), (0x3fffdc, 22), (0x7fffe8, 23), (0x7fffe9, 23), (0x1fffde, 21),
    (0x7fffea, 23), (0x3fffdd, 22), (0x3fffde, 22), (0xfffff0, 24), (0x1fffdf, 21), (0x3fffdf, 22), (0x7fffeb, 23), (0x7fffec, 23),
    (0x1fffe0, 21), (0x1fffe1, 21), (0x3fffe0, 22), (0x1fffe2, 21), (0x7fffed, 23), (0x3fffe1, 22), (0x7fffee, 23), (0x7fffef, 23),
    (0xfffea, 20), (0x3fffe2, 22), (0x3fffe3, 22), (0x3fffe4, 22), (0x7ffff0, 23), (0x3fffe5, 22), (0x3fffe6, 22), (0x7ffff1, 23),
    (0x3ffffe0, 26), (0x3ffffe1, 26), (0xfffeb, 20), (0x7fff1, 19), (0x3fffe7, 22), (0x7ffff2, 23), (0x3fffe8, 22), (0x1ffffec, 25),
    (0x3ffffe2, 26), (0x3ffffe3, 26), (0x3ffffe4, 26), (0x7ffffde, 27), (0x7ffffdf, 27), (0x3ffffe5, 26), (0xfffff1, 24), (0x1ffffed, 25),
    (0x7fff2, 19), (0x1fffe3, 21), (0x3ffffe6, 26), (0x7ffffe0, 27), (0x7ffffe1, 27), (0x3ffffe7, 26), (0x7ffffe2, 27), (0xfffff2, 24),
    (0x1fffe4, 21), (0x1fffe5, 21), (0x3ffffe8, 26), (0x3ffffe9, 26), (0xffffffd, 28), (0x7ffffe3, 27), (0x7ffffe4, 27), (0x7ffffe5, 27),
    (0xfffec, 20), (0xfffff3, 24), (0xfffed, 20), (0x1fffe6, 21), (0x3fffe9, 22), (0x1fffe7, 21), (0x1fffe8, 21), (0x7ffff3, 23),
    (0x3fffea, 22), (0x3fffeb, 22), (0x1ffffee, 25), (0x1ffffef, 25), (0xfffff4, 24), (0xfffff5, 24), (0x3ffffea, 26), (0x7ffff4, 23),
    (0x3ffffeb, 26), (0x7ffffe6, 27), (0x3ffffec, 26), (0x3ffffed, 26), (0x7ffffe7, 27), (0x7ffffe8, 27), (0x7ffffe9, 27), (0x7ffffea, 27),
    (0x7ffffeb, 27), (0xffffffe, 28), (0x7ffffec, 27), (0x7ffffed, 27), (0x7ffffee, 27), (0x7ffffef, 27), (0x7fffff0, 27), (0x3ffffee, 26),
    (0x3fffffff, 30),
];

/// RFC 7541, appendix A.
#[rustfmt::skip]
const STATIC: [(&str, &str); 61] = [
    (":authority", ""), (":method", "GET"), (":method", "POST"), (":path", "/"), (":path", "/index.html"),
    (":scheme", "http"), (":scheme", "https"), (":status", "200"), (":status", "204"), (":status", "206"),
    (":status", "304"), (":status", "400"), (":status", "404"), (":status", "500"), ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"), ("accept-language", ""), ("accept-ranges", ""), ("accept", ""),
    ("access-control-allow-origin", ""), ("age", ""), ("allow", ""), ("authorization", ""),
    ("cache-control", ""), ("content-disposition", ""), ("content-encoding", ""), ("content-language", ""),
    ("content-length", ""), ("content-location", ""), ("content-range", ""), ("content-type", ""),
    ("cookie", ""), ("date", ""), ("etag", ""), ("expect", ""), ("expires", ""), ("from", ""), ("host", ""),
    ("if-match", ""), ("if-modified-since", ""), ("if-none-match", ""), ("if-range", ""),
    ("if-unmodified-since", ""), ("last-modified", ""), ("link", ""), ("location", ""), ("max-forwards", ""),
    ("proxy-authenticate", ""), ("proxy-authorization", ""), ("range", ""), ("referer", ""), ("refresh", ""),
    ("retry-after", ""), ("server", ""), ("set-cookie", ""), ("strict-transport-security", ""),
    ("transfer-encoding", ""), ("user-agent", ""), ("vary", ""), ("via", ""), ("www-authenticate", ""),
];

pub struct Bad;

/// The code as a tree: for each node where to go on 0 and on 1. Values from LEAF on are symbols.
const LEAF: u16 = 0x8000;

fn tree() -> &'static Vec<[u16; 2]> {
    static T: OnceLock<Vec<[u16; 2]>> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = vec![[0u16; 2]];
        for (sym, &(code, len)) in HUFFMAN.iter().enumerate() {
            let mut at = 0;
            for i in (0..len).rev() {
                let bit = (code >> i & 1) as usize;
                if i == 0 {
                    t[at][bit] = LEAF | sym as u16;
                } else {
                    if t[at][bit] == 0 {
                        t.push([0; 2]);
                        t[at][bit] = (t.len() - 1) as u16;
                    }
                    at = t[at][bit] as usize;
                }
            }
        }
        t
    })
}

fn huffman(data: &[u8], max: usize) -> Result<Vec<u8>, Bad> {
    let t = tree();
    let mut out = Vec::with_capacity(data.len() * 8 / 5);
    let (mut at, mut bits, mut ones) = (0usize, 0, true);
    for &b in data {
        for i in (0..8).rev() {
            let bit = (b >> i & 1) as usize;
            let next = t[at][bit];
            if next & LEAF != 0 {
                let sym = next & !LEAF;
                if sym == 256 || out.len() >= max {
                    return Err(Bad);
                }
                out.push(sym as u8);
                (at, bits, ones) = (0, 0, true);
            } else {
                at = next as usize;
                bits += 1;
                ones &= bit == 1;
            }
        }
    }
    // the rest must be the start of the end mark (all ones), shorter than a byte
    if bits > 7 || !ones {
        return Err(Bad);
    }
    Ok(out)
}

fn int(d: &mut &[u8], prefix: u8) -> Result<usize, Bad> {
    let (&first, rest) = d.split_first().ok_or(Bad)?;
    *d = rest;
    let mask = (1u16 << prefix) as usize - 1;
    let mut v = first as usize & mask;
    if v < mask {
        return Ok(v);
    }
    for shift in (0..28).step_by(7) {
        let (&b, rest) = d.split_first().ok_or(Bad)?;
        *d = rest;
        v += (b as usize & 127) << shift;
        if b & 128 == 0 {
            return Ok(v);
        }
    }
    Err(Bad)
}

fn string(d: &mut &[u8], max: usize) -> Result<Vec<u8>, Bad> {
    let packed = d.first().ok_or(Bad)? & 128 != 0;
    let n = int(d, 7)?;
    if n > d.len() || n > max {
        return Err(Bad);
    }
    let (s, rest) = d.split_at(n);
    *d = rest;
    if packed { huffman(s, max) } else { Ok(s.to_vec()) }
}

pub type Field = (Vec<u8>, Vec<u8>);

#[derive(Default)]
pub struct Decoder {
    table: VecDeque<Field>,
    size: usize,
    /// what the other side made the limit, never more than TABLE
    limit: Option<usize>,
}

/// The size of the table we offer: the protocol's default.
const TABLE: usize = 4096;

impl Decoder {
    fn get(&self, i: usize) -> Result<Field, Bad> {
        match i {
            0 => Err(Bad),
            1..=61 => Ok((STATIC[i - 1].0.into(), STATIC[i - 1].1.into())),
            _ => self.table.get(i - 62).cloned().ok_or(Bad),
        }
    }

    fn shrink(&mut self, to: usize) {
        while self.size > to {
            let Some((k, v)) = self.table.pop_back() else { break };
            self.size -= k.len() + v.len() + 32;
        }
    }

    /// The fields of a header block. `max` limits their size together.
    pub fn decode(&mut self, mut d: &[u8], max: usize) -> Result<Vec<Field>, Bad> {
        let mut out = Vec::new();
        let mut total = 0;
        while let Some(&b) = d.first() {
            let limit = self.limit.unwrap_or(TABLE);
            let field = if b & 0x80 != 0 {
                self.get(int(&mut d, 7)?)?
            } else if b & 0xe0 == 0x20 {
                let n = int(&mut d, 5)?;
                if n > TABLE || !out.is_empty() {
                    return Err(Bad);
                }
                self.limit = Some(n);
                self.shrink(n);
                continue;
            } else {
                let keep = b & 0x40 != 0;
                let i = int(&mut d, if keep { 6 } else { 4 })?;
                let name = if i == 0 { string(&mut d, max)? } else { self.get(i)?.0 };
                let f = (name, string(&mut d, max)?);
                if keep {
                    let n = f.0.len() + f.1.len() + 32;
                    self.shrink(limit.saturating_sub(n));
                    if n <= limit {
                        self.size += n;
                        self.table.push_front(f.clone());
                    }
                }
                f
            };
            total += field.0.len() + field.1.len() + 32;
            if total > max {
                return Err(Bad);
            }
            out.push(field);
        }
        Ok(out)
    }
}

fn put_int(out: &mut Vec<u8>, first: u8, prefix: u8, v: usize) {
    let mask = (1usize << prefix) - 1;
    if v < mask {
        out.push(first | v as u8);
        return;
    }
    out.push(first | mask as u8);
    let mut v = v - mask;
    while v >= 128 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Append a field; `name` is in lower case.
pub fn encode(out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    if let Some(i) = STATIC.iter().position(|(k, v)| k.as_bytes() == name && v.as_bytes() == value) {
        return put_int(out, 0x80, 7, i + 1);
    }
    let i = STATIC.iter().position(|(k, _)| k.as_bytes() == name).map_or(0, |i| i + 1);
    put_int(out, 0, 4, i);
    if i == 0 {
        put_int(out, 0, 7, name.len());
        out.extend_from_slice(name);
    }
    put_int(out, 0, 7, value.len());
    out.extend_from_slice(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
        s.chunks(2).map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
    }

    fn show(f: Result<Vec<Field>, Bad>) -> String {
        let f = f.ok().expect("a header block");
        f.iter().map(|(k, v)| format!("{}={}\n", String::from_utf8_lossy(k), String::from_utf8_lossy(v))).collect()
    }

    #[test]
    fn rfc_examples() {
        // C.4: requests with Huffman codes, one after the other
        let mut d = Decoder::default();
        let start = ":method=GET\n:scheme=http\n:path=/\n:authority=www.example.com\n";
        assert_eq!(show(d.decode(&hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff"), 4096)), start);
        assert_eq!(show(d.decode(&hex("8286 84be 5886 a8eb 1064 9cbf"), 4096)), format!("{start}cache-control=no-cache\n"));
        assert_eq!(d.size, 110);
    }

    #[test]
    fn round_trip_and_limits() {
        let mut b = Vec::new();
        let long = vec![b'x'; 3000];
        for (k, v) in [(&b":status"[..], &b"200"[..]), (b":status", b"418"), (b"content-type", b"text/plain"), (b"x-own", &long)] {
            encode(&mut b, k, v);
        }
        let mut d = Decoder::default();
        let f = d.decode(&b, 1 << 16).ok().unwrap();
        assert_eq!(f.len(), 4);
        assert_eq!(f[3].1, long);
        assert!(d.decode(&b, 1000).is_err());
        assert!(d.decode(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff], 1000).is_err());
        assert!(d.decode(&[0x80], 1000).is_err());
    }
}
