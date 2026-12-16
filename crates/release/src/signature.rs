//! The signature file: what makes a release file one of ours.
//!
//! Everything pipeOS signs (the image, the version list, an add-on bundle)
//! has a signature file beside it, one line of JSON, in the format
//! `docs/releases.md` sets ("The signature file", #360):
//!
//! ```text
//! {"format":1,"purpose":"image","size":231078912,"sha512":"…",
//!  "signatures":[{"algorithm":"ed25519","key":"…","signature":"…"},
//!                {"algorithm":"ml-dsa-87","key":"…","signature":"…"}]}
//! ```
//!
//! A box accepts one only if four things hold, and [`Refused`] says which
//! did not: it is in a format this version knows and for the purpose
//! expected; it has exactly the two signatures; the file is the length and
//! has the SHA-512 written; and both signatures verify against the keys
//! the running image carries. [`SignatureFile::parse`] is the first two,
//! [`SignatureFile::check`] the last two.
//!
//! The cryptography is `crates/crypto`'s. Nothing here writes anywhere.

use std::fmt;
use std::io::{self, Read};
use std::path::Path;

use crypto::{Algorithm, Sha512, SigningKey};
use serde::{Deserialize, Serialize};

/// This format's number.
pub const FORMAT: u32 = 1;

/// No signature file is longer than this, in bytes. One is about 10 kB;
/// the bound is what lets a reader take one from a file or from the end of
/// a slot without being made to read without end.
pub const LARGEST: usize = 16 * 1024;

/// What kind of file was signed. A signature made for one kind does not
/// pass for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The system image.
    Image,
    /// The version list.
    VersionList,
    /// An add-on bundle.
    AddOn,
    /// The bootable installer. No box takes one: the signature is for people.
    Installer,
}

impl Purpose {
    /// The purpose as a signature file writes it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::VersionList => "version-list",
            Self::AddOn => "add-on",
            Self::Installer => "installer",
        }
    }
}

impl fmt::Display for Purpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The two public keys a signature is checked against: the ones the
/// running image carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keys {
    /// The Ed25519 release key.
    pub ed25519: Vec<u8>,
    /// The ML-DSA-87 release key.
    pub ml_dsa_87: Vec<u8>,
}

impl Keys {
    /// Where the running image keeps them: one file for each algorithm,
    /// named as the algorithm is, holding the key in hexadecimal.
    pub const IN_THE_IMAGE: &'static str = "/etc/pipeos/release-keys";

    /// Reads the two keys from a directory laid out as [`Self::IN_THE_IMAGE`].
    ///
    /// # Errors
    ///
    /// When either file cannot be read or is not a key of its algorithm's
    /// length in hexadecimal.
    pub fn read(directory: &Path) -> io::Result<Self> {
        let key = |algorithm: Algorithm| {
            let path = directory.join(algorithm.name());
            let not_a_key = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} is not an {algorithm} public key in hexadecimal", path.display()),
                )
            };
            let text = std::fs::read_to_string(&path)
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
            from_hex(text.trim_end_matches('\n'))
                .filter(|key| key.len() == algorithm.public_key_len())
                .ok_or_else(not_a_key)
        };
        Ok(Self {
            ed25519: key(Algorithm::Ed25519)?,
            ml_dsa_87: key(Algorithm::MlDsa87)?,
        })
    }

    fn of(&self, algorithm: Algorithm) -> &[u8] {
        match algorithm {
            Algorithm::Ed25519 => &self.ed25519,
            Algorithm::MlDsa87 => &self.ml_dsa_87,
        }
    }
}

/// Why a signature file is not accepted. Each is one of the four rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Rule 1: the bytes are not a signature file in a format this version
    /// reads.
    NotASignatureFile(String),
    /// Rule 1: it was made for another kind of file.
    Purpose {
        /// The purpose it was to be for.
        expected: Purpose,
        /// The purpose it has.
        written: String,
    },
    /// Rule 2: it does not have exactly one signature of each algorithm.
    Signatures(String),
    /// Rule 3: the file is not the one it was made for.
    NotTheFile(&'static str),
    /// Rule 4: a signature does not verify against the key this image
    /// carries for it.
    DoesNotVerify(Algorithm),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotASignatureFile(why) => write!(f, "rule 1: not a signature file this version reads: {why}"),
            Self::Purpose { expected, written } => write!(
                f,
                "rule 1: the signature was made for '{written}', and what is wanted is one for '{expected}'"
            ),
            Self::Signatures(why) => write!(f, "rule 2: it must have one ed25519 and one ml-dsa-87 signature: {why}"),
            Self::NotTheFile(what) => write!(f, "rule 3: the file's {what} is not the one that was signed"),
            Self::DoesNotVerify(algorithm) => write!(
                f,
                "rule 4: the {algorithm} signature does not verify against this version's release key"
            ),
        }
    }
}

