//! Cryptography and auth helpers for `std/auth.ffx`: SHA-256, HMAC-SHA256, base64, secure
//! random tokens, UUIDs, argon2id password hashing, signed values and a rate limiter.
//!
//! Hashes, MACs and randomness come from `ring` (already used by rustls), password hashing
//! from the `argon2` crate (argon2id, 19 MiB, 2 passes: the OWASP baseline). Not on wasm32.

use crate::text::{bytes, mk_str, mk_string, text};
use crate::thread::blocking;
use ring::rand::SecureRandom;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64 (standard alphabet with `=` padding, or URL-safe without padding).
pub fn b64_encode(d: &[u8], url: bool) -> String {
    let t = if url { B64URL } else { B64 };
    let mut s = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let k = c.len() + 1;
        for i in 0..4 {
            if i < k {
                s.push(t[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else if !url {
                s.push('=');
            }
        }
    }
    s
}

/// Decodes both alphabets, with or without padding; None on any other character.
pub fn b64_decode(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    let mut pad = false;
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad = true;
                continue;
            }
            b'\r' | b'\n' => continue,
            _ => return None,
        };
        if pad {
            return None;
        }
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    // leftover bits must be zero padding (and at most 4 of them)
    if bits >= 6 || acc & ((1 << bits) - 1) != 0 {
        return None;
    }
    Some(out)
}

pub fn hex(d: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(d.len() * 2);
    for b in d {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

pub fn sha256(d: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, d).as_ref().to_vec()
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    ring::hmac::sign(&k, msg).as_ref().to_vec()
}

/// AES-256-GCM. The key comes from the secret by HKDF-SHA256.
fn seal_key(secret: &[u8]) -> ring::aead::LessSafeKey {
    let salt = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, b"firefly encrypt 1");
    let prk = salt.extract(secret);
    let okm = prk.expand(&[b"key"], &ring::aead::AES_256_GCM).expect("the length fits");
    ring::aead::LessSafeKey::new(ring::aead::UnboundKey::from(okm))
}

/// Text (URL-safe base64) of: 1, a random nonce of 12 bytes, the encrypted data with its tag.
pub fn encrypt(data: &[u8], secret: &[u8]) -> Vec<u8> {
    let nonce: [u8; 12] = random(12).try_into().unwrap();
    let mut body = data.to_vec();
    seal_key(secret).seal_in_place_append_tag(ring::aead::Nonce::assume_unique_for_key(nonce), ring::aead::Aad::from([1u8]), &mut body).expect("the data is not too long");
    let mut all = vec![1u8];
    all.extend_from_slice(&nonce);
    all.extend_from_slice(&body);
    b64_encode(&all, true).into()
}

pub fn decrypt(text: &[u8], secret: &[u8]) -> Option<Vec<u8>> {
    let all = b64_decode(text)?;
    if all.len() < 13 || all[0] != 1 {
        return None;
    }
    let nonce: [u8; 12] = all[1..13].try_into().unwrap();
    let mut body = all[13..].to_vec();
    let plain = seal_key(secret).open_in_place(ring::aead::Nonce::assume_unique_for_key(nonce), ring::aead::Aad::from([1u8]), &mut body).ok()?;
    Some(plain.to_vec())
}

pub fn random(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    ring::rand::SystemRandom::new().fill(&mut v).expect("the operating system's random number generator failed");
    v
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    // keep the compiler from short-circuiting the loop
    std::hint::black_box(d) == 0
}

