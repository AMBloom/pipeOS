//! The health verdict: a list of checks and one answer.
//!
//! The answer is pass, or fail with the first check on the list that did not
//! pass and why. It always arrives within the time limit: a check that has
//! not finished by then has failed. This is the verdict an update is kept or
//! rejected on (`docs/boot-and-update.md` section 5), and the full health
//! check adds checks to this list instead of making a second verdict (#437).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use door::{Request, Response, Verdict};

/// One thing that must be true of a healthy box.
pub struct Check {
    /// What is checked, in a few plain words; it is shown when it fails.
    pub name: &'static str,
    /// Makes the check. `Err` carries why it failed.
    pub run: Box<dyn FnOnce() -> Result<(), String> + Send>,
}

/// Makes every check at once and gives the verdict, `limit` from now at the
/// latest. A check still running then is left behind and counted as failed.
pub fn verdict(checks: Vec<Check>, limit: Duration) -> Verdict {
    let deadline = Instant::now() + limit;
    let names: Vec<&str> = checks.iter().map(|check| check.name).collect();
    let (done, results) = mpsc::channel();
    for (place, check) in checks.into_iter().enumerate() {
        let done = done.clone();
        thread::spawn(move || {
            let _ = done.send((place, (check.run)()));
        });
    }
    drop(done);

    let mut answers: Vec<Option<Result<(), String>>> = names.iter().map(|_| None).collect();
    let mut out_of_time = false;
    for _ in 0..names.len() {
        match results.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((place, answer)) => answers[place] = Some(answer),
            Err(RecvTimeoutError::Timeout) => {
                out_of_time = true;
                break;
            }
            // a check ended without an answer; it stays unanswered
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for (name, answer) in names.iter().zip(answers) {
        let reason = match answer {
            Some(Ok(())) => continue,
            Some(Err(reason)) => reason,
            None if out_of_time => format!("it did not finish within {} seconds", limit.as_secs()),
            None => "it stopped without an answer".into(),
        };
        return Verdict::Fail {
            check: (*name).into(),
            reason,
        };
    }
    Verdict::Pass {}
}

/// Where the data volume and the saved state are, for the checks.
#[derive(Debug, Clone)]
pub struct Places {
    /// Where `pipeosd` listens.
    pub socket: PathBuf,
    /// Where the data volume is mounted (`/data`).
    pub data_volume: PathBuf,
    /// The kernel's list of what is mounted (`/proc/mounts`).
    pub mounts: PathBuf,
    /// The saved state's directory.
    pub state_dir: PathBuf,
    /// Set when the box started from a slot it should not be on and could
    /// not be sent to the right one: why, in words.
    pub wrong_slot: Option<String>,
}

/// The checks this version makes, in the order they are reported.
pub fn checks(places: &Places) -> Vec<Check> {
    let (door, state, slot) = (places.clone(), places.clone(), places.wrong_slot.clone());
    vec![
        Check {
            name: "the box started from the slot it should",
            run: Box::new(move || slot.map_or(Ok(()), Err)),
        },
        Check {
            name: "pipeosd answers at its door",
            run: Box::new(move || door_answers(&door.socket)),
        },
        Check {
            name: "the saved state can be read and written",
            run: Box::new(move || state_is_usable(&state)),
        },
        // a version that cannot check a signature could not check the next
        // update, so it is not kept
        Check {
            name: "signatures can be made and checked on this machine",
            run: Box::new(crypto::works),
        },
    ]
}

/// The data volume is mounted for writing, and the state directory is on
/// it.
pub fn data_volume_is_mounted(places: &Places) -> Result<(), String> {
    let at = places.data_volume.display();
    let mounts =
        std::fs::read_to_string(&places.mounts).map_err(|e| format!("what is mounted could not be read: {e}"))?;
    // a line is: device, where, type, options, two numbers; the last line
    // for a place is the one in force
    let options = mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            (fields.nth(1)? == places.data_volume.to_str()?).then(|| fields.nth(1))?
        })
        .next_back()
        .ok_or(format!("the data volume is not mounted at {at}"))?;
    if !options.split(',').any(|option| option == "rw") {
        return Err(format!(
            "the data volume at {at} cannot be written: it is mounted read-only"
        ));
    }
    if !places.state_dir.starts_with(&places.data_volume) {
        return Err(format!(
            "the saved state, {}, is not on the data volume",
            places.state_dir.display()
        ));
    }
    Ok(())
}

