//! Authenticated symmetric encryption for the secrets vault (#439, #571).
//!
//! Uses AES-256-GCM with 96-bit random nonces and authenticated additional
//! data so a secret's bound host and header cannot be tampered with on disk.

use aws_lc_rs::aead::{AES_256_GCM, Aad, Nonce, RandomizedNonceKey};
use aws_lc_rs::rand;

use crate::{Failed, SecretBytes};

/// The length of a vault encryption key, in bytes.
pub const KEY_LEN: usize = 32;

/// The length of a nonce, in bytes.
pub const NONCE_LEN: usize = 12;

/// The algorithm identifier kept beside sealed secrets.
pub const ALGORITHM: &str = "aes-256-gcm";

/// Generates a new 256-bit random key.
///
/// # Errors
///
/// When the system gives no random numbers.
pub fn new_key() -> Result<[u8; KEY_LEN], Failed> {
    let mut key = [0; KEY_LEN];
    rand::fill(&mut key).map_err(|_| Failed("get random numbers"))?;
    Ok(key)
}

/// Seals `plaintext` under `key` and `aad`, returning `(nonce, ciphertext_and_tag)`.
///
/// # Errors
///
/// When the cryptography library refuses the key or cannot generate a nonce.
pub fn seal(key: &[u8; KEY_LEN], aad: &[u8], plaintext: &[u8]) -> Result<([u8; NONCE_LEN], Vec<u8>), Failed> {
    let failed = |_| Failed("seal a secret");
    let sealing = RandomizedNonceKey::new(&AES_256_GCM, key).map_err(failed)?;
    let mut buf = plaintext.to_vec();
    let nonce = sealing
        .seal_in_place_append_tag(Aad::from(aad), &mut buf)
        .map_err(failed)?;
    Ok((*nonce.as_ref(), buf))
}

/// Opens `ciphertext_and_tag` under `key`, `nonce`, and `aad`.
///
/// # Errors
///
/// When the key, nonce, additional data, or ciphertext does not authenticate.
pub fn open(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<SecretBytes, Failed> {
    let failed = |_| Failed("open a secret");
    let opening = RandomizedNonceKey::new(&AES_256_GCM, key).map_err(failed)?;
    let mut buf = ciphertext_and_tag.to_vec();
    let res = opening
        .open_in_place(Nonce::from(nonce), Aad::from(aad), &mut buf)
        .map(|plain| SecretBytes::new(plain.to_vec()))
        .map_err(failed);
    buf.fill(0);
    std::hint::black_box(&mut buf);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_secret_opens_only_with_its_key_nonce_and_aad() {
        let key = new_key().unwrap();
        let other = new_key().unwrap();
        let aad = b"stripe\0api.stripe.com\0Authorization\0true";
        let (nonce, mut sealed) = seal(&key, aad, b"sk_live_12345").unwrap();
        assert_ne!(sealed, b"sk_live_12345");
        let opened = open(&key, &nonce, aad, &sealed).unwrap();
        assert_eq!(opened.as_bytes(), b"sk_live_12345");
        assert!(open(&other, &nonce, aad, &sealed).is_err());
        assert!(open(&key, &nonce, b"stripe\0evil.example\0Authorization\0true", &sealed).is_err());
        sealed[0] ^= 1;
        assert!(open(&key, &nonce, aad, &sealed).is_err());
    }
}
