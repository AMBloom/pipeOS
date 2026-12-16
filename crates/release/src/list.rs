//! The version list: which releases a box may be offered.
//!
//! A release is withdrawn by taking it off the list. An older copy of the
//! list still names it, so the list says how new it is: it carries a number
//! that only goes up and a date after which it is stale
//! (`docs/boot-and-update.md` section 5, #382, #456). This module reads a
//! list and decides whether a box may use it. Whether the list is genuine
//! is the signature's business, checked before this is called.
//!
//! The list is one JSON object:
//!
//! ```text
//! {"format":1,"number":12,"signed":"2027-03-02","stale-after":"2027-05-31",
//!  "versions":[{"version":"2027.03","size":231078912,"sha512":"…"}]}
//! ```

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Version;

/// The format number this code reads.
const FORMAT: u32 = 1;

/// How many days a list is good for (Sam, 2026-12-11). It is signed again
/// each month, so two months may be missed.
const GOOD_FOR: u64 = 90;

/// A day, as the list writes it: `2027-03-02`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day {
    year: u16,
    month: u8,
    day: u8,
}

impl Day {
    /// Reads `2027-03-02`. The day must exist.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let digits = |part: &str, len: usize| {
            (part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit())).then(|| part.parse::<u16>().ok())?
        };
        let mut parts = text.split('-');
        let year = digits(parts.next()?, 4)?;
        let month = u8::try_from(digits(parts.next()?, 2)?).ok()?;
        let day = u8::try_from(digits(parts.next()?, 2)?).ok()?;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let length = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        (parts.next().is_none() && year >= 2000 && (1..=length).contains(&day)).then_some(Day { year, month, day })
    }

    /// The day that `seconds` after the start of 1970 (UTC) falls on, which
    /// is how a clock gives the time.
    #[must_use]
    pub fn from_clock(seconds: u64) -> Self {
        // days since 1970-01-01 to a date, by the usual arithmetic on
        // 400-year eras that begin on 1 March
        let days = seconds / 86400 + 719_468;
        let era = days / 146_097;
        let of_era = days % 146_097;
        let year_of_era = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted = (5 * of_year + 2) / 153;
        let day = of_year - (153 * shifted + 2) / 5 + 1;
        let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
        let year = year_of_era + era * 400 + u64::from(month <= 2);
        Day {
            year: u16::try_from(year).unwrap_or(u16::MAX),
            month: month as u8,
            day: day as u8,
        }
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// One release on the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its version.
    pub version: Version,
    /// The length of its image, in bytes.
    pub size: u64,
    /// The SHA-512 of its image, in hexadecimal.
    pub sha512: String,
}

/// A version list that has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionList {
    /// The number that only goes up.
    pub number: u64,
    /// The day it was signed.
    pub signed: Day,
    /// The last day it may be used.
    pub stale_after: Day,
    /// The releases, oldest first.
    pub versions: Vec<Entry>,
}

/// Why a list is not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The bytes are not a version list this code reads.
    NotAList(String),
    /// The list is older than one this box has already accepted.
    Older {
        /// This list's number.
        number: u64,
        /// The highest number the box has accepted.
        accepted: u64,
    },
    /// The list's last day has passed.
    Stale {
        /// That day.
        since: Day,
    },
    /// The list says it was signed on a day that has not come: this box's
    /// clock is behind, and by its clock no list can be judged stale.
    FromTheFuture {
        /// The day the list was signed.
        signed: Day,
    },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NotAList(why) => write!(f, "not a version list: {why}"),
            Refused::Older { number, accepted } => write!(
                f,
                "the version list is number {number}, and this box has already accepted number {accepted}"
            ),
            Refused::Stale { since } => write!(f, "the version list is out of date: it was good until {since}"),
            Refused::FromTheFuture { signed } => write!(
                f,
                "the version list was signed on {signed}, which this box's clock says has not come"
            ),
        }
    }
}

