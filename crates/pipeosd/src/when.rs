//! When a job runs: days and a time in somebody's own time zone (#386).
//! "Fridays at four" stays at four when the clocks change.
//!
//! The rules of each zone are read from the files every Linux system has
//! (RFC 9636), which the image brings as `tzdata`.

use std::path::{Path, PathBuf};

use door::When;

/// Where those files are.
pub const ZONES: &str = "/usr/share/zoneinfo";

const DAY: i64 = 86_400;

/// A time zone: how far it was from UTC, and since when.
pub struct Zone {
    first: i64,
    changes: Vec<(i64, i64)>,
}

impl Zone {
    /// Reads a zone, such as `Europe/London`.
    pub fn named(name: &str, zones: &Path) -> Result<Self, String> {
        let plain = |c: char| c.is_ascii_alphanumeric() || "/_+-".contains(c);
        if name.is_empty() || name.starts_with('/') || name.len() > 64 || !name.chars().all(plain) {
            return Err("that is not a time zone".into());
        }
        let file: PathBuf = zones.join(name);
        let bytes = std::fs::read(file).map_err(|_| format!("this box does not know the time zone {name}"))?;
        Self::read(&bytes).ok_or_else(|| format!("the rules of the time zone {name} cannot be read"))
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        // a first part with short numbers, for old programs, then the same
        // again with long ones
        let (_, rest) = part(bytes, 4)?;
        let (zone, rest) = part(rest, 8)?;
        // then a rule for the years after those that are written out. They
        // are written out until 2037; a file without them is not guessed at
        let rule = std::str::from_utf8(rest).ok()?.trim();
        let until = zone.changes.last().map_or(0, |last| last.0);
        (!rule.contains(',') || until > 2_000_000_000).then_some(zone)
    }

    /// How far from UTC it is at a moment, in seconds.
    fn offset(&self, at: i64) -> i64 {
        let later = self.changes.partition_point(|change| change.0 <= at);
        later.checked_sub(1).map_or(self.first, |index| self.changes[index].1)
    }

    /// The moment at which clocks there say this. If they say it twice, the
    /// first; if they skip it, as long after the skip as it would have been.
    fn moment(&self, says: i64) -> i64 {
        let (before, after) = (self.offset(says - DAY), self.offset(says + DAY));
        [says - before, says - after]
            .into_iter()
            .filter(|at| at + self.offset(*at) == says)
            .min()
            .unwrap_or(says - before)
    }

    /// What clocks there say at a moment, such as `Fri 2026-12-18 16:00`.
    pub fn says(&self, at: u64) -> String {
        let says = signed(at) + self.offset(signed(at));
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let name = names[usize::from(weekday(says.div_euclid(DAY)))];
        let day = release::list::Day::from_clock(u64::try_from(says).unwrap_or(0));
        format!("{name} {day} {:02}:{:02}", says / 3600 % 24, says / 60 % 60)
    }
}