/// The data volume is mounted for writing, every part of the saved state
/// reads, and the state directory takes a file.
fn state_is_usable(places: &Places) -> Result<(), String> {
    data_volume_is_mounted(places)?;
    crate::state::State::at(&places.state_dir)
        .usable()
        .map_err(|e| e.to_string())
}

/// Asks at the door, as `pipeos` would, which version is running. The
/// answer must be this program's own: another program on the socket, or
/// none, is a fail.
fn door_answers(socket: &Path) -> Result<(), String> {
    let own = release::Version::built_as_text();
    match door::ask(socket, &Request::Version {}) {
        Ok(Response::Version { version }) if version == own => Ok(()),
        Ok(Response::Version { version }) => Err(format!(
            "version {version} answers at {}, and this is {own}",
            socket.display()
        )),
        Ok(other) => Err(format!("asked its version at {}, it said {other:?}", socket.display())),
        Err(e) => Err(format!("not reached at {}: {e}", socket.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &'static str, run: impl FnOnce() -> Result<(), String> + Send + 'static) -> Check {
        Check {
            name,
            run: Box::new(run),
        }
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn every_check_passing_is_a_pass() {
        let all = vec![check("one", || Ok(())), check("two", || Ok(()))];
        assert_eq!(verdict(all, LONG), Verdict::Pass {});
    }

    #[test]
    fn one_check_failing_is_a_fail_with_its_name_and_reason() {
        let all = vec![check("one", || Ok(())), check("two", || Err("broken".into()))];
        assert_eq!(
            verdict(all, LONG),
            Verdict::Fail {
                check: "two".into(),
                reason: "broken".into()
            }
        );
    }

    #[test]
    fn the_first_failure_on_the_list_is_the_one_reported() {
        let slow_first = check("one", || {
            thread::sleep(Duration::from_millis(200));
            Err("first".into())
        });
        let all = vec![slow_first, check("two", || Err("second".into()))];
        assert!(matches!(verdict(all, LONG), Verdict::Fail { check, .. } if check == "one"));
    }

    #[test]
    fn a_check_that_hangs_is_a_fail_at_the_time_limit() {
        let hangs = check("hangs", || {
            thread::sleep(Duration::from_secs(3600));
            Ok(())
        });
        let began = Instant::now();
        let said = verdict(vec![check("one", || Ok(())), hangs], Duration::from_secs(1));
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the verdict waited for the check"
        );
        assert_eq!(
            said,
            Verdict::Fail {
                check: "hangs".into(),
                reason: "it did not finish within 1 seconds".into()
            }
        );
    }

    #[test]
    fn a_check_that_dies_is_a_fail() {
        let dies = check("dies", || panic!("on purpose"));
        assert_eq!(
            verdict(vec![dies], LONG),
            Verdict::Fail {
                check: "dies".into(),
                reason: "it stopped without an answer".into()
            }
        );
    }

    #[test]
    fn checks_run_side_by_side_so_the_limit_is_for_all_of_them() {
        let slow = || {
            check("slow", || {
                thread::sleep(Duration::from_millis(600));
                Ok(())
            })
        };
        let began = Instant::now();
        assert_eq!(verdict(vec![slow(), slow(), slow(), slow()], LONG), Verdict::Pass {});
        assert!(began.elapsed() < Duration::from_millis(2000));
    }
}
