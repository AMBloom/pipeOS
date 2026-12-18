//! All cryptography in pipeOS.
//!
//! Every other part of the workspace asks here; none calls a cryptography
//! library itself, and `scripts/check-libraries` fails if one does
//! (`docs/core.md` section 9, #446). Behind this module is aws-lc, which is
//! C: the one stated exception to a core written in Rust.
//!
//! What is here is what a signed release needs (`docs/releases.md`, "The
//! signature file", #360): the two signature algorithms, each named as the
//! signature file names it, and the two digests that file uses.

pub mod aead;
pub mod certificate;
pub mod password;
pub mod tls;

use std::fmt;

use aws_lc_rs::signature::{self, KeyPair as _};
use aws_lc_rs::{constant_time, digest, rand};

/// Bytes holding a secret, wiped when dropped and never printed.
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Wraps `bytes` so they are wiped when dropped.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The secret bytes themselves.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBytes")
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

/// Whether `a` and `b` are the same bytes, compared in constant time for
/// equal lengths.
#[must_use]
pub fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    constant_time::verify_slices_are_equal(a, b).is_ok()
}

/// A signature algorithm. Everything pipeOS signs is signed with both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    /// Ed25519, the classical one.
    Ed25519,
    /// ML-DSA-87 (FIPS 204), the post-quantum one, at its highest level.
    MlDsa87,
}

impl Algorithm {
    /// Both, in the order a signature file lists them.
    pub const BOTH: [Self; 2] = [Self::Ed25519, Self::MlDsa87];

    /// The algorithm's identifier in a signed format.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::MlDsa87 => "ml-dsa-87",
        }
    }

    /// The algorithm an identifier names, if it is one this version knows.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::BOTH.into_iter().find(|algorithm| algorithm.name() == name)
    }

    /// The length of a public key, in bytes.
    #[must_use]
    pub fn public_key_len(self) -> usize {
        match self {
            Self::Ed25519 => 32,
            Self::MlDsa87 => 2592,
        }
    }

    /// The length of a signature, in bytes.
    #[must_use]
    pub fn signature_len(self) -> usize {
        match self {
            Self::Ed25519 => 64,
            Self::MlDsa87 => 4627,
        }
    }
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Whether `signature` is `public_key`'s signature of `message`.
///
/// A key or a signature of the wrong length, or one that is not a key or a
/// signature at all, is simply not a signature of the message: `false`.
#[must_use]
pub fn verify(algorithm: Algorithm, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    if public_key.len() != algorithm.public_key_len() || signature.len() != algorithm.signature_len() {
        return false;
    }
    match algorithm {
        Algorithm::Ed25519 => signature::UnparsedPublicKey::new(&signature::ED25519, public_key)
            .verify(message, signature)
            .is_ok(),
        Algorithm::MlDsa87 => signature::UnparsedPublicKey::new(&signature::ML_DSA_87, public_key)
            .verify(message, signature)
            .is_ok(),
    }
}

/// The length of a signing key's seed, in bytes, for either algorithm.
pub const SEED_LEN: usize = 32;

/// The library did not do what was asked. It says no more than that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed(&'static str);

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the cryptography library could not {}", self.0)
    }
}

impl std::error::Error for Failed {}

/// A key that signs: what a release is signed with, and never on a box.
///
/// For either algorithm the secret is a seed of [`SEED_LEN`] bytes, from
/// which the whole key is worked out, so that is all that has to be kept.
pub struct SigningKey(Kind);

enum Kind {
    Ed25519(signature::Ed25519KeyPair),
    MlDsa87(signature::PqdsaKeyPair),
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // never the secret
        write!(f, "SigningKey({})", self.algorithm())
    }
}

impl SigningKey {
    /// The key a seed stands for.
    ///
    /// # Errors
    ///
    /// When the library refuses the seed.
    pub fn from_seed(algorithm: Algorithm, seed: &[u8; SEED_LEN]) -> Result<Self, Failed> {
        let failed = |_| Failed("make a key from the seed");
        Ok(Self(match algorithm {
            Algorithm::Ed25519 => Kind::Ed25519(signature::Ed25519KeyPair::from_seed_unchecked(seed).map_err(failed)?),
            Algorithm::MlDsa87 => {
                Kind::MlDsa87(signature::PqdsaKeyPair::from_seed(&signature::ML_DSA_87_SIGNING, seed).map_err(failed)?)
            }
        }))
    }

    /// A new seed, from the system's source of random numbers.
    ///
    /// # Errors
    ///
    /// When the system gives no random numbers.
    pub fn new_seed() -> Result<[u8; SEED_LEN], Failed> {
        let mut seed = [0; SEED_LEN];
        rand::fill(&mut seed).map_err(|_| Failed("get random numbers"))?;
        Ok(seed)
    }

    /// Which algorithm this key signs with.
    #[must_use]
    pub fn algorithm(&self) -> Algorithm {
        match self.0 {
            Kind::Ed25519(_) => Algorithm::Ed25519,
            Kind::MlDsa87(_) => Algorithm::MlDsa87,
        }
    }

    /// The public key that checks this key's signatures.
    #[must_use]
    pub fn public_key(&self) -> Vec<u8> {
        match &self.0 {
            Kind::Ed25519(key) => key.public_key().as_ref().to_vec(),
            Kind::MlDsa87(key) => key.public_key().as_ref().to_vec(),
        }
    }

    /// This key's signature of `message`.
    ///
    /// # Errors
    ///
    /// When the library does not sign.
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Failed> {
        match &self.0 {
            Kind::Ed25519(key) => Ok(key.sign(message).as_ref().to_vec()),
            Kind::MlDsa87(key) => {
                let mut signature = vec![0; Algorithm::MlDsa87.signature_len()];
                let len = key.sign(message, &mut signature).map_err(|_| Failed("sign"))?;
                signature.truncate(len);
                Ok(signature)
            }
        }
    }
}