/// One of the two parts of a file, and what follows it.
fn part(bytes: &[u8], wide: usize) -> Option<(Zone, &[u8])> {
    if !bytes.starts_with(b"TZif") {
        return None;
    }
    let count = |index: usize| {
        let at = 20 + 4 * index;
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let (utc, standard, leaps, times, kinds, letters) =
        (count(0)?, count(1)?, count(2)?, count(3)?, count(4)?, count(5)?);
    let mut rest = bytes.get(44..)?;
    let mut take = |length: usize| {
        let (taken, after) = rest.split_at_checked(length)?;
        rest = after;
        Some(taken)
    };
    let (moments, which, rules) = (take(times * wide)?, take(times)?, take(kinds * 6)?);
    take(letters + leaps * (wide + 4) + standard + utc)?;
    let offset = |kind: usize| {
        let rule = rules.get(kind * 6..kind * 6 + 4)?;
        Some(i64::from(i32::from_be_bytes(rule.try_into().ok()?)))
    };
    let changes = moments
        .chunks_exact(wide)
        .zip(which)
        .map(|(moment, kind)| {
            let moment = match wide {
                8 => i64::from_be_bytes(moment.try_into().ok()?),
                _ => i64::from(i32::from_be_bytes(moment.try_into().ok()?)),
            };
            Some((moment, offset(usize::from(*kind))?))
        })
        .collect::<Option<Vec<_>>>()?;
    let first = offset(0)?;
    Some((Zone { first, changes }, rest))
}

fn signed(at: u64) -> i64 {
    // a clock that is past the year 10000 is wrong anyway
    i64::try_from(at).unwrap_or(0).min(253_402_300_799)
}

/// 0 for Monday. 1970 began on a Thursday.
fn weekday(day: i64) -> u8 {
    u8::try_from((day + 3).rem_euclid(7)).unwrap_or(0)
}

/// Whether there is such a time.
pub fn check(when: &When, zones: &Path) -> Result<(), String> {
    if when.days.is_empty() || when.days.iter().any(|day| *day > 6) {
        return Err("choose at least one day".into());
    }
    if when.hour > 23 || when.minute > 59 {
        return Err("that is not a time of day".into());
    }
    Zone::named(&when.zone, zones).map(drop)
}

/// The last moment it was time at or before `now`, and the first after it.
pub fn around(when: &When, zone: &Zone, now: u64) -> (Option<u64>, Option<u64>) {
    let now = signed(now);
    let today = (now + zone.offset(now)).div_euclid(DAY);
    let time = i64::from(when.hour) * 3600 + i64::from(when.minute) * 60;
    let moments = (today - 8..=today + 8)
        .filter(|day| when.days.contains(&weekday(*day)))
        .map(|day| zone.moment(day * DAY + time));
    let (past, coming): (Vec<i64>, Vec<i64>) = moments.partition(|at| *at <= now);
    let whole = |at: Option<i64>| at.and_then(|at| u64::try_from(at).ok());
    (whole(past.into_iter().max()), whole(coming.into_iter().min()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(days: &[u8], hour: u8, minute: u8) -> When {
        When {
            days: days.to_vec(),
            hour,
            minute,
            zone: "Europe/London".into(),
        }
    }

    #[test]
    fn a_time_stays_the_same_local_time_when_the_clocks_change() {
        let zone = Zone::named("Europe/London", Path::new(ZONES)).unwrap();
        // Friday 2027-03-26 12:00 UTC; the clocks go forward on the Sunday
        let friday = 1_806_062_400;
        let when = at(&[0, 4], 16, 0);
        let (_, next) = around(&when, &zone, friday);
        assert_eq!(next, Some(friday + 4 * 3600));
        let (last, after) = around(&when, &zone, friday + 4 * 3600);
        assert_eq!(last, next, "at the very moment it is time");
        assert_eq!(after, Some(friday + 3 * 86_400 + 3 * 3600), "an hour earlier by UTC");
        assert_eq!(zone.says(after.unwrap()), "Mon 2027-03-29 16:00");
    }

    #[test]
    fn a_time_that_is_skipped_or_comes_twice_runs_once() {
        let zone = Zone::named("Europe/London", Path::new(ZONES)).unwrap();
        // 01:30 does not exist on Sunday 2027-03-28
        let sunday = 1_806_192_000;
        let (_, next) = around(&at(&[6], 1, 30), &zone, sunday);
        assert_eq!(zone.says(next.unwrap()), "Sun 2027-03-28 02:30");
        // and comes twice on Sunday 2027-10-31
        let sunday = 1_824_940_800;
        let (_, next) = around(&at(&[6], 1, 30), &zone, sunday);
        assert_eq!(next, Some(sunday + 1800), "the first of the two");
        let (_, later) = around(&at(&[6], 1, 30), &zone, next.unwrap());
        assert_eq!(zone.says(later.unwrap()), "Sun 2027-11-07 01:30");
    }

    #[test]
    fn what_is_no_time_or_no_zone_is_refused() {
        let zones = Path::new(ZONES);
        assert!(check(&at(&[4], 16, 0), zones).is_ok());
        assert!(check(&at(&[], 16, 0), zones).is_err());
        assert!(check(&at(&[4], 24, 0), zones).is_err());
        for zone in ["", "/etc/passwd", "../../../etc/passwd", "Europe/Nowhere", "Europe"] {
            let when = When {
                zone: zone.into(),
                ..at(&[4], 16, 0)
            };
            assert!(check(&when, zones).is_err(), "{zone}");
        }
    }
}