impl std::error::Error for Refused {}

#[derive(Deserialize)]
struct FormatOnly {
    format: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    format: u32,
    purpose: String,
    size: u64,
    sha512: String,
    signatures: Vec<WrittenSignature>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenSignature {
    algorithm: String,
    /// A hint for people: never what makes a signature trusted.
    key: String,
    signature: String,
}

/// A signature file that is well formed: rules 1 and 2 hold. Whether it
/// says anything true is [`SignatureFile::check`]'s business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureFile {
    purpose: Purpose,
    size: u64,
    sha512: [u8; 64],
    /// In the order of [`Algorithm::BOTH`].
    signatures: [Vec<u8>; 2],
}

impl SignatureFile {
    /// Reads a signature file that is to be for `expected`.
    ///
    /// # Errors
    ///
    /// When rule 1 or rule 2 does not hold: the format number is not
    /// [`FORMAT`], a field is missing, unknown or not hexadecimal, the
    /// purpose is another, or the signatures are not exactly one of each
    /// algorithm.
    pub fn parse(bytes: &[u8], expected: Purpose) -> Result<Self, Refused> {
        let no = |why: String| Refused::NotASignatureFile(why);
        let format = serde_json::from_slice::<FormatOnly>(bytes)
            .map_err(|e| no(e.to_string()))?
            .format;
        if format != FORMAT {
            return Err(no(format!(
                "its format is {format}, and this version reads format {FORMAT}"
            )));
        }
        let written: Written = serde_json::from_slice(bytes).map_err(|e| no(e.to_string()))?;
        if written.purpose != expected.name() {
            return Err(Refused::Purpose {
                expected,
                written: written.purpose,
            });
        }
        let sha512 = from_hex(&written.sha512)
            .and_then(|bytes| <[u8; 64]>::try_from(bytes).ok())
            .ok_or_else(|| no("its sha512 is not 128 hexadecimal digits".into()))?;

        if written.signatures.len() != 2 {
            return Err(Refused::Signatures(format!("it has {}", written.signatures.len())));
        }
        let mut signatures = [None, None];
        for entry in written.signatures {
            let Some(algorithm) = Algorithm::named(&entry.algorithm) else {
                return Err(Refused::Signatures(format!(
                    "'{}' is not an algorithm this version knows",
                    entry.algorithm
                )));
            };
            let place = &mut signatures[usize::from(algorithm == Algorithm::MlDsa87)];
            if place.is_some() {
                return Err(Refused::Signatures(format!("it has two for {algorithm}")));
            }
            *place = Some(
                from_hex(&entry.signature)
                    .ok_or_else(|| no(format!("the {algorithm} signature is not hexadecimal")))?,
            );
        }
        let [Some(ed25519), Some(ml_dsa_87)] = signatures else {
            // two entries, no algorithm twice, both known: both are there
            return Err(Refused::Signatures("one is missing".into()));
        };
        Ok(Self {
            purpose: expected,
            size: written.size,
            sha512,
            signatures: [ed25519, ml_dsa_87],
        })
    }

    /// The length the signed file has, in bytes: where the file ends when
    /// its signature file is kept straight after it.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Whether a file of this length and SHA-512 is the one that was
    /// signed, by both release keys. The signatures are checked first, so
    /// nothing the signature file says is gone by until both hold.
    ///
    /// # Errors
    ///
    /// When rule 4 does not hold (either signature does not verify against
    /// its key in `keys`), or rule 3 (the length or the SHA-512 differs).
    pub fn check(&self, keys: &Keys, size: u64, sha512: &[u8; 64]) -> Result<(), Refused> {
        let lines = signed_lines(self.purpose, self.size, &self.sha512);
        for (algorithm, signature) in Algorithm::BOTH.into_iter().zip(&self.signatures) {
            if !crypto::verify(algorithm, keys.of(algorithm), lines.as_bytes(), signature) {
                return Err(Refused::DoesNotVerify(algorithm));
            }
        }
        if size != self.size {
            return Err(Refused::NotTheFile("length"));
        }
        if sha512 != &self.sha512 {
            return Err(Refused::NotTheFile("SHA-512"));
        }
        Ok(())
    }
}