/// The SHA-256 of `data`.
#[must_use]
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, data).as_ref());
    out
}

/// A SHA-512 worked out a piece at a time, so that a file as large as the
/// system image is read once and never held whole.
pub struct Sha512(digest::Context);

impl Sha512 {
    /// The start: nothing read yet.
    #[must_use]
    pub fn new() -> Self {
        Self(digest::Context::new(&digest::SHA512))
    }

    /// The next piece of the data.
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// The SHA-512 of every piece given, in the order given.
    #[must_use]
    pub fn finish(self) -> [u8; 64] {
        let mut out = [0; 64];
        out.copy_from_slice(self.0.finish().as_ref());
        out
    }
}

impl Default for Sha512 {
    fn default() -> Self {
        Self::new()
    }
}

/// Tries the library on this machine: for each algorithm a key is made, a
/// message signed, and the signature checked; a changed message must fail.
///
/// The library chooses its code by what the processor offers, so a version
/// can work where it was built and not on a box. This is one of the checks
/// of the health verdict, which is what sends a box back from a version
/// that cannot check the next update.
///
/// # Errors
///
/// Which step did not work, in words.
pub fn works() -> Result<(), String> {
    const MESSAGE: &[u8] = b"pipeos checks its cryptography\n";
    for algorithm in Algorithm::BOTH {
        let key = SigningKey::from_seed(algorithm, &[0x5a; SEED_LEN]).map_err(|e| format!("{algorithm}: {e}"))?;
        let signature = key.sign(MESSAGE).map_err(|e| format!("{algorithm}: {e}"))?;
        let public = key.public_key();
        if !verify(algorithm, &public, MESSAGE, &signature) {
            return Err(format!("{algorithm}: a signature just made does not verify"));
        }
        if verify(algorithm, &public, b"another message\n", &signature) {
            return Err(format!(
                "{algorithm}: a signature verifies for a message it was not made for"
            ));
        }
    }
    // SHA-512 of the empty message, from FIPS 180-4's examples
    if Sha512::new().finish()[..4] != [0xcf, 0x83, 0xe1, 0x35] {
        return Err("sha-512 of nothing is not what it must be".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn the_library_works_here() {
        assert_eq!(works(), Ok(()));
    }

    #[test]
    fn each_algorithm_has_the_name_and_the_lengths_the_signature_file_gives() {
        for (algorithm, name) in [(Algorithm::Ed25519, "ed25519"), (Algorithm::MlDsa87, "ml-dsa-87")] {
            assert_eq!(Algorithm::named(name), Some(algorithm));
            let key = SigningKey::from_seed(algorithm, &[1; SEED_LEN]).unwrap();
            assert_eq!(key.public_key().len(), algorithm.public_key_len());
            assert_eq!(key.sign(b"m").unwrap().len(), algorithm.signature_len());
        }
        assert_eq!(Algorithm::named("ML-DSA-87"), None);
        assert_eq!(Algorithm::named("ml-dsa-65"), None);
    }

    #[test]
    fn a_signature_passes_only_for_its_own_message_key_and_algorithm() {
        for algorithm in Algorithm::BOTH {
            let key = SigningKey::from_seed(algorithm, &[1; SEED_LEN]).unwrap();
            let other = SigningKey::from_seed(algorithm, &[2; SEED_LEN]).unwrap();
            let signature = key.sign(b"the message").unwrap();
            assert!(verify(algorithm, &key.public_key(), b"the message", &signature));
            assert!(!verify(algorithm, &key.public_key(), b"the massage", &signature));
            assert!(!verify(algorithm, &other.public_key(), b"the message", &signature));
            let mut changed = signature.clone();
            changed[10] ^= 1;
            assert!(!verify(algorithm, &key.public_key(), b"the message", &changed));
            assert!(!verify(algorithm, &key.public_key(), b"the message", &signature[1..]));
        }
        let key = SigningKey::from_seed(Algorithm::Ed25519, &[1; SEED_LEN]).unwrap();
        let signature = key.sign(b"the message").unwrap();
        assert!(!verify(
            Algorithm::MlDsa87,
            &key.public_key(),
            b"the message",
            &signature
        ));
    }

    #[test]
    fn a_seed_always_gives_the_same_key_and_a_new_seed_is_new() {
        for algorithm in Algorithm::BOTH {
            let one = SigningKey::from_seed(algorithm, &[9; SEED_LEN]).unwrap();
            let two = SigningKey::from_seed(algorithm, &[9; SEED_LEN]).unwrap();
            assert_eq!(one.public_key(), two.public_key());
        }
        assert_ne!(SigningKey::new_seed().unwrap(), SigningKey::new_seed().unwrap());
    }

    // RFC 8032 section 7.1, test 1: the library's Ed25519 is the standard's
    #[test]
    fn ed25519_gives_the_standards_own_answer() {
        let mut seed = [0; SEED_LEN];
        let text = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
        for (place, byte) in seed.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[place * 2..place * 2 + 2], 16).unwrap();
        }
        let key = SigningKey::from_seed(Algorithm::Ed25519, &seed).unwrap();
        assert_eq!(
            hex(&key.public_key()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(
            hex(&key.sign(b"").unwrap()),
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
    }

    // FIPS 180-4's examples for the message "abc"
    #[test]
    fn the_digests_give_the_standards_own_answers() {
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut pieces = Sha512::new();
        pieces.update(b"a");
        pieces.update(b"bc");
        assert_eq!(
            hex(&pieces.finish()),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }
}