impl std::error::Error for Refused {}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Written {
    format: u32,
    number: u64,
    signed: String,
    stale_after: String,
    versions: Vec<WrittenEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenEntry {
    version: String,
    size: u64,
    sha512: String,
}

impl VersionList {
    /// Reads a list.
    ///
    /// # Errors
    ///
    /// When the bytes are not a list in the format this code reads: an
    /// unknown format number or field, a day that does not exist, a version
    /// that is not one, a version named twice, or versions out of order.
    pub fn parse(bytes: &[u8]) -> Result<Self, Refused> {
        let no = |why: &str| Refused::NotAList(why.into());
        let written: Written = serde_json::from_slice(bytes).map_err(|e| Refused::NotAList(e.to_string()))?;
        if written.format != FORMAT {
            return Err(no("its format number is not one this version reads"));
        }
        let signed = Day::parse(&written.signed).ok_or_else(|| no("the day it was signed is not a day"))?;
        let stale_after = Day::parse(&written.stale_after).ok_or_else(|| no("its last day is not a day"))?;
        if stale_after < signed {
            return Err(no("its last day is before the day it was signed"));
        }
        let mut versions = Vec::with_capacity(written.versions.len());
        for entry in written.versions {
            let version: Version = entry
                .version
                .parse()
                .map_err(|_| no("it names a version that is not one"))?;
            let hex = entry.sha512.len() == 128 && entry.sha512.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !hex || entry.size == 0 {
                return Err(no("a release's size or SHA-512 is not one"));
            }
            versions.push(Entry {
                version,
                size: entry.size,
                sha512: entry.sha512,
            });
        }
        if !versions.is_sorted_by(|a, b| a.version < b.version) {
            return Err(no("its versions are not in order, each once"));
        }
        Ok(VersionList {
            number: written.number,
            signed,
            stale_after,
            versions,
        })
    }

    /// The list that follows `previous`, signed now, `seconds` after the
    /// start of 1970: the same versions, the next number, and good for
    /// [`GOOD_FOR`] days. With no `previous` it is the first.
    #[must_use]
    pub fn following(previous: Option<&Self>, seconds: u64) -> Self {
        VersionList {
            number: previous.map_or(1, |list| list.number + 1),
            signed: Day::from_clock(seconds),
            stale_after: Day::from_clock(seconds + GOOD_FOR * 86400),
            versions: previous.map_or_else(Vec::new, |list| list.versions.clone()),
        }
    }

    /// Puts a release on the list, in its place.
    ///
    /// # Errors
    ///
    /// When that version is there already: a release does not change.
    pub fn add(&mut self, entry: Entry) -> Result<(), String> {
        match self
            .versions
            .binary_search_by(|there| there.version.cmp(&entry.version))
        {
            Ok(_) => Err(format!("{} is on the list already", entry.version)),
            Err(place) => {
                self.versions.insert(place, entry);
                Ok(())
            }
        }
    }

    /// Takes a release off the list.
    ///
    /// # Errors
    ///
    /// When it is not on it.
    pub fn withdraw(&mut self, version: Version) -> Result<(), String> {
        let before = self.versions.len();
        self.versions.retain(|entry| entry.version != version);
        if self.versions.len() == before {
            return Err(format!("{version} is not on the list"));
        }
        Ok(())
    }

    /// The list as [`VersionList::parse`] reads it.
    ///
    /// # Errors
    ///
    /// When it cannot be written as JSON, which nothing in it can cause.
    pub fn write(&self) -> Result<String, String> {
        let written = Written {
            format: FORMAT,
            number: self.number,
            signed: self.signed.to_string(),
            stale_after: self.stale_after.to_string(),
            versions: self
                .versions
                .iter()
                .map(|entry| WrittenEntry {
                    version: entry.version.to_string(),
                    size: entry.size,
                    sha512: entry.sha512.clone(),
                })
                .collect(),
        };
        serde_json::to_string(&written)
            .map(|line| line + "\n")
            .map_err(|e| e.to_string())
    }

    /// Whether a box that has accepted lists up to number `accepted` may
    /// use this one on the day `today`.
    ///
    /// The same number again is accepted: it is the same list. A lower
    /// number never is, however well it is signed.
    ///
    /// # Errors
    ///
    /// Says which rule the list fails.
    pub fn usable(&self, accepted: u64, today: Day) -> Result<(), Refused> {
        if self.number < accepted {
            return Err(Refused::Older {
                number: self.number,
                accepted,
            });
        }
        if today > self.stale_after {
            return Err(Refused::Stale {
                since: self.stale_after,
            });
        }
        if today < self.signed {
            return Err(Refused::FromTheFuture { signed: self.signed });
        }
        Ok(())
    }

    /// The release for `version`, if the list names it. A version that is
    /// not on the list has been withdrawn, or never was a release.
    #[must_use]
    pub fn release(&self, version: Version) -> Option<&Entry> {
        self.versions.iter().find(|entry| entry.version == version)
    }

