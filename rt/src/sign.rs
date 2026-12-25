//! Ed25519 signatures, for the `firefly` program itself: its own downloads and packages.
use ring::rand::SecureRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};

/// A new secret key.
pub fn new_key() -> Result<[u8; 32], String> {
    let mut k = [0; 32];
    ring::rand::SystemRandom::new().fill(&mut k).map_err(|_| "the system gives no random numbers".to_string())?;
    Ok(k)
}

fn pair(secret: &[u8; 32]) -> Ed25519KeyPair {
    // any 32 bytes are a key
    Ed25519KeyPair::from_seed_unchecked(secret).expect("a key of 32 bytes")
}

pub fn public(secret: &[u8; 32]) -> [u8; 32] {
    pair(secret).public_key().as_ref().try_into().expect("32 bytes")
}

pub fn sign(secret: &[u8; 32], text: &[u8]) -> [u8; 64] {
    pair(secret).sign(text).as_ref().try_into().expect("64 bytes")
}

pub fn verify(public: &[u8], text: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, public).verify(text, signature).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn the_example_of_rfc_8032() {
        let secret: [u8; 32] = hex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb").try_into().unwrap();
        let p = public(&secret);
        assert_eq!(p.to_vec(), hex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"));
        let s = sign(&secret, &[0x72]);
        assert_eq!(s.to_vec(), hex("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"));
        assert!(verify(&p, &[0x72], &s));
        assert!(!verify(&p, &[0x73], &s));
        assert!(!verify(&public(&new_key().unwrap()), &[0x72], &s));
        assert!(!verify(&p, &[0x72], &s[..63]) && !verify(&p[..31], &[0x72], &s));
    }
}
