//! What a release is called.
//!
//! A release has a version number: the year and month it was made, as
//! `2027.03`, and a fix to it adds a third number, as `2027.03.1`. Each
//! version has exactly one spelling, so two can be compared as text is
//! never the question: they are compared as numbers, by [`Version`]'s
//! ordering. A release may also carry a name for people, such as W27; the
//! name is never compared.
//!
//! The number comes from the release's tag (`v2027.03`) and is given to the
//! build as `PIPEOS_VERSION`. A build made any other way has no version and
//! calls itself [`UNRELEASED`]. `Cargo.toml` stays at `0.0.0`: nothing reads
//! it.

pub mod cpio;
pub mod grubenv;
pub mod list;
pub mod signature;

use std::fmt;
use std::str::FromStr;

/// What a build that is not a release calls itself.
pub const UNRELEASED: &str = "unreleased";

/// The version number of a release. Later releases compare greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    year: u16,
    month: u8,
    fix: u16,
}

/// The text was not a version number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAVersion(String);

impl fmt::Display for NotAVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "'{}' is not a version number (expected 2027.03 or 2027.03.1)",
            self.0
        )
    }
}

impl std::error::Error for NotAVersion {}

impl Version {
    /// Reads a release tag, which is the version number after a `v`.
    ///
    /// # Errors
    ///
    /// When the tag does not start with `v` or the rest is not a version
    /// number.
    pub fn from_tag(tag: &str) -> Result<Self, NotAVersion> {
        tag.strip_prefix('v').ok_or_else(|| NotAVersion(tag.into()))?.parse()
    }

    /// The version this program was built as, or `None` for a build that is
    /// not a release.
    #[must_use]
    pub fn built_as() -> Option<Self> {
        option_env!("PIPEOS_VERSION").and_then(|text| text.parse().ok())
    }

    /// The version this program was built as, in words: the number, or
    /// [`UNRELEASED`].
    #[must_use]
    pub fn built_as_text() -> String {
        Self::built_as().map_or_else(|| UNRELEASED.into(), |version| version.to_string())
    }
}

/// Reads a run of digits of an exact length (or any length when `len` is 0)
/// with no sign, no spaces and, for a free length, no leading zero.
fn digits(text: &str, len: usize) -> Option<u16> {
    let fits = if len == 0 {
        !text.is_empty() && !text.starts_with('0')
    } else {
        text.len() == len
    };
    if fits && text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

impl FromStr for Version {
    type Err = NotAVersion;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || NotAVersion(text.into());
        let mut parts = text.split('.');
        let year = parts.next().and_then(|p| digits(p, 4)).ok_or_else(bad)?;
        let month = parts.next().and_then(|p| digits(p, 2)).ok_or_else(bad)?;
        // no third number means no fix; a written fix starts at 1, so that
        // 2027.03 has one spelling
        let fix = match parts.next() {
            None => 0,
            Some(p) => digits(p, 0).ok_or_else(bad)?,
        };
        let month = u8::try_from(month).map_err(|_| bad())?;
        if parts.next().is_some() || year < 2000 || !(1..=12).contains(&month) {
            return Err(bad());
        }
        Ok(Self { year, month, fix })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:02}", self.year, self.month)?;
        if self.fix > 0 {
            write!(f, ".{}", self.fix)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn a_version_reads_and_writes_the_same() {
        for text in ["2027.03", "2027.03.1", "2027.12", "2031.01.12"] {
            assert_eq!(v(text).to_string(), text);
        }
    }

    #[test]
    fn later_releases_compare_greater() {
        // in order, oldest first; as text, 2027.03.10 would sort before
        // 2027.03.2 and 2027.10 is where text and numbers still agree
        let order = [
            "2027.03",
            "2027.03.1",
            "2027.03.2",
            "2027.03.10",
            "2027.04",
            "2027.10",
            "2028.01",
        ];
        for (i, older) in order.iter().enumerate() {
            assert_eq!(v(older), v(older));
            for newer in &order[i + 1..] {
                assert!(v(older) < v(newer), "{older} should be older than {newer}");
                assert!(v(newer) > v(older));
            }
        }
    }

    #[test]
    fn each_version_has_one_spelling() {
        for text in [
            "",
            "2027",
            "2027.3",
            "2027.003",
            "27.03",
            "2027.00",
            "2027.13",
            "2027.03.0",
            "2027.03.01",
            "2027.03.1.1",
            "2027.03.",
            "2027.03-rc1",
            "v2027.03",
            " 2027.03",
            "2027.03\n",
            "+2027.03",
            "1999.03",
            "2027.03.70000",
            "0.0.0",
        ] {
            assert!(text.parse::<Version>().is_err(), "'{text}' was accepted");
        }
    }

    #[test]
    fn a_tag_is_the_version_after_a_v() {
        assert_eq!(Version::from_tag("v2027.03.1").unwrap(), v("2027.03.1"));
        for tag in ["2027.03", "V2027.03", "vv2027.03", "v", "repo-2026.10.16-19c634b"] {
            assert!(Version::from_tag(tag).is_err(), "'{tag}' was accepted");
        }
    }

    #[test]
    fn the_error_names_what_was_given() {
        let said = "2027.3".parse::<Version>().unwrap_err().to_string();
        assert!(said.contains("'2027.3'"), "{said}");
    }
}