/// The text both algorithms sign: four lines, each ending in a newline.
/// Not the file itself, so a large image is read once and the purpose and
/// the length are covered by both signatures.
#[must_use]
pub fn signed_lines(purpose: Purpose, size: u64, sha512: &[u8; 64]) -> String {
    format!("pipeos signature {FORMAT}\n{purpose}\n{size}\n{}\n", hex(sha512))
}

/// Reads a file to its end, once, for its length and SHA-512.
///
/// # Errors
///
/// When the file cannot be read.
pub fn measure(mut file: impl Read) -> io::Result<(u64, [u8; 64])> {
    let mut digest = Sha512::new();
    let mut size = 0u64;
    let mut buffer = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok((size, digest.finish()));
        }
        digest.update(&buffer[..n]);
        size += n as u64;
    }
}

/// Writes the signature file for a file of this length and SHA-512: one
/// line of JSON and a newline. This is the release's side; a box never
/// holds a key that signs.
///
/// # Errors
///
/// When `keys` are not one of each algorithm (as rule 2 would refuse), or
/// the library cannot sign.
pub fn write(purpose: Purpose, size: u64, sha512: &[u8; 64], keys: &[SigningKey; 2]) -> Result<String, String> {
    let lines = signed_lines(purpose, size, sha512);
    let mut signatures = Vec::new();
    for (algorithm, key) in Algorithm::BOTH.into_iter().zip(keys) {
        if key.algorithm() != algorithm {
            return Err(format!(
                "the keys must be an {} key and then an {} key",
                Algorithm::BOTH[0],
                Algorithm::BOTH[1]
            ));
        }
        let signature = key.sign(lines.as_bytes()).map_err(|e| e.to_string())?;
        signatures.push(WrittenSignature {
            algorithm: algorithm.name().into(),
            key: hex(&crypto::sha256(&key.public_key())[..8]),
            signature: hex(&signature),
        });
    }
    let written = Written {
        format: FORMAT,
        purpose: purpose.name().into(),
        size,
        sha512: hex(sha512),
        signatures,
    };
    let mut line = serde_json::to_string(&written).map_err(|e| e.to_string())?;
    line.push('\n');
    Ok(line)
}