    /// The releases newer than `running`, oldest first.
    pub fn newer_than(&self, running: Version) -> impl Iterator<Item = &Entry> {
        self.versions.iter().filter(move |entry| entry.version > running)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Day {
        Day::parse(text).unwrap()
    }

    fn list(number: u64, versions: &[&str]) -> Vec<u8> {
        let entries: Vec<String> = versions
            .iter()
            .map(|version| {
                format!(
                    r#"{{"version":"{version}","size":1024,"sha512":"{}"}}"#,
                    "ab".repeat(64)
                )
            })
            .collect();
        format!(
            r#"{{"format":1,"number":{number},"signed":"2027-03-02","stale-after":"2027-05-31","versions":[{}]}}"#,
            entries.join(",")
        )
        .into_bytes()
    }

    #[test]
    fn a_list_is_read() {
        let read = VersionList::parse(&list(12, &["2027.03", "2027.03.1", "2027.04"])).unwrap();
        assert_eq!(
            (read.number, read.signed, read.stale_after),
            (12, day("2027-03-02"), day("2027-05-31"))
        );
        assert_eq!(read.versions.len(), 3);
        assert_eq!(read.release("2027.03.1".parse().unwrap()).unwrap().size, 1024);
        assert!(read.release("2027.05".parse().unwrap()).is_none());
        let newer: Vec<String> = read
            .newer_than("2027.03".parse().unwrap())
            .map(|e| e.version.to_string())
            .collect();
        assert_eq!(newer, ["2027.03.1", "2027.04"]);
    }

    #[test]
    fn an_older_list_is_refused_however_it_is_signed() {
        let read = VersionList::parse(&list(12, &["2027.03"])).unwrap();
        let today = day("2027-03-10");
        assert_eq!(read.usable(11, today), Ok(()));
        assert_eq!(read.usable(12, today), Ok(()));
        assert_eq!(
            read.usable(13, today),
            Err(Refused::Older {
                number: 12,
                accepted: 13
            })
        );
    }

    #[test]
    fn a_list_is_good_through_its_last_day_and_not_after() {
        let read = VersionList::parse(&list(12, &["2027.03"])).unwrap();
        assert_eq!(read.usable(0, day("2027-05-31")), Ok(()));
        assert_eq!(
            read.usable(0, day("2027-06-01")),
            Err(Refused::Stale {
                since: day("2027-05-31")
            })
        );
        assert_eq!(read.usable(0, day("2027-03-02")), Ok(()));
        assert_eq!(
            read.usable(0, day("2027-03-01")),
            Err(Refused::FromTheFuture {
                signed: day("2027-03-02")
            })
        );
    }

    #[test]
    fn what_is_not_a_list_is_not_read() {
        let good = String::from_utf8(list(1, &["2027.03"])).unwrap();
        for (from, to) in [
            (r#""format":1"#, r#""format":2"#),
            (r#""number":1"#, r#""number":-1"#),
            (r#""number":1"#, r#""number":1,"more":true"#),
            ("2027-03-02", "2027-02-30"),
            ("2027-03-02", "2027-3-2"),
            ("2027-05-31", "2027-03-01"),
            ("2027.03", "2027.3"),
            (r#""size":1024"#, r#""size":0"#),
            ("abab", "ABab"),
            ("abab", "ab"),
        ] {
            assert!(good.contains(from), "{from}");
            let bad = good.replacen(from, to, 1);
            assert!(
                matches!(VersionList::parse(bad.as_bytes()), Err(Refused::NotAList(_))),
                "{to}"
            );
        }
        assert!(VersionList::parse(b"").is_err());
        assert!(VersionList::parse(&list(1, &["2027.04", "2027.03"])).is_err());
        assert!(VersionList::parse(&list(1, &["2027.03", "2027.03"])).is_err());
        // a list with no release on it is a list: everything was withdrawn
        assert!(VersionList::parse(&list(1, &[])).unwrap().versions.is_empty());
    }

    #[test]
    fn a_clock_gives_the_day() {
        assert_eq!(Day::from_clock(0).to_string(), "1970-01-01");
        assert_eq!(Day::from_clock(1_797_033_600).to_string(), "2026-12-12");
        assert_eq!(Day::from_clock(1_797_033_599).to_string(), "2026-12-11");
        assert_eq!(Day::from_clock(1_709_164_800).to_string(), "2024-02-29");
        assert_eq!(Day::from_clock(1_709_251_200).to_string(), "2024-03-01");
        assert_eq!(Day::from_clock(951_782_400).to_string(), "2000-02-29");
    }

    #[test]
    fn days_compare_in_order_and_only_real_days_are_read() {
        assert!(day("2027-03-02") < day("2027-03-10"));
        assert!(day("2027-12-31") < day("2028-01-01"));
        assert!(Day::parse("2028-02-29").is_some());
        for bad in [
            "2027-02-29",
            "2027-13-01",
            "2027-00-10",
            "2027-04-31",
            "1999-01-01",
            "2027-03-02T00:00",
            "",
        ] {
            assert!(Day::parse(bad).is_none(), "{bad}");
        }
    }
}
