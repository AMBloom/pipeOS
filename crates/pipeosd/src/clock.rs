//! The box's clock: what it says, when it was last set, and whether it can
//! be right (#525).
//!
//! `chronyd` keeps it right where there is internet. Where there is none, or
//! the machine's battery is flat, somebody must notice: schedules run by this
//! clock and version lists are judged by it.
//!
//! A wrong clock is **not** a failed health check. That verdict decides
//! whether an update is kept, and a flat battery is not the update's fault.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use release::list::Day;

use crate::offers;

/// In the state directory, the second the clock was last set. It is not a
/// part of the saved state: going back to an older version must not take it
/// back too.
const LAST_SET: &str = "clock-set";

/// Seconds since 1970-01-01, UTC.
pub type Seconds = u64;

/// What is known about the clock.
#[derive(Debug, PartialEq, Eq)]
pub struct Clock {
    /// What it says now.
    pub now: Seconds,
    /// When it was last set, by a time server or by somebody.
    pub last_set: Option<Seconds>,
    /// Why it cannot be right, if it cannot.
    pub wrong: Option<String>,
}

/// Looks at the clock. When a time server has set it since, that is saved in
/// `state_dir`, for a start without one.
pub fn look(state_dir: &Path) -> Clock {
    let now = now();
    let saved = saved(state_dir);
    let last_set = match from_a_server().filter(|set| *set <= now) {
        Some(set) => {
            // not every few minutes: the stick should last
            if saved.is_none_or(|saved| saved.abs_diff(set) >= 3600) {
                save(state_dir, set);
            }
            Some(set)
        }
        None => saved,
    };
    Clock {
        now,
        last_set,
        wrong: wrong(now, built(), last_set, offers::signed(state_dir)).map(Into::into),
    }
}

/// Sets the clock, and the machine's own, which keeps the time while the box
/// is off.
pub fn set(state_dir: &Path, to: Seconds) -> Result<(), String> {
    if to < built() {
        return Err("that time is before this version of pipeOS was made".into());
    }
    run("date", &["-u", "-s", &format!("@{to}")]).map_err(|e| format!("the clock could not be set: {e}"))?;
    save(state_dir, to);
    run("hwclock", &["--systohc", "--utc"])
        .map_err(|e| format!("the clock is set until the box is switched off, but the machine's own is not: {e}"))
}

/// Why the clock cannot be right, if it cannot: it is before a moment that
/// is known to have been.
fn wrong(now: Seconds, built: Seconds, last_set: Option<Seconds>, list: Option<Day>) -> Option<&'static str> {
    if now < built {
        Some("it is before this version of pipeOS was made")
    } else if last_set.is_some_and(|set| now < set) {
        Some("it is before the time it was last set")
    } else if list.is_some_and(|signed| Day::from_clock(now) < signed) {
        Some("it is before the day the newest version list was signed")
    } else {
        None
    }
}

/// When this version was made: every file in the image carries the time of
/// the commit it was built from.
pub fn built() -> Seconds {
    std::env::current_exe()
        .and_then(fs::metadata)
        .and_then(|about| about.modified())
        .map_or(0, seconds)
}

/// What the clock says.
pub fn now() -> Seconds {
    seconds(SystemTime::now())
}

fn seconds(time: SystemTime) -> Seconds {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(LAST_SET)
}

fn saved(state_dir: &Path) -> Option<Seconds> {
    fs::read_to_string(file(state_dir)).ok()?.trim().parse().ok()
}

fn save(state_dir: &Path, set: Seconds) {
    let beside = file(state_dir).with_extension("new");
    let saved = fs::write(&beside, format!("{set}\n")).and_then(|()| fs::rename(&beside, file(state_dir)));
    if let Err(e) = saved {
        eprintln!("pipeosd: when the clock was set could not be saved: {e}");
    }
}

/// When a time server last set the clock in this start; `None` if none has.
fn from_a_server() -> Option<Seconds> {
    let said = Command::new("chronyc").args(["-c", "tracking"]).output().ok()?;
    set_in(&String::from_utf8(said.stdout).ok()?)
}

/// The time in what `chronyc -c tracking` prints: the fourth of its fields,
/// and only if the last does not say that there is no time yet.
fn set_in(line: &str) -> Option<Seconds> {
    let fields: Vec<&str> = line.trim().split(',').collect();
    if fields.len() < 5 || *fields.last()? == "Not synchronised" {
        return None;
    }
    fields[3].split('.').next()?.parse().ok().filter(|set| *set > 0)
}

fn run(program: &str, arguments: &[&str]) -> io::Result<()> {
    let ran = Command::new(program).args(arguments).output()?;
    if ran.status.success() {
        return Ok(());
    }
    Err(io::Error::other(String::from_utf8_lossy(&ran.stderr).trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_before_a_moment_that_has_been_is_wrong() {
        assert!(wrong(200, 100, Some(150), Day::parse("2000-01-01")).is_some());
        assert_eq!(wrong(200, 100, Some(150), None), None);
        assert_eq!(wrong(200, 100, None, None), None);
        assert!(wrong(99, 100, None, None).is_some());
        assert!(wrong(120, 100, Some(150), None).is_some());
    }

    #[test]
    fn only_a_server_that_answered_has_set_the_clock() {
        let set = "C0A84D02,192.168.77.2,2,1950000007.123456789,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,2.0,Normal\n";
        assert_eq!(set_in(set), Some(1_950_000_007));
        let not = "00000000,,0,0.000000000,0.0,0.0,0.0,0.0,0.0,0.0,1.0,1.0,0.0,Not synchronised\n";
        assert_eq!(set_in(not), None);
        assert_eq!(set_in("506 Cannot talk to daemon\n"), None);
    }
}