/// Bytes as lower-case hexadecimal.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The bytes a text spells in hexadecimal. Lower case only: each value has
/// one spelling.
#[must_use]
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let (pairs, odd) = text.as_bytes().as_chunks::<2>();
    if !odd.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &[u8] = b"an image, as far as this test goes";

    fn signing() -> [SigningKey; 2] {
        [
            SigningKey::from_seed(Algorithm::Ed25519, &[1; 32]).unwrap(),
            SigningKey::from_seed(Algorithm::MlDsa87, &[2; 32]).unwrap(),
        ]
    }

    fn keys() -> Keys {
        let [ed25519, ml_dsa_87] = signing();
        Keys {
            ed25519: ed25519.public_key(),
            ml_dsa_87: ml_dsa_87.public_key(),
        }
    }

    /// The signature file for `FILE` as an image, as JSON to change.
    fn written() -> (serde_json::Value, u64, [u8; 64]) {
        let (size, sha512) = measure(FILE).unwrap();
        let line = write(Purpose::Image, size, &sha512, &signing()).unwrap();
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1, "one line");
        (serde_json::from_str(&line).unwrap(), size, sha512)
    }

    fn accept(json: &serde_json::Value, size: u64, sha512: &[u8; 64]) -> Result<(), Refused> {
        SignatureFile::parse(json.to_string().as_bytes(), Purpose::Image)?.check(&keys(), size, sha512)
    }

    #[test]
    fn what_is_written_here_is_accepted_and_signs_the_four_lines() {
        let (json, size, sha512) = written();
        assert_eq!(accept(&json, size, &sha512), Ok(()));
        assert_eq!(
            signed_lines(Purpose::Image, 34, &sha512),
            format!("pipeos signature 1\nimage\n34\n{}\n", json["sha512"].as_str().unwrap())
        );
        // the key hint is the first 16 hexadecimal digits of the key's SHA-256
        assert_eq!(json["signatures"][0]["key"], hex(&crypto::sha256(&keys().ed25519)[..8]));
    }

    #[test]
    fn either_signature_wrong_or_missing_is_refused() {
        for (at, algorithm) in Algorithm::BOTH.into_iter().enumerate() {
            let (mut json, size, sha512) = written();
            let good = json["signatures"][at]["signature"].as_str().unwrap().to_owned();
            let flipped = if good.starts_with('0') { "1" } else { "0" };
            json["signatures"][at]["signature"] = format!("{flipped}{}", &good[1..]).into();
            assert_eq!(accept(&json, size, &sha512), Err(Refused::DoesNotVerify(algorithm)));

            json["signatures"].as_array_mut().unwrap().remove(at);
            assert!(matches!(accept(&json, size, &sha512), Err(Refused::Signatures(_))));
        }
    }

    #[test]
    fn a_signature_by_another_key_is_refused() {
        let (json, size, sha512) = written();
        let read = SignatureFile::parse(json.to_string().as_bytes(), Purpose::Image).unwrap();
        let mut other = keys();
        other.ml_dsa_87 = SigningKey::from_seed(Algorithm::MlDsa87, &[3; 32])
            .unwrap()
            .public_key();
        assert_eq!(
            read.check(&other, size, &sha512),
            Err(Refused::DoesNotVerify(Algorithm::MlDsa87))
        );
    }

    #[test]
    fn the_signatures_are_exactly_one_of_each_algorithm() {
        let (json, size, sha512) = written();
        let with = |change: &dyn Fn(&mut Vec<serde_json::Value>)| {
            let mut json = json.clone();
            change(json["signatures"].as_array_mut().unwrap());
            accept(&json, size, &sha512)
        };
        // a third, the same one twice, and one this version does not know
        assert!(matches!(
            with(&|all| all.push(all[0].clone())),
            Err(Refused::Signatures(_))
        ));
        assert!(matches!(
            with(&|all| all[1] = all[0].clone()),
            Err(Refused::Signatures(_))
        ));
        assert!(matches!(
            with(&|all| all[1]["algorithm"] = "ml-dsa-44".into()),
            Err(Refused::Signatures(_))
        ));
    }

    #[test]
    fn a_signature_that_does_not_name_its_algorithm_or_a_file_its_format_is_refused() {
        let (json, size, sha512) = written();
        let mut unnamed = json.clone();
        unnamed["signatures"][1].as_object_mut().unwrap().remove("algorithm");
        assert!(matches!(
            accept(&unnamed, size, &sha512),
            Err(Refused::NotASignatureFile(_))
        ));
        let mut no_format = json;
        no_format.as_object_mut().unwrap().remove("format");
        assert!(matches!(
            accept(&no_format, size, &sha512),
            Err(Refused::NotASignatureFile(_))
        ));
    }

    #[test]
    fn a_signature_for_another_purpose_does_not_pass_even_relabelled() {
        let (size, sha512) = measure(FILE).unwrap();
        let line = write(Purpose::VersionList, size, &sha512, &signing()).unwrap();
        assert!(matches!(
            SignatureFile::parse(line.as_bytes(), Purpose::Image),
            Err(Refused::Purpose { .. })
        ));
        let mut json: serde_json::Value = serde_json::from_str(&line).unwrap();
        json["purpose"] = "image".into();
        assert_eq!(
            accept(&json, size, &sha512),
            Err(Refused::DoesNotVerify(Algorithm::Ed25519))
        );
    }

    #[test]
    fn another_file_is_refused_and_so_is_another_format() {
        let (mut json, size, sha512) = written();
        assert_eq!(accept(&json, size + 1, &sha512), Err(Refused::NotTheFile("length")));
        let (_, other) = measure(&FILE[1..]).unwrap();
        assert_eq!(accept(&json, size, &other), Err(Refused::NotTheFile("SHA-512")));
        // a signature file that says another length was signed does not verify
        json["size"] = (size + 1).into();
        assert_eq!(
            accept(&json, size + 1, &sha512),
            Err(Refused::DoesNotVerify(Algorithm::Ed25519))
        );

        json["format"] = 2.into();
        let refused = accept(&json, size, &sha512).unwrap_err();
        assert!(refused.to_string().starts_with("rule 1: "), "{refused}");
    }
}