pub fn uuid_v4() -> String {
    let mut b = random(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn hash_password(pw: &[u8]) -> Result<String, String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let salt = SaltString::encode_b64(&random(16)).map_err(|e| e.to_string())?;
    argon2::Argon2::default().hash_password(pw, &salt).map(|h| h.to_string()).map_err(|e| e.to_string())
}

fn verify_password(pw: &[u8], hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    match PasswordHash::new(hash) {
        // parameters, salt and algorithm come from the stored hash
        Ok(h) => argon2::Argon2::default().verify_password(pw, &h).is_ok(),
        Err(_) => false,
    }
}

/// `value.signature` (HMAC-SHA256, base64url) — the signed form used for cookies.
pub fn sign(value: &[u8], secret: &[u8]) -> Vec<u8> {
    let mut out = value.to_vec();
    out.push(b'.');
    out.extend_from_slice(b64_encode(&hmac_sha256(secret, value), true).as_bytes());
    out
}

pub fn unsign(signed: &[u8], secret: &[u8]) -> Option<Vec<u8>> {
    let dot = signed.iter().rposition(|&b| b == b'.')?;
    let (v, sig) = (&signed[..dot], &signed[dot + 1..]);
    let want = b64_encode(&hmac_sha256(secret, v), true);
    if ct_eq(sig, want.as_bytes()) {
        Some(v.to_vec())
    } else {
        None
    }
}

// ---------------------------------------------------------------- rate limiting

struct Bucket {
    tokens: f64,
    last: Instant,
    /// tokens it holds when full, and gets per millisecond: each limit of a program has its own
    limit: f64,
    rate: f64,
}

impl Bucket {
    fn refilled(&self, now: Instant) -> f64 {
        (self.tokens + now.duration_since(self.last).as_secs_f64() * 1000.0 * self.rate).min(self.limit)
    }
}

/// The buckets, and at how many of them the full ones are thrown out next.
static BUCKETS: Mutex<Option<(HashMap<Vec<u8>, Bucket>, usize)>> = Mutex::new(None);
const SWEEP: usize = 100_000;

/// Token bucket per key: `limit` requests per `window_ms`, refilled continuously. Returns the
/// requests left (>= 0) or, when the key is over its limit, minus the milliseconds until the
/// next request is allowed.
pub fn rate_hit(key: &[u8], limit: i64, window_ms: i64) -> i64 {
    let limit = limit.max(1) as f64;
    let rate = limit / window_ms.max(1) as f64; // tokens per ms
    let now = Instant::now();
    let mut g = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    let (m, sweep) = g.get_or_insert_with(|| (HashMap::new(), SWEEP));
    if m.len() >= *sweep {
        // forget keys whose bucket has refilled completely; not again before there are twice as many
        // as are left, or many clients at once would make every request look through all of them
        m.retain(|_, b| b.refilled(now) < b.limit);
        *sweep = SWEEP.max(m.len() * 2);
    }
    let b = m.entry(key.to_vec()).or_insert(Bucket { tokens: limit, last: now, limit, rate });
    (b.limit, b.rate) = (limit, rate);
    b.tokens = b.refilled(now);
    b.last = now;
    if b.tokens >= 1.0 {
        b.tokens -= 1.0;
        b.tokens.floor() as i64
    } else {
        -(((1.0 - b.tokens) / rate).ceil() as i64).max(1)
    }
}

crate::rt_functions! { table_crypto;
    fn firefly_crypto_sha256(s: i64) -> i64 {
        mk_string(&hex(&sha256(bytes(s))))
    }
    fn firefly_crypto_hmac_sha256(key: i64, msg: i64) -> i64 {
        mk_string(&hex(&hmac_sha256(bytes(key), bytes(msg))))
    }
    // raw digests (bytes in a string)
    fn firefly_crypto_sha256_raw(s: i64) -> i64 {
        mk_str(&sha256(bytes(s)))
    }
    fn firefly_crypto_hmac_raw(key: i64, msg: i64) -> i64 {
        mk_str(&hmac_sha256(bytes(key), bytes(msg)))
    }
    fn firefly_crypto_b64_encode(s: i64, url: i64) -> i64 {
        mk_string(&b64_encode(bytes(s), url != 0))
    }
    // null when the text is not base64
    fn firefly_crypto_b64_decode(s: i64) -> i64 {
        match b64_decode(bytes(s)) {
            Some(d) => mk_str(&d),
            None => 0,
        }
    }
    fn firefly_crypto_hex(s: i64) -> i64 {
        mk_string(&hex(bytes(s)))
    }
    fn firefly_crypto_random_bytes(n: i64) -> i64 {
        mk_str(&random(n.clamp(0, 1 << 20) as usize))
    }
    fn firefly_crypto_random_int(lo: i64, hi: i64) -> i64 {
        // uniform in [lo, hi) without modulo bias
        if hi <= lo {
            return lo;
        }
        let span = (hi as i128 - lo as i128) as u128;
        let zone = (u64::MAX as u128 + 1) - ((u64::MAX as u128 + 1) % span);
        loop {
            let r = u64::from_le_bytes(random(8).try_into().unwrap()) as u128;
            if r < zone {
                return (lo as i128 + (r % span) as i128) as i64;
            }
        }
    }
    fn firefly_crypto_uuid() -> i64 {
        mk_string(&uuid_v4())
    }
    fn firefly_crypto_ct_eq(a: i64, b: i64) -> i64 {
        ct_eq(bytes(a), bytes(b)) as i64
    }
    // argon2id PHC string ("$argon2id$v=19$m=19456,t=2,p=1$salt$hash"); null on failure
    fn firefly_crypto_hash_password(pw: i64) -> i64 {
        let p = bytes(pw).to_vec();
        match blocking(|| hash_password(&p)) {
            Ok(h) => mk_string(&h),
            Err(_) => 0,
        }
    }
    fn firefly_crypto_verify_password(pw: i64, hash: i64) -> i64 {
        let p = bytes(pw).to_vec();
        let h = text(hash).into_owned();
        blocking(|| verify_password(&p, &h)) as i64
    }
    fn firefly_crypto_sign(value: i64, secret: i64) -> i64 {
        mk_str(&sign(bytes(value), bytes(secret)))
    }
    // the value, or null when the signature does not match
    fn firefly_crypto_unsign(signed: i64, secret: i64) -> i64 {
        match unsign(bytes(signed), bytes(secret)) {
            Some(v) => mk_str(&v),
            None => 0,
        }
    }
    fn firefly_crypto_encrypt(data: i64, secret: i64) -> i64 {
        mk_str(&encrypt(bytes(data), bytes(secret)))
    }
    // the data, or null when the text was changed or the secret is another one
    fn firefly_crypto_decrypt(text: i64, secret: i64) -> i64 {
        match decrypt(bytes(text), bytes(secret)) {
            Some(v) => mk_str(&v),
            None => 0,
        }
    }
    fn firefly_crypto_rate_hit(key: i64, limit: i64, window_ms: i64) -> i64 {
        rate_hit(bytes(key), limit, window_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encryption() {
        for data in [&b""[..], b"hello", &[0u8, 255, 10]] {
            let e = encrypt(data, b"0123456789abcdef");
            assert_eq!(decrypt(&e, b"0123456789abcdef").unwrap(), data);
            assert!(decrypt(&e, b"0123456789abcdeF").is_none());
            assert_ne!(e, encrypt(data, b"0123456789abcdef"));
            let mut raw = b64_decode(&e).unwrap();
            for i in 0..raw.len() {
                raw[i] ^= 1;
                assert!(decrypt(b64_encode(&raw, true).as_bytes(), b"0123456789abcdef").is_none());
                raw[i] ^= 1;
            }
        }
        assert!(decrypt(b"", b"x").is_none() && decrypt(b"AQ", b"x").is_none() && decrypt(b"%%", b"x").is_none());
    }
    #[test]
    fn vectors() {
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // RFC 4231 test case 2
        assert_eq!(hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        for s in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", &[0xff, 0xfe, 0x00]] {
            assert_eq!(b64_decode(b64_encode(s, false).as_bytes()).unwrap(), s);
            assert_eq!(b64_decode(b64_encode(s, true).as_bytes()).unwrap(), s);
        }
        assert_eq!(b64_encode(b"foobar", false), "Zm9vYmFy");
        assert_eq!(b64_encode(b"fo", false), "Zm8=");
        assert!(b64_decode(b"Zm9v!").is_none());
        let s = sign(b"user=1", b"k");
        assert_eq!(unsign(&s, b"k").unwrap(), b"user=1");
        assert!(unsign(&s, b"other").is_none());
        let u = uuid_v4();
        assert_eq!((u.len(), &u[14..15]), (36, "4"));
        let h = hash_password(b"hunter2").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password(b"hunter2", &h) && !verify_password(b"hunter3", &h));
        assert_eq!(rate_hit(b"t", 2, 60000), 1);
        assert_eq!(rate_hit(b"t", 2, 60000), 0);
        assert!(rate_hit(b"t", 2, 60000) < 0);
    }
}
